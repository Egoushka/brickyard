//! Change requests: immediate syntax refusal, duplicate-shape guard with receipts, part-level replace,
//! dry run and the refreshed store.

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

/// A small Python repo with a caller and a test reaching `add`.
fn plant() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\n\ndef other(a, b):\n    return a * b\n",
    );
    write(
        &dir.path().join("app.py"),
        "from lib import add\n\n\ndef run(x, y):\n    return add(x, y)\n",
    );
    write(
        &dir.path().join("test_lib.py"),
        "from lib import add\n\n\ndef test_add():\n    return add(1, 2)\n",
    );
    dir
}

struct Out {
    ok: bool,
    stdout: String,
}

fn change(dir: &Path, req: serde_json::Value) -> Out {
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
    Out {
        ok: out.status.success(),
        stdout: String::from_utf8(out.stdout).unwrap(),
    }
}

fn cli(dir: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.to_str().unwrap(), "--db"])
        .arg(dir.join(".by.db"))
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

#[test]
fn edit_applies_refreshes_store_and_reports_changed_part_callers_and_tests() {
    let dir = plant();
    let r = change(
        dir.path(),
        json!({"op":"edit","path":"lib.py","old":"return a + b","new":"return a + b + 1"}),
    );
    assert!(r.ok, "{}", r.stdout);
    assert!(
        r.stdout.starts_with("applied edit lib.py (lines 6→6)"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("~ lib.py:1-2 fn add"), "{}", r.stdout);
    assert!(r.stdout.contains("callers (2):"), "{}", r.stdout);
    assert!(r.stdout.contains("app.py:4 run [exact]"), "{}", r.stdout);
    assert!(
        r.stdout.contains("test_lib.py:4 test_add [exact]"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("tests (1):"), "{}", r.stdout);
    assert!(r.stdout.contains("index: walked"), "{}", r.stdout);

    let lib = std::fs::read_to_string(dir.path().join("lib.py")).unwrap();
    assert!(lib.contains("return a + b + 1"), "{lib}");
    let shown = cli(dir.path(), &["show", "add"]);
    assert!(shown.contains("return a + b + 1"), "{shown}");
}

#[test]
fn syntax_error_refuses_and_writes_nothing() {
    let dir = plant();
    let before = std::fs::read_to_string(dir.path().join("lib.py")).unwrap();
    let r = change(
        dir.path(),
        json!({"op":"edit","path":"lib.py","old":"return a + b","new":"return a + "}),
    );
    assert!(!r.ok, "{}", r.stdout);
    assert!(
        r.stdout
            .starts_with("refused edit lib.py: syntax errors — nothing written"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout.contains("expected") || r.stdout.contains("unexpected"),
        "{}",
        r.stdout
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("lib.py")).unwrap(),
        before
    );
    // The store still answers the old part.
    let shown = cli(dir.path(), &["show", "add"]);
    assert!(shown.contains("return a + b"), "{shown}");
}

#[test]
fn ambiguous_or_missing_old_text_refuses() {
    let dir = plant();
    let dup = change(
        dir.path(),
        json!({"op":"edit","path":"lib.py","old":"a","new":"z"}),
    );
    assert!(!dup.ok, "{}", dup.stdout);
    assert!(dup.stdout.contains("ambiguous old text"), "{}", dup.stdout);
    assert!(dup.stdout.contains("occurs"), "{}", dup.stdout);
    let missing = change(
        dir.path(),
        json!({"op":"edit","path":"lib.py","old":"no such text","new":"x"}),
    );
    assert!(!missing.ok, "{}", missing.stdout);
    assert!(
        missing.stdout.contains("old text not found"),
        "{}",
        missing.stdout
    );
    let all = change(
        dir.path(),
        json!({"op":"edit","path":"lib.py","old":"a","new":"z","replace_all":true}),
    );
    assert!(all.ok, "{}", all.stdout);
    assert!(
        std::fs::read_to_string(dir.path().join("lib.py"))
            .unwrap()
            .contains("z + b")
    );
}

#[test]
fn add_duplicate_shape_refused_then_receipt_passes_and_is_remembered() {
    let dir = plant();
    let req =
        json!({"op":"add","path":"extra.py","source":"def add_two(a, b):\n    return a + b\n"});
    let refused = change(dir.path(), req.clone());
    assert!(!refused.ok, "{}", refused.stdout);
    assert!(
        refused
            .stdout
            .starts_with("refused add extra.py: new part copies an existing part"),
        "{}",
        refused.stdout
    );
    assert!(
        refused.stdout.contains("copies lib.py:1-2 fn add"),
        "{}",
        refused.stdout
    );
    assert!(
        refused.stdout.contains("brickyard show lib.py:1"),
        "{}",
        refused.stdout
    );
    assert!(!dir.path().join("extra.py").exists());

    // A receipt is recorded and lets the same candidate pass; dry run must not write or record.
    let mut dry = req.clone();
    dry["dry_run"] = json!(true);
    dry["receipt"] = json!("wrapper");
    let would = change(dir.path(), dry);
    assert!(would.ok, "{}", would.stdout);
    assert!(
        would.stdout.starts_with("would apply add extra.py"),
        "{}",
        would.stdout
    );
    assert!(!dir.path().join("extra.py").exists());

    let mut pass = req.clone();
    pass["receipt"] = json!("wrapper");
    let passed = change(dir.path(), pass);
    assert!(passed.ok, "{}", passed.stdout);
    assert!(
        passed.stdout.contains("receipt recorded for fn add_two"),
        "{}",
        passed.stdout
    );
    assert!(dir.path().join("extra.py").exists());

    // The same candidate later passes on the stored receipt without a new one.
    std::fs::remove_file(dir.path().join("extra.py")).unwrap();
    let remembered = change(dir.path(), req);
    assert!(remembered.ok, "{}", remembered.stdout);
    assert!(
        remembered.stdout.contains("passes with receipt"),
        "{}",
        remembered.stdout
    );
    assert!(dir.path().join("extra.py").exists());
}

#[test]
fn replace_by_address_dry_run_and_duplicate_refusal() {
    let dir = plant();
    let dry = change(
        dir.path(),
        json!({"op":"replace","at":"other","source":"def other(a, b):\n    return a * b * 2\n","dry_run":true}),
    );
    assert!(dry.ok, "{}", dry.stdout);
    assert!(
        dry.stdout.starts_with("would apply replace lib.py"),
        "{}",
        dry.stdout
    );
    assert!(
        dry.stdout.contains("dry run: nothing written"),
        "{}",
        dry.stdout
    );
    assert!(
        std::fs::read_to_string(dir.path().join("lib.py"))
            .unwrap()
            .contains("return a * b\n")
    );

    let applied = change(
        dir.path(),
        json!({"op":"replace","at":"lib.py:5","source":"def other(a, b):\n    return a * b * 2\n"}),
    );
    assert!(applied.ok, "{}", applied.stdout);
    assert!(
        applied.stdout.starts_with("applied replace lib.py"),
        "{}",
        applied.stdout
    );
    assert!(
        applied.stdout.contains("~ lib.py:5-6 fn other"),
        "{}",
        applied.stdout
    );
    assert!(applied.stdout.contains("callers: 0"), "{}", applied.stdout);
    assert!(applied.stdout.contains("tests: 0"), "{}", applied.stdout);
    assert!(
        std::fs::read_to_string(dir.path().join("lib.py"))
            .unwrap()
            .contains("return a * b * 2")
    );
    assert!(cli(dir.path(), &["show", "other"]).contains("a * b * 2"));

    // Replacing `other` with a copy of `add`'s shape is refused and names the original.
    let dup = change(
        dir.path(),
        json!({"op":"replace","at":"other","source":"def other(a, b):\n    return a + b\n"}),
    );
    assert!(!dup.ok, "{}", dup.stdout);
    assert!(
        dup.stdout.contains("copies lib.py:1-2 fn add"),
        "{}",
        dup.stdout
    );
    assert!(
        std::fs::read_to_string(dir.path().join("lib.py"))
            .unwrap()
            .contains("return a * b * 2")
    );
}

#[test]
fn add_inserts_after_part_and_appends_to_existing_file() {
    let dir = plant();
    let after = change(
        dir.path(),
        json!({"op":"add","path":"lib.py","after":"add","source":"def sub(a, b):\n    return a - b\n"}),
    );
    assert!(after.ok, "{}", after.stdout);
    let lib = std::fs::read_to_string(dir.path().join("lib.py")).unwrap();
    assert!(lib.contains("return a + b\n\ndef sub(a, b):"), "{lib}");
    assert!(cli(dir.path(), &["show", "sub"]).contains("return a - b"));

    let appended = change(
        dir.path(),
        json!({"op":"add","path":"lib.py","source":"def mul(a, b):\n    return a * b * 3\n"}),
    );
    assert!(appended.ok, "{}", appended.stdout);
    let lib = std::fs::read_to_string(dir.path().join("lib.py")).unwrap();
    assert!(lib.ends_with("return a * b * 3\n"), "{lib}");
}

#[test]
fn path_safety_and_malformed_requests_are_refusals() {
    let dir = plant();
    let before = std::fs::read_to_string(dir.path().join("lib.py")).unwrap();
    let abs = dir.path().join("lib.py");
    let absolute = change(
        dir.path(),
        json!({"op":"edit","path":abs.to_str().unwrap(),"old":"return a + b","new":"return 0"}),
    );
    assert!(!absolute.ok, "{}", absolute.stdout);
    assert!(
        absolute.stdout.contains("must be repo-relative"),
        "{}",
        absolute.stdout
    );
    let escape = change(
        dir.path(),
        json!({"op":"edit","path":"../outside.py","old":"x","new":"y"}),
    );
    assert!(!escape.ok, "{}", escape.stdout);
    assert!(
        escape.stdout.contains("leaves the repo"),
        "{}",
        escape.stdout
    );
    let unknown = change(dir.path(), json!({"op":"squash","path":"lib.py"}));
    assert!(!unknown.ok, "{}", unknown.stdout);
    assert!(unknown.stdout.contains("unknown op"), "{}", unknown.stdout);
    let no_path = change(dir.path(), json!({"op":"add","source":"x = 1\n"}));
    assert!(!no_path.ok, "{}", no_path.stdout);
    assert!(
        no_path.stdout.contains("needs `path`"),
        "{}",
        no_path.stdout
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("lib.py")).unwrap(),
        before
    );
}
