//! Bug records, external findings import and deterministic correlation.

use brickyard::store::{Root, Store};
use brickyard::triage::{self, CorrelateOpts, NewBug};
use serde_json::json;
use std::path::Path;
use std::process::Command;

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

fn fixture(dir: &Path) {
    write(
        &dir.join("lib.py"),
        "def add(a, b):\n    return a + b\n\ndef plus(a, b):\n    return a + b\n",
    );
    write(
        &dir.join("app.py"),
        "from lib import add\n\ndef run(x, y):\n    return add(x, y)\n",
    );
    write(
        &dir.join("test_lib.py"),
        "from lib import add\n\ndef test_add():\n    assert add(1, 2) == 3\n",
    );
}

fn id_of(out: &str, prefix: &str) -> String {
    out.split_whitespace()
        .find(|w| w.starts_with(prefix))
        .unwrap()
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .to_string()
}

fn finding_ids(list: &str) -> Vec<String> {
    list.lines()
        .filter_map(|line| {
            let t = line.trim_start();
            if let Some(pos) = t.find("agent-checks-") {
                let rest = &t[pos..];
                Some(rest.split_whitespace().next().unwrap().to_string())
            } else {
                None
            }
        })
        .collect()
}

fn section_lines<'a>(out: &'a str, title: &str) -> Vec<&'a str> {
    let heading = format!("  {title}:");
    let mut inside = false;
    let mut lines = Vec::new();
    for line in out.lines() {
        if !inside {
            if line == heading {
                inside = true;
            }
            continue;
        }
        if line.starts_with("    ") {
            lines.push(line.trim());
        } else {
            break;
        }
    }
    lines
}

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=tester@example.com",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
}

fn commit_fixture_history(dir: &Path) {
    write(
        &dir.join("lib.py"),
        "def add(a, b):\n    return a + b\n\ndef plus(a, b):\n    return a + b\n",
    );
    write(
        &dir.join("app.py"),
        "from lib import add\n\ndef run(x, y):\n    return add(x, y)\n",
    );
    write(
        &dir.join("test_lib.py"),
        "from lib import add\n\ndef test_add():\n    assert add(1, 2) == 3\n",
    );
    git(dir, &["init", "-q"]);
    git(dir, &["add", "lib.py", "app.py", "test_lib.py"]);
    git(dir, &["commit", "-q", "-m", "initial"]);
    write(
        &dir.join("lib.py"),
        "def add(a, b):\n    return a + b + 0\n\ndef plus(a, b):\n    return a + b\n",
    );
    write(
        &dir.join("app.py"),
        "from lib import add\n\ndef run(x, y):\n    return add(x, y) + 0\n",
    );
    git(dir, &["add", "lib.py", "app.py"]);
    git(dir, &["commit", "-q", "-m", "change add and run together"]);
}

fn agent_checks_json() -> String {
    serde_json::to_string_pretty(&json!({
        "version": "1.0.0",
        "ok": false,
        "files": 1,
        "lines": 1,
        "findings": [{
            "rule": "empty-catch",
            "path": "app.py",
            "line": 4,
            "text": "except Exception: pass",
            "detail": "the exception is dropped",
            "message": "handle the exception or let it propagate"
        }],
        "warnings": [{
            "rule": "trailing-whitespace",
            "path": "lib.py",
            "line": 2,
            "text": "return a + b ",
            "detail": "",
            "message": "remove trailing whitespace"
        }],
        "allowed": []
    }))
    .unwrap()
}

#[test]
fn import_agent_checks_findings_is_stable_and_listable() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path());
    let store = open(dir.path());

    let first =
        triage::import_findings(&store, "agent-checks", None, &agent_checks_json()).unwrap();
    assert!(
        first.contains("imported 2 finding(s) from agent-checks"),
        "{first}"
    );
    assert!(first.contains("error 1, warn 1"), "{first}");
    let second =
        triage::import_findings(&store, "agent-checks", None, &agent_checks_json()).unwrap();
    assert!(second.contains("imported 2 finding(s)"), "{second}");

    let listed = triage::list_findings(&store, Some("agent-checks"), None, None).unwrap();
    assert_eq!(listed.matches("agent-checks-").count(), 2, "{listed}");
    let ids_before = finding_ids(&listed);
    assert!(listed.contains("empty-catch"), "{listed}");
    assert!(listed.contains("app.py:4"), "{listed}");
    assert!(listed.contains("[warn]"), "{listed}");
    let only_lib = triage::list_findings(&store, None, None, Some("lib.py")).unwrap();
    assert!(only_lib.contains("trailing-whitespace"), "{only_lib}");
    assert!(!only_lib.contains("empty-catch"), "{only_lib}");

    // Re-importing with a changed message/detail/level keeps the same stable ID and updates in place.
    let changed = json!({
        "allowed": [{
            "rule": "empty-catch",
            "path": "app.py",
            "line": 4,
            "text": "changed source text",
            "detail": "updated detail",
            "message": "reworded message"
        }],
        "warnings": [{
            "rule": "trailing-whitespace",
            "path": "lib.py",
            "line": 2,
            "text": "return a + b ",
            "detail": "",
            "message": "remove trailing whitespace"
        }]
    })
    .to_string();
    let updated = triage::import_findings(&store, "agent-checks", None, &changed).unwrap();
    assert!(updated.contains("imported 2 finding(s)"), "{updated}");
    let after = triage::list_findings(&store, Some("agent-checks"), None, None).unwrap();
    assert_eq!(after.matches("agent-checks-").count(), 2, "{after}");
    assert_eq!(finding_ids(&after), ids_before, "{after}");
    assert!(
        after.contains("[allowed]") && after.contains("updated detail"),
        "{after}"
    );
}

