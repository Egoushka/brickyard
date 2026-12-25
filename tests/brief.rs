//! A first answer stays readable: `map` on a repo too long to print whole.

use std::fs;
use std::path::Path;
use std::process::Command;

const GROUPS: usize = 150;

/// `a/` and `b/` hold the same 150 functions under different names: 300 files, 150 groups of same-shape parts.
/// The kind of each of the eight statements spells the group's number, so no two groups share a shape.
fn repo(dir: &Path) {
    for side in ["a", "b"] {
        fs::create_dir_all(dir.join(side)).unwrap();
        for group in 0..GROUPS {
            let body: String = (0..8)
                .map(|bit| {
                    let op = if group >> bit & 1 == 1 { "+=" } else { "=" };
                    format!("    total {op} value\n")
                })
                .collect();
            let source = format!("def {side}_{group}(total, value):\n{body}    return total\n");
            fs::write(dir.join(format!("{side}/f{group:03}.py")), source).unwrap();
        }
    }
}

fn run(dir: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.to_str().unwrap(), "--db"])
        .arg(dir.join(".by.db"))
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(o.stdout).unwrap()
}

fn json(dir: &Path, args: &[&str]) -> Vec<serde_json::Value> {
    serde_json::from_str(&run(dir, args)).unwrap()
}

#[test]
fn a_long_map_shows_folders_and_how_to_go_deeper() {
    let d = tempfile::tempdir().unwrap();
    repo(d.path());
    let first = run(d.path(), &["map"]);
    assert!(first.len() <= 10_000, "{}", first.len());
    assert!(
        first.starts_with("files 300, parts 300, modules "),
        "{first}"
    );
    assert!(first.contains("  a/  files 150, parts 150\n"), "{first}");
    assert!(first.contains("`brickyard map PATH`"), "{first}");
    // A folder whose map fits is printed as before.
    let folder = run(d.path(), &["map", "a"]);
    assert!(folder.contains("  unit a/f149.py  parts 1"), "{folder}");
    let all = run(d.path(), &["map", "--all"]);
    assert!(all.len() > 10_000);
    assert!(all.contains("  unit b/f149.py  parts 1"));
    assert_eq!(json(d.path(), &["map", "--json"])[0]["files"], 300);
}
