//! Taste ledger v1: the example ledger, query filters, markdown round-trip and CLI.

use brickyard::taste::{self, Check, Filter, Kind, Ledger, Precedence, Scope};
use std::path::{Path, PathBuf};
use std::process::Command;

fn ledger_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/taste/taste.toml")
}

fn load_example() -> Ledger {
    taste::load(&ledger_path()).expect("examples/taste/taste.toml loads and validates")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(args)
        .output()
        .unwrap()
}

fn ids(ledger: &Ledger, filter: Filter) -> Vec<String> {
    taste::search(ledger, &filter)
        .iter()
        .map(|e| e.id.clone())
        .collect()
}

#[test]
fn a_ledger_loads_with_its_verdicts_quotes_media_and_checks() {
    let ledger = load_example();
    assert_eq!(ledger.schema, taste::SCHEMA);
    assert_eq!(ledger.entries.len(), 6);

    let pills = taste::get(&ledger, "dislike-2026-01-20-shop-status-pills").unwrap();
    assert_eq!(pills.kind, Kind::Dislike);
    assert_eq!(pills.precedence, Precedence::OwnerVerdict);
    assert_eq!(pills.scope, Scope::Project);
    assert_eq!(pills.date.as_deref(), Some("2026-01-20"));
    assert_eq!(pills.source, "notes/taste.md:9-11");
    assert_eq!(pills.verdict.lines().count(), 3);
    assert!(pills.quotes.contains(&"cramped".to_string()));

    let shots = taste::get(&ledger, "rule-2026-01-05-notes-screens").unwrap();
    assert_eq!(shots.media.len(), 1);
    assert_eq!(shots.media[0].label.as_deref(), Some("overview"));
    assert_eq!(shots.check.as_ref().unwrap().result, "pass");
}

#[test]
fn search_filters_words_kind_scope_project_and_precedence_in_source_order() {
    let ledger = load_example();
    let by = |filter| ids(&ledger, filter);

    assert_eq!(
        by(Filter {
            query: "muted text".into(),
            ..Default::default()
        }),
        ["like-2026-03-14-notes-muted-text"]
    );
    assert_eq!(
        by(Filter {
            query: "primary actions".into(),
            kind: Some(Kind::Rule),
            ..Default::default()
        }),
        ["rule-primary-actions"]
    );
    let standing = ["rule-chip-height", "rule-primary-actions"];
    assert_eq!(
        by(Filter {
            scope: Some(Scope::Global),
            ..Default::default()
        }),
        standing
    );
    assert_eq!(
        by(Filter {
            precedence: Some(Precedence::StandingRule),
            ..Default::default()
        }),
        standing
    );
    let shop = [
        "like-2026-02-02-shop-checkout",
        "dislike-2026-01-20-shop-status-pills",
    ];
    assert_eq!(
        by(Filter {
            project: Some("shop".into()),
            ..Default::default()
        }),
        shop
    );
    assert_eq!(
        by(Filter {
            project: Some("shop".into()),
            limit: Some(1),
            ..Default::default()
        }),
        shop[..1]
    );
    assert_eq!(
        by(Filter {
            query: "keep this one".into(),
            ..Default::default()
        }),
        ["like-2026-02-02-shop-checkout"]
    );
}

#[test]
fn render_round_trips_every_entry_to_markdown() {
    let ledger = load_example();
    let rendered = taste::render(&ledger);
    assert!(rendered.starts_with(&format!("# {}\n\n", ledger.title)));
    assert!(rendered.contains("\n## Likes\n\n"));
    assert!(rendered.contains("\n## Dislikes\n\n"));
    assert!(rendered.contains("\n## Standing rules derived from the above\n\n"));
    assert_eq!(
        rendered
            .lines()
            .filter(|line| line.starts_with("- "))
            .count(),
        ledger.entries.len()
    );
    for entry in &ledger.entries {
        let needle = format!("- {}", entry.verdict);
        assert!(rendered.contains(&needle), "missing {}", entry.id);
    }
    assert!(
        rendered.contains("\n  - **thin figures**: totals lost their weight.\n"),
        "{rendered}"
    );
}

