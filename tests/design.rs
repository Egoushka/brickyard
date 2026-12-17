//! D1: deterministic design parts from DESIGN.md, CSS and code components; `brickyard design stats`.
//! The planted repo is `tests/design_fixture`; expected counts below were worked out by hand from its files.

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

fn planted() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    copy_tree(Path::new("tests/design_fixture"), dir.path());
    dir
}

fn planted_d3() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    copy_tree(Path::new("tests/design_fixture_d3"), dir.path());
    dir
}

fn run(dir: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.to_str().unwrap(), "--db"])
        .arg(dir.join(".by.db"))
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

fn run_roots(parent: &Path, roots: &[&Path], args: &[&str]) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brickyard"));
    for root in roots {
        cmd.arg("--root").arg(root);
    }
    cmd.arg("--db").arg(parent.join(".by.db")).args(args);
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

#[test]
fn design_parts_parse_find_show_map_and_dups() {
    let dir = planted();

    let stats = run(dir.path(), &["design", "stats"]);
    assert!(stats.contains("design parts:"), "{stats}");
    assert!(stats.contains("token="), "{stats}");
    assert!(stats.contains("component="), "{stats}");
    assert!(stats.contains("class="), "{stats}");
    assert!(stats.contains("pattern="), "{stats}");
    assert!(stats.contains("  DESIGN.md "), "{stats}");
    assert!(stats.contains("  App.tsx [css]") || stats.contains("  App.tsx "), "{stats}");
    assert!(stats.contains("  notes.scss: unsupported design file (not parsed)"), "{stats}");

    let found = run(dir.path(), &["design", "find", "button primary", "--kind", "component"]);
    assert!(found.contains("components.button-primary"), "{found}");
    assert!(found.contains("colors.live"), "{found}");

    let css_token = run(dir.path(), &["design", "show", "--gap"]);
    assert!(css_token.contains("8px"), "{css_token}");
    let md_token = run(dir.path(), &["design", "show", "--canvas"]);
    assert!(md_token.contains("oklch"), "{md_token}");

    let typed = run(dir.path(), &["design", "find", "Props", "--kind", "component"]);
    assert!(typed.contains("no match"), "type alias counted as component: {typed}");

    let map = run(dir.path(), &["design", "map"]);
    assert!(map.contains("design map:"), "{map}");
    assert!(map.contains("tokens ("), "{map}");
    assert!(map.contains("components ("), "{map}");
    assert!(map.contains("patterns and rules ("), "{map}");

    let dups = run(dir.path(), &["design", "dups"]);
    assert!(dups.contains("token:--gap (2)"), "{dups}");
    assert!(!dups.contains("class:shape:"), "{dups}");
    let class_dups = run(dir.path(), &["design", "dups", "--kind", "class"]);
    assert!(class_dups.contains("class:shape:.field (2)"), "{class_dups}");
}

#[test]
fn design_facts_rank_and_same_groups_renamed_copies() {
    let dir = planted_d3();
    let app = dir.path().join("app");
    let other = dir.path().join("other");

    let found = run_roots(
        dir.path(),
        &[app.as_path(), other.as_path()],
        &["design", "find", "button", "--kind", "component"],
    );
    let lines: Vec<&str> = found.lines().collect();
    assert!(lines.len() >= 2, "{found}");
    assert!(lines[0].contains("ActionButton"), "{found}");
    assert!(lines[0].contains("used_by=3"), "{found}");
    assert!(lines[0].contains("approved_by=1"), "{found}");
    assert!(lines[1].contains("ButtonLike"), "{found}");

    let same = run_roots(
        dir.path(),
        &[app.as_path(), other.as_path()],
        &["design", "same", "button"],
    );
    assert!(same.contains("app:Button.tsx"), "{same}");
    assert!(same.contains("other:ButtonLike.tsx"), "{same}");
    assert!(same.contains("component:shape:"), "{same}");
}

#[test]
fn design_refresh_is_incremental_and_removes_deleted_files() {
    let dir = planted();
    let first = run(dir.path(), &["design", "stats"]);
    assert!(first.contains("token="), "{first}");
    let first_ink = run(dir.path(), &["design", "show", "colors.ink"]);
    assert!(first_ink.contains("#090c0b"), "{first_ink}");

    let design = dir.path().join("DESIGN.md");
    let text = std::fs::read_to_string(&design).unwrap();
    std::fs::write(&design, text.replace("#090c0b", "#ffffff")).unwrap();
    let shown = run(dir.path(), &["design", "show", "colors.ink"]);
    assert!(shown.contains("#ffffff"), "{shown}");

    std::fs::remove_file(&design).unwrap();
    let gone = run(dir.path(), &["design", "show", "colors.ink"]);
    assert!(gone.contains("no design part matches"), "{gone}");
    let stats = run(dir.path(), &["design", "stats"]);
    assert!(!stats.contains("  DESIGN.md "), "{stats}");
}
