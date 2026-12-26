//! Executable codex: rules as checks, stable finding IDs, waivers, audit scope and proactive context.

use brickyard::codex::{self, Severity};
use brickyard::store::{Root, Store};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn write(p: &Path, text: &str) {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, text).unwrap();
}

fn open(root: &Path) -> Store {
    let mut s = Store::open(root, Some(&root.join(".by.db"))).unwrap();
    s.refresh().unwrap();
    s
}

fn cli(dir: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.to_str().unwrap(), "--db"])
        .arg(dir.join(".by.db"))
        .args(args)
        .output()
        .unwrap();
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

fn change(dir: &Path, req: serde_json::Value) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.to_str().unwrap(), "--db"])
        .arg(dir.join(".by.db"))
        .arg("change")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(req.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn rule_ids(findings: &[codex::Finding]) -> Vec<&'static str> {
    findings.iter().map(|f| f.rule).collect()
}

#[test]
fn rules_are_executable_and_listed_with_severity_and_next_step() {
    let dir = tempfile::tempdir().unwrap();
    let text = codex::rules_text(&open(dir.path()));
    assert!(text.contains("validity.syntax [invariant]"), "{text}");
    assert!(
        text.contains("reuse.duplicate-shape [preference]"),
        "{text}"
    );
    assert!(
        text.contains("proof.untested-callers [preference]"),
        "{text}"
    );
    assert!(text.contains("structure.import-cycle [policy]"), "{text}");
    assert!(text.contains("next:"), "{text}");
}

#[test]
fn audit_reports_syntax_duplicates_untested_callers_and_import_cycles() {
    let dir = tempfile::tempdir().unwrap();
    // Duplicate shape: both functions have the same shape.
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\ndef plus(a, b):\n    return a + b\n",
    );
    // Caller with no test reaching add.
    write(
        &dir.path().join("app.py"),
        "from lib import add\n\ndef run(x, y):\n    return add(x, y)\n",
    );
    // Import cycle.
    write(
        &dir.path().join("a.py"),
        "import b\n\ndef a():\n    return 1\n",
    );
    write(
        &dir.path().join("b.py"),
        "import a\n\ndef b():\n    return 2\n",
    );
    // Syntax error on disk is persisted by refresh for the invariant rule.
    write(&dir.path().join("bad.py"), "def broken(:\n    pass\n");

    let store = open(dir.path());
    let findings = codex::audit(&store, None, None).unwrap();
    let ids = rule_ids(&findings);
    for rule in [
        "validity.syntax",
        "reuse.duplicate-shape",
        "proof.untested-callers",
        "structure.import-cycle",
    ] {
        assert!(ids.contains(&rule), "missing {rule}; got {ids:?}");
    }

    let syntax = findings
        .iter()
        .find(|f| f.rule == "validity.syntax")
        .unwrap();
    assert_eq!(syntax.severity, Severity::Invariant);
    assert!(syntax.place.contains("bad.py"), "{}", syntax.place);
    assert!(syntax.facts.contains("syntax error"), "{}", syntax.facts);
    assert_eq!(syntax.id.len(), 12);

    let proof = findings
        .iter()
        .find(|f| f.rule == "proof.untested-callers")
        .unwrap();
    assert!(proof.place.contains("lib.py"), "{}", proof.place);
    assert!(proof.facts.contains("caller"), "{}", proof.facts);

    let dup = findings
        .iter()
        .find(|f| f.rule == "reuse.duplicate-shape")
        .unwrap();
    assert!(dup.facts.contains("2 parts share shape"), "{}", dup.facts);

    let cycle = findings
        .iter()
        .find(|f| f.rule == "structure.import-cycle")
        .unwrap();
    assert_eq!(cycle.severity, Severity::Policy);
    assert!(cycle.facts.contains("a.py") && cycle.facts.contains("b.py"));
}

