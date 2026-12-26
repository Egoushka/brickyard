//! A4 (token-cheap output), A5 (clone seed), A6 (incremental correctness).

use brickyard::query::{self, FindOpts};
use brickyard::store::Store;
use std::path::Path;
use std::process::Command;

fn fixtures(dir: &Path) {
    for f in std::fs::read_dir("tests/fixtures").unwrap() {
        let f = f.unwrap();
        if f.file_type().unwrap().is_file() {
            std::fs::copy(f.path(), dir.join(f.file_name())).unwrap();
        }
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
    let groups = query::dups(&s, true).unwrap();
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
        format!("brickyard {}", env!("BRICKYARD_BUILD_VERSION"))
    );
    assert!(out.starts_with(&format!("brickyard {}", env!("CARGO_PKG_VERSION"))));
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
    let stale = query::show(&s, "helper").unwrap();
    assert!(stale.contains("changed since the index"), "{stale}");
    // A line is read from the file as it is now, so it cannot be stale.
    let gone = query::show(&s, "a.py:6").unwrap();
    assert!(gone.contains("has 1 lines; no line 6"), "{gone}");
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
    assert_eq!(query::dups(&s, false).unwrap().len(), 3);
}

#[test]
fn dups_on_an_empty_store_says_nothing_is_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let Err(said) = query::dups(&s, false) else {
        panic!("an empty store answered");
    };
    let said = said.to_string();
    assert!(said.contains("nothing is indexed"), "{said}");
    assert!(said.contains(".by.db"), "{said}");
}

#[test]
fn dups_on_files_with_no_code_answers_with_no_copies() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.py"), "LIMIT = 1\n").unwrap();
    let s = open(dir.path());
    assert!(query::dups(&s, false).unwrap().is_empty());
}

#[test]
fn dups_over_a_manifest_that_was_never_indexed_names_the_store() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("alpha")).unwrap();
    std::fs::write(
        dir.path().join("repos.toml"),
        "[[repo]]\nname = \"alpha\"\npath = \"alpha\"\nkind = \"personal\"\nstatus = \"active\"\n",
    )
    .unwrap();
    let db = dir.path().join("never.db");
    let out = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .arg("--manifest")
        .arg(dir.path().join("repos.toml"))
        .arg("--db")
        .arg(&db)
        .args(["--no-refresh", "dups"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("nothing is indexed in"), "{said}");
    assert!(said.contains("never.db"), "{said}");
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

#[test]
fn show_of_a_file_lists_every_part_and_constant_and_map_of_it_stays_short() {
    let dir = tempfile::tempdir().unwrap();
    let write = |rel: &str, text: &str| {
        std::fs::create_dir_all(dir.path().join(rel).parent().unwrap()).unwrap();
        std::fs::write(dir.path().join(rel), text).unwrap();
    };
    write(
        "src/store.py",
        "LIMIT = 3\n\n\nclass Store:\n    def read(self, key):\n        return key\n\n\ndef load(path):\n    inner = 1\n    return Store().read(path)\n",
    );
    write(
        "web/rail.ts",
        "export const RAIL_WIDE_PX = 320;\nconst pick = (a: number) => a;\nexport function wide() { const local = 1; return RAIL_WIDE_PX + local; }\n",
    );
    write(
        "src/use.py",
        "from store import load\n\n\ndef go(f):\n    return f.read(), load(f)\n",
    );
    let s = open(dir.path());
    let one =
        |at: &str| brickyard::lookup::show(&s, &[at.to_string()], &Default::default()).unwrap();
    assert_eq!(
        one("src/store.py"),
        "src/store.py  lines 11, parts 3, constants 1\n  1-1 LIMIT = 3\n  4-6 class Store:\n    5-6 def read(self, key):\n  9-11 def load(path):\n"
    );
    // The end of a path is enough, and only module-level values are listed.
    let rail = one("rail.ts");
    assert!(
        rail.contains("1-1 export const RAIL_WIDE_PX = 320;"),
        "{rail}"
    );
    assert!(rail.contains("2-2 const pick = (a: number) =>"), "{rail}");
    assert!(!rail.contains("local"), "{rail}");
    assert!(one("store.py:5").contains("return key"));
    let two = brickyard::lookup::show(
        &s,
        &["load".into(), "Store.read".into()],
        &Default::default(),
    )
    .unwrap();
    assert!(
        two.contains("return Store().read(path)") && two.contains("return key"),
        "{two}"
    );

    let map = brickyard::graph::map(&s, Some("src/store.py")).unwrap();
    assert!(map.contains("5-6 def read(self, key):"), "{map}");
    assert!(map.contains("imported by src/use.py"), "{map}");
    assert!(
        map.contains("not listed:") && !map.contains("calls src/"),
        "{map}"
    );
}

#[test]
fn constants_of_every_language_are_the_module_level_ones() {
    use brickyard::parse::{Lang, constants};
    let lines = |lang: Lang, src: &str| -> Vec<String> {
        constants(lang, src.as_bytes())
            .into_iter()
            .map(|c| c.text)
            .collect()
    };
    let rust = "const A: u8 = 1;\nimpl S {\n    const B: u8 = 2;\n    fn f() { const C: u8 = 3; }\n}\nstatic D: u8 = 4;\n";
    assert_eq!(
        lines(Lang::Rust, rust),
        ["const A: u8 = 1;", "const B: u8 = 2;", "static D: u8 = 4;"]
    );
    let go = "package p\nconst (\n\tA = 1\n\tB = 2\n)\nvar C = 3\nfunc f() { const d = 4 }\n";
    assert_eq!(lines(Lang::Go, go), ["A = 1", "B = 2", "var C = 3"]);
    let cs = "namespace N;\nclass K {\n    public const int A = 1;\n    static readonly string B = \"x\";\n    int c;\n}\n";
    assert_eq!(
        lines(Lang::CSharp, cs),
        [
            "public const int A = 1;",
            "static readonly string B = \"x\";"
        ]
    );
}

#[test]
fn text_finds_literals_inside_parts_and_outside_them_with_their_lines() {
    let dir = tempfile::tempdir().unwrap();
    let write = |rel: &str, text: &str| {
        std::fs::create_dir_all(dir.path().join(rel).parent().unwrap()).unwrap();
        std::fs::write(dir.path().join(rel), text).unwrap();
    };
    write(
        "src/a.py",
        "KEY = \"no such key\"\n\n\nclass Store:\n    def read(self, k):\n        raise KeyError(\"no such key\")\n        # subworldRevisionX\n",
    );
    write(
        "tests/test_a.py",
        "def test_read():\n    assert \"no such key\"\n",
    );
    write("package.json", "{\n  \"name\": \"worldRevision\"\n}\n");
    // Enough parts that the derived depth covers every match below.
    let filler: String = (0..40)
        .map(|i| format!("def f{i}():\n    pass\n"))
        .collect();
    write("src/filler.py", &filler);
    let s = open(dir.path());
    let ask = |literals: &[&str], ignore_case: bool| {
        brickyard::text::search(
            &s,
            &brickyard::text::Search {
                literals: literals.iter().map(|l| l.to_string()).collect(),
                ignore_case,
                ..Default::default()
            },
            None,
        )
        .unwrap()
    };
    // Infixes count, code comes before data and every line of code sits under the part around it.
    assert_eq!(
        ask(&["no such key", "worldRevision"], false),
        "5 matching lines for \"no such key\", \"worldRevision\"\nsrc/a.py\n  outside parts\n    1: KEY = \"no such key\"\n  5-7 fn Store.read\n    6: raise KeyError(\"no such key\")\n    7: # subworldRevisionX\ntests/test_a.py\n  1-2 fn test_read\n    2: assert \"no such key\"\npackage.json\n  1- {\n  2: \"name\": \"worldRevision\"\n  3- }\n"
    );
    assert!(ask(&["NO SUCH"], false).starts_with("no match"));
    assert!(ask(&["NO SUCH"], true).contains("6: raise KeyError"));
}

#[test]
fn text_cuts_each_literal_on_its_own_and_says_how_much_it_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let many: String = (0..2000)
        .map(|i| format!("    x = {i}  # common\n"))
        .collect();
    std::fs::write(
        dir.path().join("a.py"),
        format!("def f():\n{many}    return 1  # rare\n"),
    )
    .unwrap();
    let s = open(dir.path());
    let q = |all| brickyard::text::Search {
        literals: vec!["common".into(), "rare".into()],
        all,
        ..Default::default()
    };
    let cut = brickyard::text::search(&s, &q(false), None).unwrap();
    assert!(cut.contains("2001 matching lines"), "{cut}");
    assert!(cut.contains("# common") && cut.contains("# rare"), "{cut}");
    assert!(cut.contains("not printed: "), "{cut}");
    let all = brickyard::text::search(&s, &q(true), None).unwrap();
    assert_eq!(all.matches("# common").count(), 2000);
}

