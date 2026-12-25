//! Pillar 4 taste ledger v1: seed fidelity, query filters, markdown round-trip and CLI.

use brickyard::taste::{self, Check, Filter, Kind, Ledger, Precedence, Scope};
use std::path::{Path, PathBuf};
use std::process::Command;

fn ledger_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("workspace/taste/taste.toml")
}

fn load_seed() -> Ledger {
    taste::load(&ledger_path()).expect("workspace/taste/taste.toml loads and validates")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn seed_validates_and_preserves_all_original_entries() {
    let ledger = load_seed();
    assert_eq!(ledger.schema, taste::SCHEMA);
    assert!(ledger.title.ends_with("taste ledger"), "{}", ledger.title);
    assert_eq!(ledger.entries.len(), 53);

    let like = ledger
        .entries
        .iter()
        .filter(|e| e.kind == Kind::Like)
        .count();
    let dislike = ledger
        .entries
        .iter()
        .filter(|e| e.kind == Kind::Dislike)
        .count();
    let rule = ledger
        .entries
        .iter()
        .filter(|e| e.kind == Kind::Rule)
        .count();
    assert_eq!((like, dislike, rule), (28, 11, 14));

    let standing = ledger
        .entries
        .iter()
        .filter(|e| e.precedence == Precedence::StandingRule)
        .count();
    assert_eq!(standing, 6);
    assert_eq!(
        ledger
            .entries
            .iter()
            .filter(|e| e.scope == Scope::Global)
            .count(),
        6
    );
    assert!(
        ledger
            .entries
            .iter()
            .filter(|e| e.precedence == Precedence::StandingRule)
            .all(|e| e.scope == Scope::Global && e.kind == Kind::Rule && e.date.is_none())
    );

    let mut ids = std::collections::HashSet::new();
    for entry in &ledger.entries {
        assert!(ids.insert(&entry.id), "duplicate id {}", entry.id);
        assert!(!entry.verdict.trim().is_empty(), "{}", entry.id);
        assert!(
            entry
                .source
                .starts_with("skills/ui-design/references/taste.md:"),
            "{}: {}",
            entry.id,
            entry.source
        );
        if entry.kind != Kind::Rule {
            assert!(entry.date.is_some(), "{} has no date", entry.id);
            assert_eq!(entry.precedence, Precedence::OwnerVerdict);
        }
        if entry.date.is_some() {
            assert_eq!(entry.precedence, Precedence::OwnerVerdict);
        }
    }

    let tuning = taste::get(&ledger, "dislike-2026-11-11-mission-control-tuning-pass").unwrap();
    assert_eq!(tuning.source, "skills/ui-design/references/taste.md:43-46");
    assert_eq!(tuning.date.as_deref(), Some("2026-11-11"));
    assert_eq!(tuning.project.as_deref(), Some("personal-website"));
    assert_eq!(tuning.scope, Scope::Project);
    assert_eq!(
        tuning.verdict,
        "2026-11-11, personal-website mission-control tuning pass (ccaaeb4): rejected as **\"not better, worse in places\"**. Refinements must keep what he liked. Its three faults:\n  - **thin, underlined KPI figures**: the bold figures turned to weight 500 with an always-on underline (\"bold was nice\").\n  - **green left-border lines** on list items (the \"Open to partners\" list): \"ugly\".\n  - **status pills lacking height**: a 22 px chip with no vertical padding reads cramped."
    );
    assert!(
        tuning
            .quotes
            .contains(&"not better, worse in places".to_string())
    );
    assert!(tuning.quotes.contains(&"ugly".to_string()));

    let shots = taste::get(&ledger, "rule-2026-12-08-ledger-map-of-work").unwrap();
    assert_eq!(shots.media.len(), 3);
    assert_eq!(
        shots.media[0].sha256,
        "146004093f9315eedd1ded3398133355412a41bdbc1bcded5a58fb55d6f69fde"
    );
    assert_eq!(shots.media[0].label.as_deref(), Some("overview"));
    assert_eq!(
        shots.media[1].sha256,
        "89b0ed70cd2b03686c373936a91d748a786f50c19690c301bc44208325dd85f1"
    );
    assert_eq!(
        shots.media[2].sha256,
        "855c4bd04140cb516d5d83dc4b46bb5bb80d8fdbe0b78f8018705408a7713306"
    );
    assert!(shots.media.iter().all(|m| m.sha256.len() == 64));

    let first = &ledger.entries[0];
    assert!(first.id.starts_with("like-2026-11-23-"), "{}", first.id);
    assert_eq!(first.date.as_deref(), Some("2026-11-23"));
    assert!(
        first
            .verdict
            .contains("**1 Chalk telestrator \"liked the most\"**")
    );
    assert!(first.quotes.contains(&"liked the most".to_string()));
}

#[test]
fn search_filters_words_kind_scope_project_and_precedence_in_source_order() {
    let ledger = load_seed();

    let hits = taste::search(
        &ledger,
        &Filter {
            query: "muted text".into(),
            ..Default::default()
        },
    );
    let ids: Vec<&str> = hits.iter().map(|e| e.id.as_str()).collect();
    assert!(ids.contains(&"like-2026-11-19-muted-text"), "{ids:?}");
    assert!(
        hits.iter()
            .all(|e| e.verdict.to_lowercase().contains("muted"))
    );

    let rules = taste::search(
        &ledger,
        &Filter {
            query: "primary actions".into(),
            kind: Some(Kind::Rule),
            ..Default::default()
        },
    );
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, "rule-primary-actions");

    let replacement_buttons = taste::search(
        &ledger,
        &Filter {
            query: "stock flat rectangle".into(),
            ..Default::default()
        },
    );
    assert!(
        replacement_buttons
            .iter()
            .any(|e| e.id == "rule-primary-actions")
    );

    let global = taste::search(
        &ledger,
        &Filter {
            scope: Some(Scope::Global),
            ..Default::default()
        },
    );
    assert_eq!(global.len(), 6);
    assert!(
        global
            .iter()
            .all(|e| e.precedence == Precedence::StandingRule && e.kind == Kind::Rule)
    );

    let derived = taste::search(
        &ledger,
        &Filter {
            precedence: Some(Precedence::StandingRule),
            ..Default::default()
        },
    );
    assert_eq!(derived.len(), 6);

    let dislikes = taste::search(
        &ledger,
        &Filter {
            kind: Some(Kind::Dislike),
            ..Default::default()
        },
    );
    assert_eq!(dislikes.len(), 11);

    let tin = taste::search(
        &ledger,
        &Filter {
            project: Some("tin".into()),
            ..Default::default()
        },
    );
    assert_eq!(tin.len(), 5);
    assert!(tin.iter().all(|e| e.project.as_deref() == Some("tin")));
    assert_eq!(
        taste::search(
            &ledger,
            &Filter {
                project: Some("tin".into()),
                limit: Some(2),
                ..Default::default()
            }
        )
        .len(),
        2
    );

    let quote = taste::search(
        &ledger,
        &Filter {
            query: "i loved the previous design".into(),
            ..Default::default()
        },
    );
    assert_eq!(quote.len(), 1);
    let id = &quote[0].id;
    assert!(
        id.starts_with("like-2026-11-20-") && id.ends_with("-whole"),
        "{id}"
    );
}

