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

fn repo_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let p = dir.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

const CARGO: (&str, &str) = (
    "Cargo.toml",
    "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
);

#[test]
fn rust_super_and_crate_start_from_the_module_the_file_is_in() {
    let dir = repo_with(&[
        CARGO,
        ("src/lib.rs", "mod a;\nmod c;\n"),
        ("src/a/mod.rs", "mod b;\nmod c;\n"),
        ("src/a/b.rs", "use super::c::f;\nfn g() { f() }\n"),
        ("src/c.rs", "pub fn f() {}\n"),
        ("src/a/c.rs", "pub fn f() {}\n"),
        (
            "src/bin/x.rs",
            "mod y;\nuse crate::y::h;\nfn main() { h() }\n",
        ),
        ("src/bin/y.rs", "pub fn h() {}\n"),
        ("src/y.rs", "pub fn h() {}\n"),
    ]);
    let m = map(dir.path(), &[]);
    assert!(
        m.contains("imports src/a/b.rs -> src/a/c.rs [exact]"),
        "{m}"
    );
    assert!(
        m.contains("calls src/a/b.rs::g -> src/a/c.rs::f [exact]"),
        "{m}"
    );
    assert!(!m.contains("src/a/b.rs -> src/c.rs"), "{m}");
    assert!(
        m.contains("imports src/bin/x.rs -> src/bin/y.rs [exact]"),
        "{m}"
    );
    assert!(!m.contains("src/bin/x.rs -> src/y.rs"), "{m}");
}

#[test]
fn a_bare_call_does_not_reach_a_method_and_a_library_name_is_not_exact() {
    let dir = repo_with(&[
        (
            "app/x.py",
            "class K:\n    def open(self):\n        return open(\"f\")\n\n\ndef top():\n    return open(\"x\")\n",
        ),
        (
            "app/m.py",
            "from json import loads\n\n\ndef parse(t):\n    return loads(t)\n",
        ),
        ("tools/json.py", "def loads(t):\n    return t\n"),
    ]);
    let m = map(dir.path(), &[]);
    assert!(
        !m.contains("K.open"),
        "a builtin call is not a call of the method: {m}"
    );
    assert!(
        !m.lines().any(|l| l.starts_with("calls app/x.py::top")),
        "{m}"
    );
    assert!(
        m.contains("imports app/m.py -> tools/json.py [by-name]"),
        "{m}"
    );
    assert!(
        m.contains("calls app/m.py::parse -> tools/json.py::loads [by-name]"),
        "{m}"
    );
}

#[test]
fn self_call_reaches_the_method_of_its_own_class() {
    let dir = repo_with(&[(
        "app/x.py",
        "class A:\n    def go(self):\n        return self.run()\n\n    def run(self):\n        return 1\n\n\nclass B:\n    def run(self):\n        return 2\n",
    )]);
    let m = map(dir.path(), &[]);
    assert!(
        m.contains("calls app/x.py::A.go -> app/x.py::A.run [exact]"),
        "{m}"
    );
    assert!(!m.contains("A.go -> app/x.py::B.run"), "{m}");
}

#[test]
fn two_parts_on_one_line_are_not_nested() {
    let dir = repo_with(&[(
        "min.js",
        "function a(){ return 1 } function b(){ return 2 }\n",
    )]);
    let m = map(dir.path(), &[]);
    assert!(!m.contains("    unit a"), "{m}");
    assert!(m.contains("unit min.js  parts 2"), "{m}");
}
