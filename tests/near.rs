//! `context` asked about something not yet written: the closest parts, or one line.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn write(p: &Path, text: &str) {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, text).unwrap();
}

/// A repo `app` with a duration parser that two parts call, a TypeScript one and a test of it.
fn planted() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    write(
        &app.join("time.py"),
        "def parse_duration(text):\n    \"\"\"Seconds in a duration such as 5m.\"\"\"\n    return int(text[:-1]) * 60\n",
    );
    write(
        &app.join("jobs.py"),
        "from time import parse_duration\n\ndef every(text):\n    return parse_duration(text)\n\ndef after(text):\n    return parse_duration(text) + 1\n",
    );
    write(
        &app.join("web/duration.ts"),
        "export function parseDuration(text: string): number {\n  return Number(text.slice(0, -1)) * 60;\n}\n",
    );
    write(
        &app.join("tests/test_time.py"),
        "def test_parse_duration():\n    assert parse_duration('5m') == 300\n",
    );
    let out = run(dir.path(), &["index"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    dir
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .arg("--root")
        .arg(dir.join("app"))
        .arg("--db")
        .arg(dir.join("index.db"))
        .args(args)
        .current_dir(dir)
        .env("HOME", dir)
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn ask(dir: &Path, args: &[&str]) -> Value {
    let mut all = vec!["--no-refresh", "context", "--json"];
    all.extend(args);
    let out = run(dir, &all);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn names(report: &Value) -> Vec<String> {
    report["similar"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_task_in_plain_words_gets_the_closest_parts_with_their_callers() {
    let dir = planted();
    let out = run(
        dir.path(),
        &[
            "context",
            "write a new function that parses a duration string like \"5m/1h\"",
        ],
    );
    let said = text(&out.stdout);
    assert!(out.status.success(), "{said}");
    assert!(
        said.contains("app:time.py:1-3 fn parse_duration")
            || said.contains(" time.py:1-3 fn parse_duration"),
        "{said}"
    );
    assert!(said.contains("(2 caller(s))"), "{said}");
    assert!(
        !said.contains("codex rules") && !said.contains("open finding"),
        "{said}"
    );
    assert!(!said.contains("test_parse_duration"), "{said}");
}

#[test]
fn a_task_with_nothing_close_is_answered_in_one_line() {
    let dir = planted();
    let out = run(dir.path(), &["context", "rotate the invoice barcode"]);
    let said = text(&out.stdout);
    assert!(out.status.success(), "{said}");
    assert_eq!(said.lines().count(), 1, "{said}");
    assert!(said.contains("nothing close"), "{said}");
}

#[test]
fn a_part_name_and_a_path_are_answered_as_before() {
    let dir = planted();
    for target in ["parse_duration", "time.py"] {
        let out = run(dir.path(), &["context", target]);
        let said = text(&out.stdout);
        assert!(said.contains("codex rules:"), "{target}: {said}");
    }
}

#[test]
fn a_new_name_in_a_new_file_finds_its_twin_in_that_language() {
    let dir = planted();
    let file = dir.path().join("app/cron.py");
    let v = ask(
        dir.path(),
        &["--name", "parse_duration", "--path", file.to_str().unwrap()],
    );
    let repo = v["repo"].as_str().unwrap();
    assert_eq!(names(&v), [format!("{repo}:time.py:parse_duration")], "{v}");
    let first = &v["similar"][0];
    assert_eq!(first["callers"], 2);
    assert_eq!(first["for"], "parse_duration");
    assert_eq!(first["score"], 1.0);
    assert_eq!(first["summary"], "Seconds in a duration such as 5m.");
    assert_eq!(v["write"], Value::Null);
    assert_eq!(v["guides"], serde_json::json!([]));
    assert_eq!(v["not_checked"], Value::Null);
}

#[test]
fn a_part_being_rewritten_is_not_offered_to_itself() {
    let dir = planted();
    let file = dir.path().join("app/time.py");
    let v = ask(
        dir.path(),
        &["--name", "parse_duration", "--path", file.to_str().unwrap()],
    );
    assert!(names(&v).is_empty(), "{v}");
}

#[test]
fn a_file_of_a_worktree_is_the_repos_file() {
    let dir = planted();
    let file = dir.path().join("app/.claude/worktrees/x/deep/cron.py");
    let v = ask(
        dir.path(),
        &["--name", "parse_duration", "--path", file.to_str().unwrap()],
    );
    assert_eq!(names(&v).len(), 1, "{v}");
    let file = dir.path().join("app/.claude/worktrees/x/time.py");
    let v = ask(
        dir.path(),
        &["--name", "parse_duration", "--path", file.to_str().unwrap()],
    );
    assert!(names(&v).is_empty(), "the part being rewritten: {v}");
}

#[test]
fn a_generic_one_word_name_says_nothing() {
    let dir = planted();
    let v = ask(dir.path(), &["--name", "after_all"]);
    assert!(names(&v).is_empty(), "{v}");
    let v = ask(dir.path(), &["--name", "new"]);
    assert!(names(&v).is_empty(), "{v}");
}

#[test]
fn asking_writes_nothing() {
    let dir = planted();
    let db = dir.path().join("index.db");
    let before = std::fs::metadata(&db).unwrap().modified().unwrap();
    write(
        &dir.path().join("app/late.py"),
        "def parse_duration_late():\n    return 1\n",
    );
    let out = run(dir.path(), &["context", "--task", "parse a duration"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        !text(&out.stdout).contains("late.py"),
        "{}",
        text(&out.stdout)
    );
    assert_eq!(std::fs::metadata(&db).unwrap().modified().unwrap(), before);
}

#[test]
fn without_an_index_nothing_is_checked_and_the_exit_says_so() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("app")).unwrap();
    let out = run(
        dir.path(),
        &["context", "--task", "parse a duration", "--json"],
    );
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["not_checked"].as_str().unwrap().contains("no index"),
        "{v}"
    );
    assert!(!dir.path().join("index.db").exists());
}

#[test]
fn a_file_in_the_employer_folder_is_never_looked_at() {
    let dir = planted();
    write(&dir.path().join("repos.toml"), "");
    let file = dir.path().join("work/shop/pay.py");
    let out = run(
        dir.path(),
        &[
            "context",
            "--name",
            "parse_duration",
            "--path",
            file.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(names(&v).is_empty(), "{v}");
}

#[test]
fn a_path_without_words_or_a_name_is_a_usage_error() {
    let dir = planted();
    let out = run(dir.path(), &["context", "--path", "x.py"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
}

#[cfg(unix)]
#[test]
fn a_new_file_reached_through_a_link_into_the_employer_folder_is_refused() {
    let dir = planted();
    write(&dir.path().join("repos.toml"), "");
    std::fs::create_dir_all(dir.path().join("work/shop")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("work/shop"), dir.path().join("app/side")).unwrap();
    let file = dir.path().join("app/side/pay.py");
    let out = run(
        dir.path(),
        &[
            "--no-refresh",
            "context",
            "--name",
            "parse_duration",
            "--path",
            file.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(names(&v).is_empty(), "{v}");
}

#[test]
fn an_index_that_cannot_be_searched_is_not_nothing_close() {
    let dir = planted();
    let db = rusqlite::Connection::open(dir.path().join("index.db")).unwrap();
    db.execute_batch("DROP TABLE parts_words; DROP TABLE parts_fts;")
        .unwrap();
    drop(db);
    let out = run(
        dir.path(),
        &[
            "--no-refresh",
            "context",
            "--task",
            "parse a duration string",
            "--json",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!v["not_checked"].is_null(), "{v}");
}