#[test]
fn render_round_trips_every_entry_to_markdown() {
    let ledger = load_seed();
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
    let rendered_tuning = rendered
        .lines()
        .position(|line| {
            line.starts_with("- 2026-11-11, personal-website mission-control tuning pass")
        })
        .unwrap();
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(
        lines[rendered_tuning + 1],
        "  - **thin, underlined KPI figures**: the bold figures turned to weight 500 with an always-on underline (\"bold was nice\")."
    );
    assert!(rendered.ends_with("never ask him for a reference.\n"));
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
    assert!(out.contains("like-2026-11-19-muted-text"), "{out}");
    assert!(out.contains("raise dark `--muted`"), "{out}");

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
        taste::render(&load_seed())
    );
}

#[test]
fn ledger_resolves_from_workspace_seed_and_env() {
    let dir = tempfile::tempdir().unwrap();
    let seed_dir = dir.path().join("workspace/taste");
    std::fs::create_dir_all(&seed_dir).unwrap();
    std::fs::copy(ledger_path(), seed_dir.join("taste.toml")).unwrap();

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
        .env("BRICKYARD_TASTE_LEDGER", seed_dir.join("taste.toml"))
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
    let seed = load_seed();

    let mut dup = seed.clone();
    let first = dup.entries[0].clone();
    dup.entries.push(first);
    assert!(
        dup.validate()
            .unwrap_err()
            .to_string()
            .contains("duplicate")
    );

    let mut media = seed.clone();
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

    let mut date = seed.clone();
    date.entries[0].date = Some("2026-13".into());
    assert!(
        date.validate()
            .unwrap_err()
            .to_string()
            .contains("invalid date")
    );

    let mut check = seed.clone();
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

    let mut scoped = seed.clone();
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
        source: "skills/ui-design/references/taste.md:1".into(),
    });
    assert!(
        scoped
            .validate()
            .unwrap_err()
            .to_string()
            .contains("needs project, surface or object")
    );

    let mut ok = seed.clone();
    ok.entries[0].check = Some(Check {
        result: "pass".into(),
        note: Some("unit".into()),
        source: None,
    });
    ok.validate().unwrap();
}
