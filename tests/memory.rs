//! `map` and `audit` hold memory in proportion to the repo, not to the edges between its parts. A name shared by
//! `n` parts and called from `m` places makes `n * m` edges by name, so a repo twice as large has four times the
//! edges or more; holding them all took 26 GB on a repo of 22,000 files.
#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::Command;

/// Classes, and methods in each: every method calls every method name, so 1,600 parts make 2.5 million edges.
const SIDE: usize = 40;

/// The data each command may hold, in KiB (`ulimit -d`). The repo is 1,640 parts and 1 MB of source.
const LIMIT_KB: usize = 128 * 1024;

fn repo(dir: &Path) {
    let calls: String = (0..SIDE).map(|m| format!("        x.m{m}()\n")).collect();
    for c in 0..SIDE {
        let methods: String = (0..SIDE)
            .map(|m| format!("    def m{m}(self, x):\n{calls}"))
            .collect();
        fs::write(
            dir.join(format!("c{c}.py")),
            format!("class C{c}:\n{methods}"),
        )
        .unwrap();
    }
}

/// Runs the program with its data limited, writing standard output to `out`; returns the exit code.
fn limited(dir: &Path, args: &str, out: &str) -> Option<i32> {
    Command::new("sh")
        .arg("-c")
        .arg(format!(
            "ulimit -d {LIMIT_KB} && exec \"$0\" --root . --db .by.db {args} > {out}"
        ))
        .arg(env!("CARGO_BIN_EXE_brickyard"))
        .current_dir(dir)
        .env("MALLOC_ARENA_MAX", "1")
        .env("RAYON_NUM_THREADS", "1")
        .status()
        .unwrap()
        .code()
}

#[test]
fn map_and_audit_stay_inside_the_limit_when_the_edges_do_not() {
    let d = tempfile::tempdir().unwrap();
    repo(d.path());
    let size = |name: &str| fs::metadata(d.path().join(name)).unwrap().len();
    let index = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", ".", "--db", ".by.db", "index"])
        .current_dir(d.path())
        .output()
        .unwrap();
    assert!(index.status.success());

    assert_eq!(limited(d.path(), "map", "first"), Some(0));
    assert!(size("first") <= 8_000, "{}", size("first"));
    for (ask, floor) in [("map --all", 50_000_000), ("map --json", 100_000_000)] {
        // Nobody wants this much by accident: the size is named and nothing is printed.
        assert_eq!(limited(d.path(), ask, "no 2>why"), Some(1));
        assert_eq!(size("no"), 0);
        let why = fs::read_to_string(d.path().join("why")).unwrap();
        assert!(why.contains("add --large"), "{why}");
        let said: u64 = why
            .split_once("about ")
            .and_then(|(_, rest)| rest.split_once(" MB"))
            .and_then(|(mb, _)| mb.parse().ok())
            .unwrap_or_else(|| panic!("no size: {why}"));
        assert_eq!(limited(d.path(), &format!("{ask} --large"), "all"), Some(0));
        let real = size("all");
        assert!(real > floor, "{real}");
        let ratio = (said * 1_000_000) as f64 / real as f64;
        assert!((0.8..1.3).contains(&ratio), "said {said} MB, was {real}");
    }
    // 1: there are findings.
    assert!(matches!(limited(d.path(), "audit", "audit"), Some(0 | 1)));
    assert!(size("audit") > 0);
}