#[test]
fn binary_query_show_render_and_json() {
    let ledger = ledger_path();
    let ledger = ledger.to_str().unwrap();

    let found = run(&["--ledger", ledger, "taste", "find", "muted text"]);
    assert!(
        found.status.success(),
        "{}",
        String::from_utf8_lossy(&found.stderr)
    );
    let out = String::from_utf8(found.stdout).unwrap();
    assert!(out.contains("like-2026-03-14-notes-muted-text"), "{out}");
    assert!(out.contains("finally readable"), "{out}");

    let json = run(&[
        "--ledger",
        ledger,
        "taste",
        "find",
        "--kind",
        "rule",
        "--json",
        "primary actions",
    ]);
    assert!(json.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let entries = parsed.as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], "rule-primary-actions");
    assert_eq!(entries[0]["kind"], "rule");
    assert_eq!(entries[0]["scope"], "global");

    let shown = run(&["--ledger", ledger, "taste", "show", "rule-chip-height"]);
    assert!(shown.status.success());
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(shown.contains("24 px or more"), "{shown}");
    assert!(shown.contains("precedence: standing-rule"), "{shown}");

    let missing = run(&["--ledger", ledger, "taste", "show", "no-such-entry"]);
    assert!(!missing.status.success());

    let rendered = run(&["--ledger", ledger, "taste", "render"]);
    assert!(rendered.status.success());
    assert_eq!(
        String::from_utf8(rendered.stdout).unwrap(),
        taste::render(&load_example())
    );
}

#[test]
fn ledger_resolves_from_the_folders_above_and_env() {
    let dir = tempfile::tempdir().unwrap();
    let held = dir.path().join("workspace/taste");
    std::fs::create_dir_all(&held).unwrap();
    std::fs::copy(ledger_path(), held.join("taste.toml")).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["taste", "find", "chip height"])
        .current_dir(dir.path())
        .env_remove("BRICKYARD_TASTE_LEDGER")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("rule-chip-height"), "{text}");

    let out = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["taste", "show", "rule-chip-height"])
        .current_dir(dir.path())
        .env("BRICKYARD_TASTE_LEDGER", held.join("taste.toml"))
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("Chips and badges get at least 4 px")
    );
}

#[test]
fn validation_rejects_duplicate_ids_bad_hashes_dates_and_checks() {
    let example = load_example();

    let mut dup = example.clone();
    let first = dup.entries[0].clone();
    dup.entries.push(first);
    assert!(
        dup.validate()
            .unwrap_err()
            .to_string()
            .contains("duplicate")
    );

    let mut media = example.clone();
    media.entries[0].media.push(taste::Media {
        sha256: "not-a-hash".into(),
        kind: "screenshot".into(),
        label: None,
        source_path: None,
    });
    assert!(
        media
            .validate()
            .unwrap_err()
            .to_string()
            .contains("media sha256")
    );

    let mut date = example.clone();
    date.entries[0].date = Some("2026-13".into());
    assert!(
        date.validate()
            .unwrap_err()
            .to_string()
            .contains("invalid date")
    );

    let mut check = example.clone();
    check.entries[0].check = Some(Check {
        result: "maybe".into(),
        note: None,
        source: None,
    });
    assert!(
        check
            .validate()
            .unwrap_err()
            .to_string()
            .contains("check result")
    );

    let mut scoped = example.clone();
    scoped.entries.push(taste::Entry {
        id: "rule-no-place".into(),
        kind: Kind::Rule,
        precedence: Precedence::StandingRule,
        date: None,
        scope: Scope::Project,
        project: None,
        surface: None,
        object: None,
        media: Vec::new(),
        quotes: Vec::new(),
        check: None,
        verdict: "A verdict".into(),
        source: "notes/taste.md:1".into(),
    });
    assert!(
        scoped
            .validate()
            .unwrap_err()
            .to_string()
            .contains("needs project, surface or object")
    );

    let mut ok = example.clone();
    ok.entries[0].check = Some(Check {
        result: "pass".into(),
        note: Some("unit".into()),
        source: None,
    });
    ok.validate().unwrap();
}