#[test]
fn callers_marks_exact_and_by_name_uses_and_names_the_tests_that_import() {
    let dir = tempfile::tempdir().unwrap();
    let write = |rel: &str, text: &str| {
        std::fs::create_dir_all(dir.path().join(rel).parent().unwrap()).unwrap();
        std::fs::write(dir.path().join(rel), text).unwrap();
    };
    write(
        "src/lock.py",
        "def holds(path):\n    return path\n\n\ndef twice(p):\n    return holds(holds(p))\n",
    );
    write(
        "src/run.py",
        "from lock import holds\n\n\ndef run(p):\n    return holds(p)\n\n\ndef table():\n    return [holds]\n",
    );
    write(
        "tests/test_lock.py",
        "from lock import holds\n\n\ndef test_holds():\n    assert holds(1) == 1\n",
    );
    write(
        "src/other.py",
        "# holds is described here\ndef holds_all(x):\n    return x.holds_not\n",
    );
    // Enough parts that the derived depth covers every caller.
    let filler: String = (0..40)
        .map(|i| format!("def f{i}():\n    pass\n"))
        .collect();
    write("src/filler.py", &filler);
    let s = open(dir.path());
    let ask = |name: &str| brickyard::callers::callers(&s, name, None, None, false).unwrap();
    let out = ask("holds");
    assert!(out.contains("defines src/lock.py:1-2 fn holds"), "{out}");
    assert!(
        out.contains("[by-name] src/run.py:5 run: return holds(p)"),
        "{out}"
    );
    assert!(
        out.contains("[by-name, test] tests/test_lock.py:5 test_holds:"),
        "{out}"
    );
    assert!(
        out.contains("[by-name use] src/run.py:9 table: return [holds]"),
        "{out}"
    );
    assert!(
        out.contains("tests importing src/lock.py: tests/test_lock.py"),
        "{out}"
    );
    assert!(out.contains("imported by src/lock.py: src/run.py"), "{out}");
    assert!(out.contains("[exact] src/lock.py:6 twice:"), "{out}");
    assert!(
        !out.contains("other.py") && !out.contains("top level"),
        "{out}"
    );
    let module = ask("lock");
    assert!(
        module.contains("tests importing src/lock.py: tests/test_lock.py"),
        "{module}"
    );
    assert!(ask("nothing_at_all").starts_with("no indexed part or module"));
}
