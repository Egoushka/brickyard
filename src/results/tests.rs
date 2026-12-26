use super::*;
use crate::triage::import_test_failures;

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.py"), "def a():\n    return 1\n").unwrap();
    let store = Store::open(dir.path(), Some(&dir.path().join(".by.db"))).unwrap();
    (dir, store)
}

#[test]
fn the_answer_names_why_a_test_runs_again_and_keeps_the_last_pass() {
    let (_dir, store) = store();
    let first = r#"{"results":[{"test":"bin/test_a.py","status":"reusable","passed_at":86400000,"tests":3,
        "inputs":["R bin/a.py","R bin/test_a.py"],"cpu_s":71.6,"tree":"0123456789abcdef"}]}"#;
    assert_eq!(
        import_test_failures(&store, None, first).unwrap(),
        "kept 1 test result(s)\n"
    );
    let later = r#"{"results":[{"test":"bin/test_a.py","status":"inputs-changed","why":"1 changed: bin/a.py"}]}"#;
    import_test_failures(&store, None, later).unwrap();
    let said = answer(&store, "test_a.py", None, true).unwrap();
    assert!(
        said.contains("bin/test_a.py: runs again, inputs-changed: 1 changed: bin/a.py (judged "),
        "{said}"
    );
    assert!(
        said.contains("last recorded pass: 1970-01-02 00:00Z, 3 tests, read 2 paths\n"),
        "{said}"
    );
    assert!(said.contains("  CPU: 72 s\n    R bin/a.py\n"), "{said}");
}

#[test]
fn a_row_of_a_repo_the_store_does_not_hold_is_refused_and_an_unknown_test_is_an_error() {
    let (_dir, store) = store();
    let report =
        r#"{"results":[{"repo":"tmp8lfrtrnm","test":"bin/test_a.py","status":"reusable"}]}"#;
    assert_eq!(
        import_test_failures(&store, None, report).unwrap(),
        "kept 0 test result(s)\nrefused 1 row(s): no repo \"tmp8lfrtrnm\" in this store\n"
    );
    assert!(answer(&store, "test_a.py", None, false).is_err());
}

#[test]
fn a_part_of_a_file_name_does_not_name_a_test_and_a_failure_report_is_not_read_as_results() {
    let (_dir, store) = store();
    let report =
        r#"{"results":[{"test":"bin/test_ab.py","status":"void","why":"it uses the network"}]}"#;
    import_test_failures(&store, None, report).unwrap();
    assert!(answer(&store, "ab.py", None, false).is_err());
    assert!(
        answer(&store, "bin/test_ab.py", None, false)
            .unwrap()
            .contains("last recorded pass: UNKNOWN\n  CPU: UNKNOWN\n")
    );
    assert!(!is_report(r#"[{"name":"a","message":"b"}]"#));
}