#[test]
fn bug_lifecycle_refuses_failed_proof_and_records_close() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path());
    let store = open(dir.path());
    let out = triage::bug_add(
        &store,
        NewBug {
            title: "sum is wrong".into(),
            symptom: "add returns wrong value".into(),
            repro: "python -c 'assert add(1, 2) == 3'".into(),
            path: Some("lib.py".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let id = out
        .split_whitespace()
        .find(|w| w.starts_with("bug-"))
        .unwrap()
        .to_string();
    assert!(
        out.contains("added bug-") && out.contains("place: lib.py"),
        "{out}"
    );
    let shown = triage::bug_show(&store, &id).unwrap();
    assert!(shown.contains("place: lib.py"), "{shown}");
    assert!(shown.contains("path lib.py (lib.py)"), "{shown}");
    assert!(!shown.contains(":lib.py"), "{shown}");
    assert!(triage::bug_list(&store, None).unwrap().contains(&id));
    assert!(shown.contains("sum is wrong"));

    let bad = brickyard::proof::run(&store, "", "false", false).unwrap();
    assert!(!bad.ok);
    let err = triage::bug_close(&store, &id, Some(&bad.key), &[]).unwrap_err();
    assert!(
        err.to_string().contains("proof") && err.to_string().contains("failed"),
        "{err}"
    );
    assert!(triage::bug_list(&store, None).unwrap().contains(&id));

    let unknown = "0".repeat(brickyard::proof::KEY_HEX_LEN);
    let err = triage::bug_close(&store, &id, Some(&unknown), &[]).unwrap_err();
    assert!(err.to_string().contains("no proof recorded"), "{err}");
    assert!(triage::bug_list(&store, None).unwrap().contains(&id));

    let good = brickyard::proof::run(&store, "", "true", false).unwrap();
    let closed = triage::bug_close(&store, &id, Some(&good.key.to_ascii_uppercase()), &[]).unwrap();
    assert!(
        closed.contains("closed") && closed.contains(&good.key),
        "{closed}"
    );
    assert!(!triage::bug_list(&store, None).unwrap().contains(&id));
    assert!(
        triage::bug_list(&store, Some("closed"))
            .unwrap()
            .contains(&id)
    );
    assert!(triage::bug_list(&store, Some("all")).unwrap().contains(&id));
}

#[test]
fn correlate_bug_links_frames_graph_duplicates_findings_and_related_bug() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path());
    let store = open(dir.path());
    triage::import_findings(&store, "agent-checks", None, &agent_checks_json()).unwrap();
    let stack = format!(
        "Traceback (most recent call last):\n  File \"{}/app.py\", line 4, in run\n    return add(x, y)\n  File \"{}/lib.py\", line 2, in add\n    return a + b\n",
        dir.path().display(),
        dir.path().display()
    );
    let added = triage::bug_add(
        &store,
        NewBug {
            title: "add result wrong".into(),
            symptom: "add(1,2) fails".into(),
            stack: stack.clone(),
            path: Some("lib.py".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let id = added
        .split_whitespace()
        .find(|w| w.starts_with("bug-"))
        .unwrap()
        .to_string();
    let added_show = triage::bug_show(&store, &id).unwrap();
    assert!(
        added_show.contains("frame app.py:4") && added_show.contains("frame lib.py:2"),
        "{added_show}"
    );
    let other = triage::bug_add(
        &store,
        NewBug {
            title: "same file bug".into(),
            path: Some("lib.py".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let other_id = other
        .split_whitespace()
        .find(|w| w.starts_with("bug-"))
        .unwrap()
        .to_string();

    let out = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(out.contains("correlate bug"), "{out}");
    assert!(out.contains("frames:"), "{out}");
    assert!(out.contains("app.py:4"), "{out}");
    assert!(out.contains("lib.py") && out.contains("add"), "{out}");
    assert!(out.contains("callers:"), "{out}");
    assert!(out.contains("tests:"), "{out}");
    assert!(out.contains("duplicate-shape siblings"), "{out}");
    assert!(out.contains("plus"), "{out}");
    assert!(out.contains("imported findings:"), "{out}");
    assert!(out.contains("empty-catch"), "{out}");
    assert!(out.contains("recent ledger:"), "{out}");
    assert!(out.contains("related bugs:"), "{out}");
    assert!(out.contains(&other_id), "{out}");

    // Raw stack text works without a bug record, and a path target lists its facts too.
    let raw = triage::correlate(
        &store,
        &CorrelateOpts {
            stack: Some(stack),
            repo: None,
            target: None,
            allow_file_inputs: false,
        },
    )
    .unwrap();
    assert!(raw.contains("app.py:4"), "{raw}");
    assert!(raw.contains("lib.py"), "{raw}");
    let path_only = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some("lib.py".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(path_only.contains("plus"), "{path_only}");
    assert!(path_only.contains("related bugs:"), "{path_only}");
}

#[test]
fn root_cause_groups_suggestions_and_labels_persist() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path());
    let store = open(dir.path());
    triage::import_findings(&store, "agent-checks", None, &agent_checks_json()).unwrap();
    let listed = triage::list_findings(&store, Some("agent-checks"), None, None).unwrap();
    let ids = finding_ids(&listed);
    assert_eq!(ids.len(), 2, "{listed}");
    let fid = ids
        .iter()
        .find(|id| {
            triage::list_findings(&store, Some("agent-checks"), None, Some("app.py"))
                .unwrap()
                .contains(id.as_str())
        })
        .cloned()
        .unwrap();

    let one = id_of(
        &triage::bug_add(
            &store,
            NewBug {
                title: "first symptom bug".into(),
                symptom: "first symptom only".into(),
                path: Some("lib.py".into()),
                findings: vec![fid.clone()],
                ..Default::default()
            },
        )
        .unwrap(),
        "bug-",
    );
    let two = id_of(
        &triage::bug_add(
            &store,
            NewBug {
                title: "second symptom bug".into(),
                symptom: "second symptom only".into(),
                path: Some("lib.py".into()),
                findings: vec![fid.clone()],
                ..Default::default()
            },
        )
        .unwrap(),
        "bug-",
    );

    let before = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(one.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(before.contains("grouping suggestions:"), "{before}");
    assert!(
        before.contains(&format!("--bug {one}")) && before.contains(&format!("--bug {two}")),
        "{before}"
    );
    assert!(before.contains(&format!("--finding {fid}")), "{before}");

    let created = triage::group_create(
        &store,
        "shared root cause",
        &[one.clone(), two.clone()],
        std::slice::from_ref(&fid),
    )
    .unwrap();
    assert!(created.contains("[candidate]"), "{created}");
    let gid = id_of(&created, "rc-");
    let shown = triage::group_show(&store, &gid).unwrap();
    assert!(
        shown.contains(&one) && shown.contains(&two) && shown.contains(&fid),
        "{shown}"
    );
    assert!(
        triage::group_list(&store, Some("candidate"))
            .unwrap()
            .contains(&gid)
    );

    let bad = brickyard::proof::run(&store, "", "false", false).unwrap();
    let refused = triage::group_label(&store, &gid, "confirmed", Some(&bad.key)).unwrap_err();
    assert!(refused.to_string().contains("failed"), "{refused}");
    assert!(
        triage::group_show(&store, &gid)
            .unwrap()
            .contains("[candidate]")
    );
    let unknown = "0".repeat(brickyard::proof::KEY_HEX_LEN);
    assert!(triage::group_label(&store, &gid, "confirmed", Some(&unknown)).is_err());

    let good = brickyard::proof::run(&store, "", "true", false).unwrap();
    let labeled = triage::group_label(
        &store,
        &gid,
        "confirmed",
        Some(&good.key.to_ascii_uppercase()),
    )
    .unwrap();
    assert!(
        labeled.contains("[confirmed]") && labeled.contains(&good.key),
        "{labeled}"
    );
    let one_show = triage::bug_show(&store, &one).unwrap();
    assert!(
        one_show.contains(&gid) && one_show.contains("[confirmed]") && one_show.contains(&good.key),
        "{one_show}"
    );
    assert!(one_show.contains("first symptom only"), "{one_show}");
    assert!(!one_show.contains("second symptom only"), "{one_show}");
    let two_show = triage::bug_show(&store, &two).unwrap();
    assert!(two_show.contains("second symptom only"), "{two_show}");
    assert!(!two_show.contains("first symptom only"), "{two_show}");

    let after = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(one.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(after.contains("root-cause groups:"), "{after}");
    assert!(
        after.contains(&gid) && after.contains("[confirmed]"),
        "{after}"
    );
    assert!(!after.contains("grouping suggestions:"), "{after}");

    let second_fid = ids.iter().find(|id| *id != &fid).unwrap();
    let added = triage::group_add(&store, &gid, &[], std::slice::from_ref(second_fid)).unwrap();
    assert!(added.contains("added 1 member"), "{added}");
    assert!(
        triage::group_show(&store, &gid)
            .unwrap()
            .contains(second_fid)
    );
    let rejected = triage::group_label(&store, &gid, "rejected", None).unwrap();
    assert!(rejected.contains("[rejected]"), "{rejected}");
    assert!(
        triage::group_list(&store, Some("rejected"))
            .unwrap()
            .contains(&gid)
    );
    assert!(
        triage::group_list(&store, Some("confirmed"))
            .unwrap()
            .contains("none")
    );
    assert!(triage::group_label(&store, &gid, "bogus", None).is_err());
}

#[test]
fn clone_propagation_part_links_and_regression_gaps() {
    let main = tempfile::tempdir().unwrap();
    let clone = tempfile::tempdir().unwrap();
    fixture(main.path());
    write(
        &clone.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\ndef plus(a, b):\n    return a + b\n",
    );
    let db = main.path().join(".by.db");
    let mut store = Store::open_roots(
        vec![
            Root {
                name: "main".into(),
                path: main.path().to_path_buf(),
                skip: vec![],
                lazy: false,
            },
            Root {
                name: "clone".into(),
                path: clone.path().to_path_buf(),
                skip: vec![],
                lazy: false,
            },
        ],
        Some(&db),
    )
    .unwrap();
    store.refresh().unwrap();

    let stack = format!(
        "  File \"{}/lib.py\", line 2, in add\n",
        main.path().display()
    );
    let added = triage::bug_add(
        &store,
        NewBug {
            title: "historical add bug".into(),
            symptom: "add returns wrong sum".into(),
            repo: Some("main".into()),
            stack,
            path: Some("lib.py".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let bid = id_of(&added, "bug-");
    let good = brickyard::proof::run(&store, "main", "true", false).unwrap();
    let closed =
        triage::bug_close(&store, &bid, Some(&good.key), &["lib.py:2".to_string()]).unwrap();
    assert!(closed.contains("closed"), "{closed}");
    assert!(
        closed.contains("part: main:lib.py") && closed.contains("add"),
        "{closed}"
    );
    let show = triage::bug_show(&store, &bid).unwrap();
    assert!(show.contains(&good.key), "{show}");
    assert!(show.contains("part main:lib.py::add"), "{show}");

    // Absolute paths from another clone normalize to the indexed relative path.
    let abs = clone.path().join("lib.py");
    let cloned = triage::bug_add(
        &store,
        NewBug {
            title: "clone bug".into(),
            repo: Some("clone".into()),
            path: Some(abs.to_string_lossy().to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    let cloned_id = id_of(&cloned, "bug-");
    assert!(
        triage::bug_show(&store, &cloned_id)
            .unwrap()
            .contains("clone:lib.py"),
        "{cloned}"
    );

    // Clone/worktree path matches the open and closed bugs recorded in main.
    let clone_corr = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some("lib.py".into()),
            repo: Some("clone".into()),
            stack: None,
            allow_file_inputs: false,
        },
    )
    .unwrap();
    assert!(clone_corr.contains("clone:lib.py"), "{clone_corr}");
    assert!(clone_corr.contains("related bugs:"), "{clone_corr}");
    assert!(clone_corr.contains(&bid), "{clone_corr}");
    assert!(
        clone_corr.contains("shared file main:lib.py"),
        "{clone_corr}"
    );
    assert!(
        clone_corr.contains("linked path main:lib.py"),
        "{clone_corr}"
    );
    assert!(clone_corr.contains("regression gaps:"), "{clone_corr}");
    assert!(clone_corr.contains("no test edge reaches"), "{clone_corr}");

    // In main, add has a test edge; plus has none and is reported as a regression gap.
    let main_corr = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(bid.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        main_corr.contains("tests: test_lib.py::test_add"),
        "{main_corr}"
    );
    assert!(!main_corr.contains("no test edge reaches"), "{main_corr}");
    let path_corr = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some("lib.py".into()),
            repo: Some("main".into()),
            stack: None,
            allow_file_inputs: false,
        },
    )
    .unwrap();
    let gaps: Vec<&str> = path_corr
        .lines()
        .filter(|l| l.contains("no test edge reaches"))
        .collect();
    assert!(gaps.iter().any(|l| l.contains("plus")), "{path_corr}");
    assert!(!gaps.iter().any(|l| l.contains(" add")), "{path_corr}");
}

#[test]
fn tests_coverage_and_history_correlate() {
    let dir = tempfile::tempdir().unwrap();
    commit_fixture_history(dir.path());
    let store = open(dir.path());

    let json_report = json!({
        "failures": [
            {
                "name": "test_add",
                "path": "test_lib.py",
                "line": 3,
                "reason": "AssertionError",
                "message": "assert add(1, 2) == 3 failed"
            },
            {
                "name": "unrelated_fail",
                "path": "other.py",
                "line": 1,
                "reason": "Error",
                "message": "nope"
            }
        ]
    })
    .to_string();
    let imported = triage::import_test_failures(&store, None, &json_report).unwrap();
    assert!(imported.contains("imported 2 test failure"), "{imported}");
    let junit = r#"<?xml version="1.0"?>
<testsuite name="suite">
  <testcase classname="test_lib" name="test_add" file="test_lib.py" line="3">
    <failure type="JUnitFailure" message="junit boom">trace line</failure>
  </testcase>
  <testcase classname="test_lib" name="test_passes" file="test_lib.py" line="10"/>
</testsuite>"#;
    let imported_junit = triage::import_test_failures(&store, None, junit).unwrap();
    assert!(
        imported_junit.contains("imported 1 test failure"),
        "{imported_junit}"
    );

    let lcov = "TN:\nSF:lib.py\nDA:1,1\nDA:2,0\nDA:3,0\nDA:4,1\nDA:5,0\nend_of_record\n";
    let cov = triage::import_coverage(&store, None, lcov).unwrap();
    assert!(cov.contains("imported 5 coverage line"), "{cov}");
    let json_cov = json!({
        "files": {
            "app.py": { "lines": { "3": 1, "4": 0 } }
        }
    })
    .to_string();
    let cov_json = triage::import_coverage(&store, None, &json_cov).unwrap();
    assert!(cov_json.contains("imported 2 coverage line"), "{cov_json}");

    let added = triage::bug_add(
        &store,
        NewBug {
            title: "add fails".into(),
            path: Some("lib.py".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let bid = id_of(&added, "bug-");

    let before_history = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(bid.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        before_history.contains("failing tests:"),
        "{before_history}"
    );
    assert!(before_history.contains("test_add"), "{before_history}");
    assert!(
        before_history.contains("test_lib::test_add"),
        "{before_history}"
    );
    assert!(
        before_history.contains("AssertionError"),
        "{before_history}"
    );
    assert!(before_history.contains("JUnitFailure"), "{before_history}");
    assert!(
        !before_history.contains("unrelated_fail"),
        "{before_history}"
    );
    assert!(before_history.contains("coverage:"), "{before_history}");
    assert!(
        before_history.contains("coverage gaps:"),
        "{before_history}"
    );
    assert!(
        before_history.contains("uncovered lines: 2"),
        "{before_history}"
    );
    assert!(
        before_history.contains("uncovered lines: 5"),
        "{before_history}"
    );

    let app_corr = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some("app.py".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(app_corr.contains("coverage gaps:"), "{app_corr}");
    assert!(app_corr.contains("uncovered lines: 4"), "{app_corr}");

    let refreshed = triage::history_refresh(&store, None, None).unwrap();
    assert!(
        refreshed.contains("history refreshed") && refreshed.contains("commits 2"),
        "{refreshed}"
    );
    assert!(refreshed.contains("co-change pairs"), "{refreshed}");

    let after_history = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(bid),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(after_history.contains("history:"), "{after_history}");
    assert!(
        after_history.contains("lib.py: 2 commit(s)"),
        "{after_history}"
    );
    assert!(after_history.contains("co-change:"), "{after_history}");
    assert!(
        after_history.contains("app.py + lib.py: 2 commit(s)"),
        "{after_history}"
    );
}

#[test]
fn cli_group_tests_coverage_and_history_commands() {
    let dir = tempfile::tempdir().unwrap();
    commit_fixture_history(dir.path());
    let findings_path = dir.path().join("findings.json");
    write(&findings_path, &agent_checks_json());
    let (ok, out) = cli(
        dir.path(),
        &[
            "findings",
            "import",
            "agent-checks",
            findings_path.to_str().unwrap(),
        ],
    );
    assert!(ok && out.contains("imported 2"), "{out}");
    let (ok, listed) = cli(dir.path(), &["findings", "list"]);
    assert!(ok, "{listed}");
    let ids = finding_ids(&listed);
    assert!(!ids.is_empty(), "{listed}");

    let (ok, b1) = cli(dir.path(), &["bug", "add", "bug one", "--path", "lib.py"]);
    assert!(ok, "{b1}");
    let one = id_of(&b1, "bug-");
    let (ok, b2) = cli(dir.path(), &["bug", "add", "bug two", "--path", "lib.py"]);
    assert!(ok, "{b2}");
    let two = id_of(&b2, "bug-");

    let (ok, gc) = cli(
        dir.path(),
        &[
            "group",
            "create",
            "shared root",
            "--bug",
            &one,
            "--bug",
            &two,
            "--finding",
            &ids[0],
        ],
    );
    assert!(ok && gc.contains("[candidate]"), "{gc}");
    let gid = id_of(&gc, "rc-");
    let (ok, gl) = cli(
        dir.path(),
        &[
            "group",
            "label",
            &gid,
            "--status",
            "confirmed",
            "--proof",
            "manual check",
        ],
    );
    assert!(ok && gl.contains("[confirmed]"), "{gl}");
    let (ok, gs) = cli(dir.path(), &["group", "show", &gid]);
    assert!(ok && gs.contains(&ids[0]) && gs.contains(&one), "{gs}");
    let (ok, gll) = cli(dir.path(), &["group", "list", "--status", "confirmed"]);
    assert!(ok && gll.contains(&gid), "{gll}");
    let (ok, ga) = cli(dir.path(), &["group", "add", &gid, "--bug", &one]);
    assert!(ok && ga.contains("added 1 member"), "{ga}");

    let (ok, closed) = cli(
        dir.path(),
        &[
            "bug",
            "close",
            &one,
            "--proof",
            "manual check passed",
            "--part",
            "lib.py:2",
        ],
    );
    assert!(
        ok && closed.contains("part: lib.py") && closed.contains("add"),
        "{closed}"
    );

    let report_path = dir.path().join("report.json");
    write(
        &report_path,
        &json!([{
            "name": "test_add",
            "file": "test_lib.py",
            "line": 3,
            "status": "failed",
            "message": "boom"
        }])
        .to_string(),
    );
    let (ok, ti) = cli(
        dir.path(),
        &["tests", "import", report_path.to_str().unwrap()],
    );
    assert!(ok && ti.contains("imported 1 test failure"), "{ti}");
    let cov_path = dir.path().join("lcov.info");
    write(&cov_path, "SF:lib.py\nDA:2,0\nend_of_record\n");
    let (ok, ci) = cli(
        dir.path(),
        &["coverage", "import", cov_path.to_str().unwrap()],
    );
    assert!(ok && ci.contains("imported 1 coverage line"), "{ci}");
    let (ok, hr) = cli(dir.path(), &["history", "refresh"]);
    assert!(
        ok && hr.contains("history refreshed") && hr.contains("commits 2"),
        "{hr}"
    );
    let (ok, corr) = cli(dir.path(), &["correlate", &two]);
    assert!(ok, "{corr}");
    assert!(corr.contains("root-cause groups:"), "{corr}");
    assert!(corr.contains("failing tests:"), "{corr}");
    assert!(corr.contains("coverage gaps:"), "{corr}");
    assert!(corr.contains("co-change:"), "{corr}");
}

#[test]
fn cli_bug_and_correlate_and_findings_commands() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path());
    let json_path = dir.path().join("findings.json");
    write(&json_path, &agent_checks_json());
    let findings_json = json_path.to_str().unwrap();

    let (ok, out) = cli(
        dir.path(),
        &["findings", "import", "agent-checks", findings_json],
    );
    assert!(ok && out.contains("imported 2"), "{out}");
    let (ok, listed) = cli(dir.path(), &["findings", "list"]);
    assert!(ok && listed.contains("empty-catch"), "{listed}");

    let stack_path = dir.path().join("trace.txt");
    write(
        &stack_path,
        &format!(
            "  File \"{}/lib.py\", line 2, in add\n",
            dir.path().display()
        ),
    );
    let (ok, added) = cli(
        dir.path(),
        &[
            "bug",
            "add",
            "add result wrong",
            "--path",
            "lib.py",
            "--stack",
            stack_path.to_str().unwrap(),
        ],
    );
    assert!(ok && added.contains("bug-"), "{added}");
    let id = added
        .split_whitespace()
        .find(|w| w.starts_with("bug-"))
        .unwrap()
        .to_string();
    let (ok, listed) = cli(dir.path(), &["bug", "list"]);
    assert!(ok && listed.contains(&id), "{listed}");
    let (ok, corr) = cli(dir.path(), &["correlate", &id]);
    assert!(ok && corr.contains("duplicate-shape siblings"), "{corr}");
    let (ok, closed) = cli(
        dir.path(),
        &["bug", "close", &id, "--proof", "manual check passed"],
    );
    assert!(ok && closed.contains("closed"), "{closed}");
}

#[test]
fn bug_close_links_stack_frame_parts_without_explicit_part() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path());
    let store = open(dir.path());
    let stack = format!(
        "  File \"{}/lib.py\", line 2, in add\n",
        dir.path().display()
    );
    let added = triage::bug_add(
        &store,
        NewBug {
            title: "frame links part".into(),
            stack,
            path: Some("app.py".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let bid = id_of(&added, "bug-");
    let closed = triage::bug_close(&store, &bid, None, &[]).unwrap();
    assert!(
        closed.contains("part: lib.py") && closed.contains("add"),
        "{closed}"
    );
    let shown = triage::bug_show(&store, &bid).unwrap();
    assert!(shown.contains("part lib.py::add"), "{shown}");
    assert!(shown.contains("frame lib.py:2"), "{shown}");
    assert!(shown.contains("place: app.py"), "{shown}");

    let corr = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(bid),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(corr.contains("tests:"), "{corr}");
    assert!(corr.contains("test_lib.py::test_add"), "{corr}");
}

#[test]
fn correlate_finding_and_multi_file_path_prefix_seed_parts() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path());
    let mut store = open(dir.path());
    triage::import_findings(&store, "agent-checks", None, &agent_checks_json()).unwrap();
    let listed = triage::list_findings(&store, Some("agent-checks"), None, Some("lib.py")).unwrap();
    let ids = finding_ids(&listed);
    assert_eq!(ids.len(), 1, "{listed}");
    let fid = ids[0].clone();

    let full = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(fid.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(full.contains("correlate finding"), "{full}");
    assert!(full.contains(" [warn] lib.py:2 agent-checks "), "{full}");
    assert!(!full.contains(":lib.py:2"), "{full}");
    assert!(full.contains("parts:"), "{full}");
    assert!(full.contains("lib.py 1-2 fn add"), "{full}");
    assert!(full.contains("callers:"), "{full}");
    assert!(full.contains("tests:"), "{full}");
    assert!(full.contains("test_lib.py::test_add"), "{full}");
    assert!(full.contains("duplicate-shape siblings"), "{full}");
    assert!(full.contains("plus"), "{full}");
    assert!(!full.contains("no stored evidence"), "{full}");

    let prefix = &fid[..fid.len() - 2];
    let pref = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(prefix.to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(pref.contains("parts:") && pref.contains("tests:"), "{pref}");

    // Any-length finding prefix works; a one-letter prefix matching both findings is ambiguous.
    let err = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some("a".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("ambiguous"), "{err}");

    write(
        &dir.path().join("pkg/one.py"),
        "def alpha(a):\n    return a + 1\n",
    );
    write(
        &dir.path().join("pkg/two.py"),
        "def beta(a):\n    return a + 1\n",
    );
    write(
        &dir.path().join("pkg/use.py"),
        "from pkg.one import alpha\n\ndef call_it(a):\n    return alpha(a)\n",
    );
    write(
        &dir.path().join("pkg/test_one.py"),
        "from pkg.one import alpha\n\ndef test_alpha():\n    assert alpha(1) == 2\n",
    );
    store.refresh().unwrap();
    let multi = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some("pkg".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(multi.contains("files matched: 4"), "{multi}");
    assert!(multi.contains("parts:"), "{multi}");
    assert!(multi.contains("pkg/one.py 1-2 fn alpha"), "{multi}");
    assert!(multi.contains("pkg/two.py 1-2 fn beta"), "{multi}");
    assert!(
        multi.contains("callers:") && multi.contains("pkg/use.py::call_it [exact]"),
        "{multi}"
    );
    assert!(
        multi.contains("tests: pkg/test_one.py::test_alpha"),
        "{multi}"
    );
    assert!(
        multi.contains("duplicate-shape siblings") && multi.contains("pkg/two.py"),
        "{multi}"
    );
    assert!(!multi.contains(":pkg/one.py"), "{multi}");
    assert!(!multi.contains("no stored evidence"), "{multi}");
}

#[test]
fn correlate_reports_all_evidence_without_fixed_caps() {
    let dir = tempfile::tempdir().unwrap();
    let mut hot = String::new();
    for i in 0..10 {
        hot.push_str(&format!("def f{i}():\n    return {i}\n"));
    }
    write(&dir.path().join("hot.py"), &hot);
    for i in 0..13 {
        write(
            &dir.path().join(format!("c{i}.py")),
            &format!("def c{i}():\n    return {i}\n"),
        );
    }
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "base"]);
    write(&dir.path().join("hot.py"), &format!("{hot}# changed\n"));
    for i in 0..13 {
        write(
            &dir.path().join(format!("c{i}.py")),
            &format!("def c{i}():\n    return {i}\n# changed\n"),
        );
    }
    git(dir.path(), &["add", "."]);
    git(
        dir.path(),
        &["commit", "-q", "-m", "touch hot and all companions"],
    );

    let store = open(dir.path());
    let findings_json = json!({
        "findings": (0..12)
            .map(|i| json!({
                "rule": format!("hot-rule-{i}"),
                "path": "hot.py",
                "line": 1 + i * 2,
                "message": format!("finding message {i}")
            }))
            .collect::<Vec<_>>()
    })
    .to_string();
    let imported = triage::import_findings(&store, "agent-checks", None, &findings_json).unwrap();
    assert!(imported.contains("imported 12 finding(s)"), "{imported}");
    let finding_list = triage::list_findings(&store, Some("agent-checks"), None, None).unwrap();
    let mut imported_ids = finding_ids(&finding_list);
    assert_eq!(imported_ids.len(), 12, "{finding_list}");
    imported_ids.sort();
    imported_ids.dedup();
    assert_eq!(imported_ids.len(), 12, "{finding_list}");
    assert_eq!(
        finding_list,
        triage::list_findings(&store, Some("agent-checks"), None, None).unwrap()
    );
    let one = id_of(
        &triage::bug_add(
            &store,
            NewBug {
                title: "shared one".into(),
                path: Some("hot.py".into()),
                findings: imported_ids.clone(),
                ..Default::default()
            },
        )
        .unwrap(),
        "bug-",
    );
    let two = id_of(
        &triage::bug_add(
            &store,
            NewBug {
                title: "shared two".into(),
                path: Some("hot.py".into()),
                findings: imported_ids.clone(),
                ..Default::default()
            },
        )
        .unwrap(),
        "bug-",
    );
    let parts: Vec<String> = (0..10).map(|i| format!("hot.py:{}", 1 + i * 2)).collect();
    triage::bug_close(&store, &one, None, &parts).unwrap();
    triage::bug_close(&store, &two, None, &parts).unwrap();
    for i in 0..16 {
        triage::bug_add(
            &store,
            NewBug {
                title: format!("ledger bug {i}"),
                path: Some("hot.py".into()),
                ..Default::default()
            },
        )
        .unwrap();
    }
    triage::history_refresh(&store, None, None).unwrap();
    let mut keys = Vec::new();
    for i in 0..9 {
        let failed = brickyard::proof::run(&store, "", &format!("false {i}"), false).unwrap();
        assert!(!failed.ok, "{failed:?}");
        keys.push(failed.key);
    }

    let out = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(one.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let out_again = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(one.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out, out_again, "correlation output must be deterministic");
    let suggestions = section_lines(&out, "grouping suggestions");
    assert_eq!(suggestions.len(), 22, "{out}");
    assert!(
        suggestions
            .iter()
            .any(|l| l.contains("shared part hot.py::f9")),
        "{out}"
    );
    assert!(
        suggestions
            .iter()
            .any(|l| l.contains(&format!("findings {}", imported_ids[0]))),
        "{out}"
    );
    assert!(
        suggestions
            .iter()
            .any(|l| l.contains(&format!("findings {}", imported_ids[11]))),
        "{out}"
    );
    let imported_section = section_lines(&out, "imported findings");
    assert_eq!(imported_section.len(), 12, "{out}");
    assert!(
        imported_section
            .iter()
            .any(|l| l.contains(&imported_ids[0]))
            && imported_section
                .iter()
                .any(|l| l.contains(&imported_ids[11])),
        "{out}"
    );
    let cochange = section_lines(&out, "co-change");
    assert_eq!(cochange.len(), 13, "{out}");
    assert!(
        cochange.iter().any(|l| l.contains("c0.py + hot.py"))
            && cochange.iter().any(|l| l.contains("c12.py + hot.py")),
        "{out}"
    );
    let ledger = section_lines(&out, "recent ledger");
    assert_eq!(ledger.len(), 20, "{out}");
    assert!(
        ledger.iter().any(|l| l.contains("ledger bug 0"))
            && ledger.iter().any(|l| l.contains("ledger bug 15")),
        "{out}"
    );
    let failed = section_lines(&out, "failed proofs");
    assert_eq!(failed.len(), 9, "{out}");
    assert!(
        failed.iter().all(|l| !l.starts_with(':')),
        "single-root failed proofs must not have a leading colon: {out}"
    );
    assert!(failed.iter().any(|l| l.starts_with("false 0 ")), "{out}");
    for key in &keys {
        assert!(out.contains(key), "{out}");
    }
    let open_bugs = triage::bug_list(&store, None).unwrap();
    assert_eq!(open_bugs.matches("bug-").count(), 16, "{open_bugs}");
    let bugs = triage::bug_list(&store, Some("all")).unwrap();
    assert_eq!(bugs.matches("bug-").count(), 18, "{bugs}");
    assert_eq!(bugs, triage::bug_list(&store, Some("all")).unwrap());
}

#[test]
fn grouping_suggestions_shell_quote_untrusted_paths_and_skip_unknown_findings() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let evil = "evil '$(touch PWNED)' `touch PWNED2`.py";
    write(&dir.path().join(evil), "def evil():\n    return 1\n");
    let store = open(dir.path());
    let one = id_of(
        &triage::bug_add(
            &store,
            NewBug {
                title: "quoted one".into(),
                path: Some(evil.into()),
                ..Default::default()
            },
        )
        .unwrap(),
        "bug-",
    );
    let two = id_of(
        &triage::bug_add(
            &store,
            NewBug {
                title: "quoted two".into(),
                path: Some(evil.into()),
                ..Default::default()
            },
        )
        .unwrap(),
        "bug-",
    );
    let parts = vec![format!("{evil}:1")];
    triage::bug_close(&store, &one, None, &parts).unwrap();
    triage::bug_close(&store, &two, None, &parts).unwrap();

    let out = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(one.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let line = out
        .lines()
        .find(|l| l.trim_start().starts_with("suggest: "))
        .unwrap_or_else(|| panic!("missing suggestion: {out}"));
    let cmd = line
        .trim_start()
        .strip_prefix("suggest: ")
        .unwrap()
        .split("  (evidence:")
        .next()
        .unwrap();
    assert!(cmd.contains("'shared part "), "{cmd}");

    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let stub = bin.join("brickyard");
    write(&stub, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$CAPTURE\"\n");
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let capture = dir.path().join("captured.txt");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let status = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(dir.path())
        .env("PATH", path)
        .env("CAPTURE", &capture)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "suggested command did not run cleanly: {cmd}"
    );
    assert!(!dir.path().join("PWNED").exists(), "{cmd}");
    assert!(!dir.path().join("PWNED2").exists(), "{cmd}");
    let args = std::fs::read_to_string(&capture).unwrap();
    let label = format!("shared part {evil}::evil");
    assert!(
        args.lines().any(|l| l == label),
        "label was not passed literally: {args:?}\ncommand: {cmd}"
    );

    // Unknown finding IDs linked by a bug are never suggested as runnable group commands.
    let fake = "$(touch PWNED3)".to_string();
    let f1 = id_of(
        &triage::bug_add(
            &store,
            NewBug {
                title: "fake finding one".into(),
                path: Some(evil.into()),
                findings: vec![fake.clone()],
                ..Default::default()
            },
        )
        .unwrap(),
        "bug-",
    );
    let _f2 = id_of(
        &triage::bug_add(
            &store,
            NewBug {
                title: "fake finding two".into(),
                path: Some(evil.into()),
                findings: vec![fake],
                ..Default::default()
            },
        )
        .unwrap(),
        "bug-",
    );
    let fake_out = triage::correlate(
        &store,
        &CorrelateOpts {
            target: Some(f1),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!fake_out.contains("--finding"), "{fake_out}");
    assert!(!dir.path().join("PWNED3").exists());
}
