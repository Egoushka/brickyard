//! A4 (token-cheap output), A5 (clone seed), A6 (incremental correctness).

use brickyard::query::{self, DupOpts, FindOpts};
use brickyard::store::Store;
use std::path::Path;
use std::process::Command;

fn fixtures(dir: &Path) {
    for f in std::fs::read_dir("tests/fixtures").unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), dir.join(f.file_name())).unwrap();
    }
}

fn open(dir: &Path) -> Store {
    let mut s = Store::open(dir, Some(&dir.join(".by.db"))).unwrap();
    s.refresh().unwrap();
    s
}

fn names(s: &Store, q: &str) -> Vec<String> {
    let opts = FindOpts {
        limit: Some(query::depth(s).unwrap()),
        ..Default::default()
    };
    query::find(s, q, &opts)
        .unwrap()
        .into_iter()
        .map(|h| h.qname)
        .collect()
}

#[test]
fn a4_find_output_is_smaller_than_the_code_it_points_at() {
    let dir = tempfile::tempdir().unwrap();
    fixtures(dir.path());
    let s = open(dir.path());
    for q in ["retry with backoff", "debounce typing", "invoice total tax"] {
        let hits = query::find(&s, q, &FindOpts::default()).unwrap();
        assert!(!hits.is_empty(), "{q}: no hits");
        let out = query::lines(&hits).len() as i64;
        let bodies: i64 = hits.iter().map(|h| h.bytes).sum();
        assert!(out < bodies, "{q}: output {out} bytes >= bodies {bodies}");
    }
}

#[test]
fn a5_renamed_clone_is_grouped_and_different_shape_is_not() {
    let dir = tempfile::tempdir().unwrap();
    fixtures(dir.path());
    let s = open(dir.path());
    let all = DupOpts {
        all: true,
        ..Default::default()
    };
    let groups = query::dups(&s, &all).unwrap().groups;
    let group_of = |n: &str| {
        groups
            .iter()
            .position(|g| g.members.iter().any(|h| h.qname == n))
    };
    let a = group_of("invoice_total").expect("invoice_total not grouped");
    assert_eq!(group_of("sum_order_lines"), Some(a));
    assert_eq!(group_of("retry_with_backoff"), None);
}

#[test]
fn a6_edit_delete_and_rename_stay_correct() {
    let dir = tempfile::tempdir().unwrap();
    fixtures(dir.path());
    let mut s = open(dir.path());
    assert!(names(&s, "checksum file").contains(&"ChecksumFile".to_string()));

    // Edit: rename a function inside a file.
    let go = dir.path().join("storage.go");
    let src = std::fs::read_to_string(&go).unwrap();
    std::fs::write(&go, src.replace("ChecksumFile", "DigestFile")).unwrap();
    let r = s.refresh().unwrap();
    assert_eq!(r.reparsed, 1, "{r}");
    assert!(!names(&s, "checksum file").contains(&"ChecksumFile".to_string()));
    assert!(names(&s, "digest file").contains(&"DigestFile".to_string()));

    // Delete a file.
    std::fs::remove_file(dir.path().join("dom.js")).unwrap();
    let r = s.refresh().unwrap();
    assert_eq!(r.removed, 1, "{r}");
    assert!(!names(&s, "debounce").contains(&"debounce".to_string()));

    // Rename a file: the part moves to the new path.
    std::fs::rename(dir.path().join("session.ts"), dir.path().join("auth.ts")).unwrap();
    s.refresh().unwrap();
    let hits = query::find(&s, "token expired", &FindOpts::default()).unwrap();
    let h = hits.iter().find(|h| h.qname == "isTokenExpired").unwrap();
    assert_eq!(h.path, "auth.ts");
    assert!(hits.iter().all(|h| h.path != "session.ts"));
}

#[test]
fn binary_find_and_show_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    fixtures(dir.path());
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .args(["--root", dir.path().to_str().unwrap(), "--db"])
            .arg(dir.path().join(".by.db"))
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    let found = run(&["find", "send password reset email"]);
    assert!(found.contains("Mailer.SendPasswordReset"), "{found}");
    let shown = run(&["show", "slugify"]);
    assert!(shown.contains("toLowerCase()"), "{shown}");
}

#[test]
fn binary_prints_the_crate_version() {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(o.status.success());
    let out = String::from_utf8(o.stdout).unwrap();
    assert_eq!(
        out.trim(),
        format!("brickyard {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn show_matches_names_exactly_and_refuses_stale_spans() {
    let dir = tempfile::tempdir().unwrap();
    let py = dir.path().join("a.py");
    std::fs::write(
        &py,
        "def helper():\n    return 1\n\n\nclass K:\n    def Helper(self):\n        return 2\n",
    )
    .unwrap();
    let s = open(dir.path());
    let one = query::show(&s, "helper").unwrap();
    assert!(
        one.contains("return 1") && !one.contains("parts named"),
        "{one}"
    );
    std::fs::write(&py, "x = 1\n").unwrap();
    let stale = query::show(&s, "a.py:6").unwrap();
    assert!(stale.contains("changed since the index"), "{stale}");
}

#[test]
fn flat_dups_are_all_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut src = String::new();
    for (i, op) in ["+", "-", "*"].iter().enumerate() {
        src +=
            &format!("def f{i}(x):\n    return x {op} 1\n\ndef g{i}(y):\n    return y {op} 2\n\n");
    }
    std::fs::write(dir.path().join("a.py"), src).unwrap();
    let s = open(dir.path());
    assert_eq!(
        query::dups(&s, &DupOpts::default()).unwrap().groups.len(),
        3
    );
}

mod doctor {
    use std::process::{Command, Output};

    const PLANTED: [&str; 6] = [
        "ghp_PLANTEDfakeTOKEN0123456789abcdef",
        "planted-secret-value-9f3a",
        "fakepass-planted-77",
        "planted-host-key-5e1c",
        "172.16.9.9",
        "plantedbox.lab",
    ];

    fn doctor(root: &std::path::Path, home: &std::path::Path, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .arg("doctor")
            .args(extra)
            .arg("--root")
            .arg(root)
            .env_clear()
            .env("HOME", home)
            .env("XDG_STATE_HOME", home.join(format!("state-{}", PLANTED[0])))
            .env("BRICKYARD_API_TOKEN", PLANTED[1])
            .env("DB_PASSWORD", PLANTED[2])
            .env("SOME_API_KEY", PLANTED[3])
            .env(
                "UPSTREAM",
                format!(
                    "https://user:{}@{}/x {}",
                    PLANTED[2], PLANTED[5], PLANTED[4]
                ),
            )
            .output()
            .unwrap()
    }

    #[test]
    fn report_has_sections_and_leaks_no_planted_secret() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let out = doctor(root.path(), home.path(), &[]);
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        for section in ["## Tool", "## Platform", "## Configuration", "## Checks"] {
            assert!(text.contains(section), "missing {section}:\n{text}");
        }
        for secret in PLANTED {
            assert!(!text.contains(secret), "{secret} leaked:\n{text}");
        }
        let home_str = home.path().to_string_lossy().to_string();
        assert!(!text.contains(&home_str), "home path leaked:\n{text}");
        assert!(out.status.success(), "{text}");
    }

    #[test]
    fn exits_1_when_a_check_fails() {
        let home = tempfile::tempdir().unwrap();
        let missing = home.path().join("no-such-root");
        let out = doctor(&missing, home.path(), &[]);
        assert_eq!(out.status.code(), Some(1));
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("repo root: fail"), "{text}");
    }
}
