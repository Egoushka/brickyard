//! B2: modules from manifests, units, and imports/calls/tests edges, each labelled exact or by-name.
//! The planted repo is `tests/graph_fixture`; the expected map below was worked out by hand from its files.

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

fn map(root: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", root.to_str().unwrap(), "--db"])
        .arg(root.join(".by.db"))
        .arg("map")
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

fn planted() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    copy_tree(Path::new("tests/graph_fixture"), dir.path());
    dir
}

const WHOLE: &str = "\
module planted cargo .  files 3, parts 9
  unit src/lib.rs  parts 7, lines 22
    unit Greeter impl 7-15  parts 2
  unit src/util.rs  parts 1, lines 3
  unit tests/greet.rs  parts 1, lines 3
module planted-py python py  files 3, parts 3
  unit py/app/main.py  parts 1, lines 5
  unit py/app/store.py  parts 1, lines 2
  unit py/tests/test_main.py  parts 1, lines 5
module planted-web npm web  files 4, parts 7
  unit web/src/index.ts  parts 2, lines 9
  unit web/src/page.ts  parts 2, lines 7
  unit web/src/slug.test.ts  parts 1, lines 5
  unit web/src/slug.ts  parts 2, lines 7
calls py/app/main.py::run -> py/app/store.py::save [exact]
calls py/tests/test_main.py::test_run -> py/app/main.py::run [exact]
calls src/lib.rs::Greeter.greet -> src/lib.rs::Greeter.polish [exact]
calls src/lib.rs::Greeter.greet -> src/util.rs::shout [exact]
calls src/lib.rs::run -> src/lib.rs::Greeter.greet [by-name]
calls src/lib.rs::run -> src/lib.rs::helper [exact]
calls tests/greet.rs::test_run_greets -> src/lib.rs::run [by-name]
calls web/src/index.ts::title -> web/src/slug.ts::slugify [exact]
calls web/src/page.ts::show -> web/src/index.ts::render [by-name]
calls web/src/page.ts::show -> web/src/page.ts::render [by-name]
calls web/src/slug.test.ts::testSlug -> web/src/slug.ts::slugify [exact]
calls web/src/slug.ts::slugify -> web/src/slug.ts::clean [exact]
imports py/app/main.py -> py/app/store.py [exact]
imports py/tests/test_main.py -> py/app/main.py [exact]
imports src/lib.rs -> src/util.rs [exact]
imports web/src/index.ts -> web/src/slug.ts [exact]
imports web/src/slug.test.ts -> web/src/slug.ts [exact]
tests py/tests/test_main.py::test_run -> py/app/main.py::run [exact]
tests tests/greet.rs::test_run_greets -> src/lib.rs::run [by-name]
tests web/src/slug.test.ts::testSlug -> web/src/slug.ts::slugify [exact]
";

#[test]
fn map_prints_exactly_the_planted_modules_units_and_edges() {
    let dir = planted();
    assert_eq!(map(dir.path(), &[]), WHOLE);
}

#[test]
fn a_planted_test_is_linked_to_the_part_it_calls() {
    let dir = planted();
    let m = map(dir.path(), &[]);
    for want in [
        "tests web/src/slug.test.ts::testSlug -> web/src/slug.ts::slugify [exact]",
        "tests py/tests/test_main.py::test_run -> py/app/main.py::run [exact]",
    ] {
        assert!(m.lines().any(|l| l == want), "{want}\n{m}");
    }
    // Same name, two parts, receiver type unknown: a guess, and it says so.
    assert!(
        m.contains("page.ts::show -> web/src/index.ts::render [by-name]"),
        "{m}"
    );
    // Nothing crosses languages.
    assert!(!m.contains("greet.rs::test_run_greets -> py/"), "{m}");
}

#[test]
fn a_path_prefix_limits_the_answer_to_that_subtree() {
    let dir = planted();
    let m = map(dir.path(), &["web"]);
    assert!(m.starts_with("module planted-web npm web"), "{m}");
    assert!(!m.contains("py/") && !m.contains("src/lib.rs"), "{m}");
    assert!(
        m.contains("calls web/src/slug.ts::slugify -> web/src/slug.ts::clean [exact]"),
        "{m}"
    );
}

#[test]
fn edges_follow_an_edit_without_a_stale_leftover() {
    let dir = planted();
    assert!(map(dir.path(), &[]).contains("clean [exact]"));
    std::fs::write(
        dir.path().join("web/src/slug.ts"),
        "export function slugify(t: string): string {\n  return t;\n}\n",
    )
    .unwrap();
    let m = map(dir.path(), &[]);
    assert!(!m.contains("clean"), "{m}");
    assert!(
        m.contains("testSlug -> web/src/slug.ts::slugify [exact]"),
        "{m}"
    );
    std::fs::remove_file(dir.path().join("web/package.json")).unwrap();
    assert!(!map(dir.path(), &[]).contains("planted-web"));
}