#[test]
fn audit_scope_and_severity_filter_and_waivers_exclude_open_findings() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\ndef plus(a, b):\n    return a + b\n",
    );
    write(
        &dir.path().join("app.py"),
        "from lib import add\n\ndef run(x, y):\n    return add(x, y)\n",
    );
    write(&dir.path().join("bad.py"), "def broken(:\n    pass\n");
    let store = open(dir.path());

    let scoped = codex::audit(&store, Some("lib.py"), None).unwrap();
    assert!(
        scoped
            .iter()
            .all(|f| f.place.starts_with("lib.py") || f.place.contains("lib.py")),
        "{scoped:?}"
    );
    let only_inv: Vec<_> = codex::audit(&store, None, Some(Severity::Invariant)).unwrap();
    assert!(
        only_inv.iter().all(|f| f.severity == Severity::Invariant),
        "{only_inv:?}"
    );

    let all = codex::audit(&store, None, None).unwrap();
    let invariant = all.iter().find(|f| f.rule == "validity.syntax").unwrap();
    let err = codex::waive(&store, &invariant.id, "not acceptable").unwrap_err();
    assert!(err.to_string().contains("cannot be waived"), "{err}");

    let preference = all
        .iter()
        .find(|f| f.severity == Severity::Preference)
        .unwrap();
    let out = codex::waive(&store, &preference.id, "covered by integration tests").unwrap();
    assert!(out.contains(&preference.id), "{out}");
    assert!(out.contains("covered by integration tests"), "{out}");
    let after = codex::audit(&store, None, None).unwrap();
    let waived = after.iter().find(|f| f.id == preference.id).unwrap();
    assert_eq!(
        waived.waived.as_deref(),
        Some("covered by integration tests")
    );
    let rendered = codex::render_audit(&after, 1);
    assert!(
        rendered.contains("waived: covered by integration tests"),
        "{rendered}"
    );
    assert!(codex::waive(&store, &preference.id, "  ").is_err());
}

#[test]
fn context_pack_returns_rules_matching_parts_and_findings() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\ndef plus(a, b):\n    return a + b\n",
    );
    write(
        &dir.path().join("app.py"),
        "from lib import add\n\ndef run(x, y):\n    return add(x, y)\n",
    );
    let store = open(dir.path());

    let path_ctx = codex::context(&store, "lib.py").unwrap();
    assert!(path_ctx.contains("codex rules:"), "{path_ctx}");
    assert!(path_ctx.contains("reuse.duplicate-shape"), "{path_ctx}");
    assert!(path_ctx.contains("next:"), "{path_ctx}");

    let task_ctx = codex::context(&store, "add two numbers").unwrap();
    assert!(task_ctx.contains("context: task"), "{task_ctx}");
    assert!(
        task_ctx.contains("find") || task_ctx.contains("add"),
        "{task_ctx}"
    );
    // A task in plain words asks what exists, not what is wrong with the store.
    assert!(!task_ctx.contains("open finding"), "{task_ctx}");
}

#[test]
fn cli_audit_context_rules_and_waive_work_with_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\ndef plus(a, b):\n    return a + b\n",
    );
    write(
        &dir.path().join("app.py"),
        "from lib import add\n\ndef run(x, y):\n    return add(x, y)\n",
    );

    let (ok, rules) = cli(dir.path(), &["rules"]);
    assert!(ok && rules.contains("validity.syntax"), "{rules}");
    let (ok, audit) = cli(dir.path(), &["audit"]);
    assert!(!ok, "open findings must fail audit: {audit}");
    assert!(audit.starts_with("audit:"), "{audit}");
    let (ok, json_out) = cli(dir.path(), &["audit", "--json"]);
    assert!(!ok, "{json_out}");
    let parsed: Vec<serde_json::Value> = serde_json::from_str(&json_out).unwrap();
    assert!(!parsed.is_empty());
    for value in &parsed {
        if value["severity"] == "preference" {
            let fid = value["id"].as_str().unwrap();
            let (ok, waived) = cli(dir.path(), &["waive", fid, "--reason", "covered elsewhere"]);
            assert!(ok && waived.contains("waived"), "{waived}");
        }
    }
    let (ok, audit_after) = cli(dir.path(), &["audit", "--severity", "preference"]);
    assert!(ok, "all preference findings waived: {audit_after}");
    let (ok, ctx) = cli(dir.path(), &["context", "add two numbers"]);
    assert!(ok && ctx.contains("context: task"), "{ctx}");
}

