//! `--json` on the read commands: every command prints parseable JSON, and the text without the flag stays as it was.

use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

/// `code` and `design` roots with fixed names: an unnamed root prints its directory name.
fn planted() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    copy_tree(Path::new("tests/fixtures"), &dir.path().join("code"));
    copy_tree(
        Path::new("tests/design_fixture"),
        &dir.path().join("design"),
    );
    dir
}

fn run(dir: &Path, line: &str, json: bool) -> String {
    let words: Vec<&str> = line.split(' ').collect();
    let root = if words[0] == "design" {
        "design"
    } else {
        "code"
    };
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .arg("--root")
        .arg(dir.join(root))
        .arg("--db")
        .arg(dir.join(format!("{root}.db")))
        .args(words)
        .args(json.then_some("--json"))
        // ui-gate evidence also comes from these; the machine's own must not reach the fixture.
        .env("HOME", dir)
        .env_remove("UI_GATE_HOME")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{line}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

fn json(dir: &Path, line: &str) -> Value {
    let out = run(dir, line, true);
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{line}: {e}\n{out}"))
}

/// Keys every code part carries.
fn assert_code_part(p: &Value) {
    for k in [
        "repo",
        "path",
        "kind",
        "name",
        "language",
        "shape_hash",
        "content_hash",
    ] {
        assert!(p[k].is_string(), "{k}: {p}");
    }
    assert!(p["line"].is_i64(), "{p}");
}

/// Keys every design part carries.
fn assert_design_part(p: &Value) {
    for k in ["repo", "path", "kind", "name", "shape_hash", "content_hash"] {
        assert!(p[k].is_string(), "{k}: {p}");
    }
    assert!(p["line"].is_i64() && p["level"].is_i64(), "{p}");
}

#[test]
fn find_ranks_parts() {
    let d = planted();
    let v = json(d.path(), "find retry with backoff");
    assert_code_part(&v[0]);
    assert_eq!(v[0]["name"], "retry_with_backoff");
    assert_eq!(v[0]["language"], "python");
    assert_eq!(v[0]["rank"], 1);
    assert!(v[0]["score"].as_f64().unwrap() > 0.0);
}

#[test]
fn show_gives_source_only_for_a_fresh_single_match() {
    let d = planted();
    let v = json(d.path(), "show retry_with_backoff");
    assert_code_part(&v[0]);
    assert_eq!(v[0]["stale"], false);
    let source = v[0]["source"].as_str().unwrap();
    assert!(source.starts_with("def retry_with_backoff"), "{source}");
    assert!(run(d.path(), "show retry_with_backoff", false).contains(source));
}

#[test]
fn dups_groups_parts_by_shape() {
    let d = planted();
    let v = json(d.path(), "dups --all");
    let parts = v[0]["parts"].as_array().unwrap();
    assert!(parts.len() > 1);
    for p in parts {
        assert_code_part(p);
        assert_eq!(p["shape_hash"], v[0]["shape_hash"]);
    }
}

#[test]
fn map_nests_units_in_modules() {
    let d = planted();
    let v = json(d.path(), "map");
    assert!(v[0]["edges"].is_array());
    let units = v[0]["modules"][0]["units"].as_array().unwrap();
    assert_eq!(v[0]["files"], units.len());
    let holder = units
        .iter()
        .flat_map(|u| u["units"].as_array().unwrap())
        .next()
        .expect("a fixture type holds parts");
    assert_code_part(&holder["part"]);
}

#[test]
fn context_carries_rules_parts_and_findings() {
    let d = planted();
    let v = json(d.path(), "context retry with backoff");
    assert_eq!(v["kind"], "task");
    assert!(!v["rules"].as_array().unwrap().is_empty());
    assert!(v["findings"].is_array());
    assert_code_part(&v["parts"][0]);
    let v = json(d.path(), "context billing.py");
    assert_eq!(
        (&v["kind"], &v["findings_from"]),
        (&"path".into(), &"scope".into())
    );
}

#[test]
fn design_commands_share_one_part_shape() {
    let d = planted();
    let v = json(d.path(), "design find button");
    assert_design_part(&v[0]);
    assert_eq!(v[0]["rank"], 1);
    assert!(v[0]["score"].is_number());

    let name = v[0]["name"].as_str().unwrap();
    let v = json(d.path(), &format!("design show {name}"));
    assert_design_part(&v[0]);
    assert!(v[0]["copies"].as_i64().unwrap() >= 1);
    assert_eq!(v[0]["shot"]["state"], "unknown");

    let v = json(d.path(), "design map");
    v.as_array().unwrap().iter().for_each(assert_design_part);

    let v = json(d.path(), "design dups");
    assert!(v[0]["key"].is_string());
    assert_design_part(&v[0]["parts"][1]);
}

#[test]
fn design_stats_and_verdict_report_counts_and_evidence() {
    let d = planted();
    let log = d.path().join("design/.devbox/state/ui-gate/records.jsonl");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(
        &log,
        r#"{"id":"rec1","repo":"design","pass":true,"judge":{"pass":true},"at":"2099-01-01T00:00:00.000Z","file":"/tmp/x.png"}"#,
    )
    .unwrap();
    let v = json(d.path(), "design stats");
    let parts = json(d.path(), "design map").as_array().unwrap().len();
    assert_eq!(v["facts"]["parts"], parts);
    assert_eq!(v["surfaces"][0]["name"], "design");
    let v = json(d.path(), "design verdict");
    assert_eq!((&v[0]["pass"], &v[0]["fail"]), (&1.into(), &0.into()));
    assert_eq!(v[0]["shot"]["state"], "fresh");
    assert_eq!(v[0]["evidence"][0]["id"], "rec1");
}

#[test]
fn no_match_is_an_empty_list() {
    let d = planted();
    for line in [
        "find zzqqxx",
        "show zzqqxx",
        "map zzqqxx",
        "design find zzqqxx",
        "design show zzqqxx",
        "design map zzqqxx",
        "design dups --kind zzqqxx",
    ] {
        assert_eq!(json(d.path(), line), Value::Array(vec![]), "{line}");
    }
}

/// `tests/golden/read.txt` holds the output of the binary from before `--json` existed.
#[test]
fn text_without_the_flag_is_unchanged() {
    let d = planted();
    let golden = std::fs::read_to_string("tests/golden/read.txt").unwrap();
    let mut got = String::new();
    for line in golden.lines().filter_map(|l| l.strip_prefix("$ ")) {
        // The line about an answer given before the check carries an age, which no golden file can.
        let out = run(d.path(), line, false);
        let kept = out
            .split_inclusive('\n')
            .filter(|l| !l.starts_with(brickyard::fresh::BEHIND));
        got += &format!("$ {line}\n{}", kept.collect::<String>());
    }
    assert_eq!(got, golden);
}