#[test]
fn change_and_show_report_inline_findings_and_waiver_clears_them() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n",
    );
    // Create a same-shape copy with a receipt; the codex then reports it on the touched file.
    let (ok, out) = change(
        dir.path(),
        json!({
            "op": "add",
            "path": "extra.py",
            "source": "def plus(a, b):\n    return a + b\n",
            "receipt": "different name for a deliberately separate copy"
        }),
    );
    assert!(ok, "{out}");
    assert!(out.contains("codex open findings on touched file"), "{out}");
    assert!(out.contains("reuse.duplicate-shape"), "{out}");

    let (ok, shown) = cli(dir.path(), &["show", "extra.py:1"]);
    assert!(ok, "{shown}");
    assert!(
        shown.contains("codex findings not run: --findings"),
        "{shown}"
    );
    assert!(!shown.contains("reuse.duplicate-shape"), "{shown}");
    let (ok, full) = cli(dir.path(), &["show", "extra.py:1", "--findings"]);
    assert!(ok && full.contains("reuse.duplicate-shape"), "{full}");
    let (ok, js) = cli(dir.path(), &["show", "extra.py:1", "--json", "--findings"]);
    let js: serde_json::Value = serde_json::from_str(&js).unwrap();
    assert!(
        ok && js[0]["open_findings"].as_array().unwrap().len() == 1,
        "{js}"
    );

    // A clean single root reports no findings and audit succeeds.
    let clean = tempfile::tempdir().unwrap();
    write(&clean.path().join("one.py"), "def one(x):\n    return x\n");
    let (ok, audit) = cli(clean.path(), &["audit"]);
    assert!(ok && audit.contains("no findings"), "{audit}");
}

#[test]
fn workspace_audit_uses_repo_scope_and_cross_repo_duplicate_ids() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("alpha"), dir.path().join("beta"));
    write(&a.join("lib.py"), "def add(a, b):\n    return a + b\n");
    write(&b.join("lib.py"), "def plus(x, y):\n    return x + y\n");
    let mut store = Store::open_roots(
        vec![
            Root {
                name: "alpha".into(),
                path: a,
                skip: vec![],
                lazy: false,
            },
            Root {
                name: "beta".into(),
                path: b,
                skip: vec![],
                lazy: false,
            },
        ],
        Some(&dir.path().join("ws.db")),
    )
    .unwrap();
    store.refresh().unwrap();
    let findings = codex::audit(&store, None, None).unwrap();
    let dup = findings
        .iter()
        .find(|f| f.rule == "reuse.duplicate-shape")
        .unwrap();
    assert!(dup.facts.contains("beta"), "{}", dup.facts);
    let only_beta = codex::audit(&store, Some("beta"), None).unwrap();
    assert!(
        only_beta
            .iter()
            .all(|f| f.repo == "beta" || f.place.contains("beta")),
        "{only_beta:?}"
    );
}

#[test]
fn syntax_error_never_persists_or_prints_source_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "TOPSECRET_API_KEY_12345";
    write(
        &dir.path().join("bad.py"),
        &format!("def broken(:\n    api_key = \"{secret}\"\n"),
    );
    let store = open(dir.path());
    let text = codex::render_audit(&codex::audit(&store, None, None).unwrap(), 1);
    assert!(text.contains("syntax error"), "{text}");
    assert!(
        !text.contains(secret),
        "syntax output leaked secret: {text}"
    );
    let mut st = store
        .conn
        .prepare("SELECT text FROM syntax_errors")
        .unwrap();
    let stored: Vec<String> = st
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(!stored.is_empty(), "expected a syntax error row");
    assert!(
        stored.iter().all(|t| t.is_empty()),
        "raw syntax text persisted: {stored:?}"
    );
    drop(st);
    drop(store);
    let db = std::fs::read(dir.path().join(".by.db")).unwrap();
    assert!(
        !db.windows(secret.len()).any(|w| w == secret.as_bytes()),
        "secret bytes persisted in the store"
    );

    let edit_secret = "SECOND_SECRET_67890";
    let (ok, out) = change(
        dir.path(),
        json!({
            "op":"edit",
            "path":"bad.py",
            "old":"api_key",
            "new": format!("api_key + \"{edit_secret}\"")
        }),
    );
    assert!(!ok, "{out}");
    assert!(out.contains("syntax errors"), "{out}");
    assert!(
        !out.contains(edit_secret),
        "change refusal leaked source: {out}"
    );
}

#[test]
fn severity_filter_keeps_rules_tightened_to_that_severity() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\ndef plus(a, b):\n    return a + b\n",
    );
    write(
        &dir.path().join("codex.toml"),
        "[rules.severity]\n\"reuse.duplicate-shape\" = \"invariant\"\n",
    );
    let store = open(dir.path());
    let inv = codex::audit(&store, None, Some(Severity::Invariant)).unwrap();
    assert!(
        inv.iter()
            .any(|f| f.rule == "reuse.duplicate-shape" && f.severity == Severity::Invariant),
        "{inv:?}"
    );
    let pref = codex::audit(&store, None, Some(Severity::Preference)).unwrap();
    assert!(
        pref.iter().all(|f| f.rule != "reuse.duplicate-shape"),
        "{pref:?}"
    );
}

#[test]
fn context_names_the_tests_that_call_the_code_and_only_those() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n",
    );
    write(
        &dir.path().join("other.py"),
        "def drop(a):\n    return None\n",
    );
    write(
        &dir.path().join("test_lib.py"),
        "from lib import add\n\ndef test_adds():\n    assert add(1, 2) == 3\n",
    );
    let store = open(dir.path());
    let ctx = codex::context(&store, "lib.py").unwrap();
    assert!(ctx.contains("test_lib.py: test_adds"), "{ctx}");
    let ctx = codex::context(&store, "other.py").unwrap();
    assert!(!ctx.contains("tests of this code"), "{ctx}");
}

#[test]
fn context_names_the_tests_that_read_or_run_a_file_they_never_call() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("conf/profile.json"), "{}\n");
    write(&dir.path().join("bin/sync"), "#!/bin/sh\n");
    write(&dir.path().join("tool.py"), "def run():\n    return 0\n");
    write(
        &dir.path().join("tests/test-profiles.sh"),
        "jq . \"$ROOT/conf/profile.json\"\n\"$ROOT/bin/sync\" --check\n",
    );
    write(
        &dir.path().join("test-tool.mjs"),
        "execFileSync(\"python3\", [\"tool.py\"]);\n",
    );
    write(
        &dir.path().join("test_other.py"),
        "PATH = \"my-tool.py\"\nDOC = \"profile.json.bak\"\nSYNC = \"sync\"\n",
    );
    let store = open(dir.path());
    for (target, line) in [
        ("conf/profile.json", "tests/test-profiles.sh: profile.json"),
        ("bin/sync", "tests/test-profiles.sh: bin/sync"),
        ("./tool.py", "test-tool.mjs: tool.py"),
    ] {
        let ctx = codex::context(&store, target.trim_start_matches("./")).unwrap();
        assert!(ctx.contains(line), "{target}: {ctx}");
        assert!(!ctx.contains("test_other.py"), "{target}: {ctx}");
    }
}

#[test]
fn rules_list_the_test_smells_an_indexed_repo_defines() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("src/agent_checks/data/test-smells.toml"),
        "[[smell]]\nid = \"sleep-in-test\"\nsummary = \"A fixed sleep.\"\nmessage = \"Poll.\"\nseverity = \"error\"\nloop_ok = true\n",
    );
    let text = codex::rules_text(&open(dir.path()));
    assert!(
        text.contains("sleep-in-test [refused]: A fixed sleep. — next: Poll."),
        "{text}"
    );
}

#[test]
fn long_audit_and_dups_answers_are_paged_and_counted() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..200 {
        write(
            &dir.path().join(format!("copy_{i:03}.py")),
            "def total_of(rows):\n    out = 0\n    for row in rows:\n        out += row\n    return out\n",
        );
        write(
            &dir.path().join(format!("broken_{i:03}.py")),
            "def broken(:\n    return 1\n",
        );
    }
    let (_, first) = cli(dir.path(), &["audit"]);
    assert!(first.len() <= 8_000, "{} characters", first.len());
    assert!(first.starts_with("audit: "), "{first}");
    assert!(first.contains("; next: --page 2 "), "{first}");
    let (_, second) = cli(dir.path(), &["audit", "--page", "2"]);
    assert!(second.contains("\npage 2 of "), "{second}");
    assert_ne!(first, second);

    let (ok, dups) = cli(dir.path(), &["dups"]);
    assert!(ok, "{dups}");
    assert!(dups.len() <= 8_000, "{} characters", dups.len());
    assert!(dups.starts_with("dups: "), "{dups}");
    assert!(dups.contains("; next: --page 2 "), "{dups}");
}
