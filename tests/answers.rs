//! One call answers what a chain of grep and ranged reads did: every text file, several targets, a commit.

use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// (succeeded, stdout and stderr).
fn call(dir: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .current_dir(dir)
        // Grammars the developer has fetched must not change what these tests read.
        .env("XDG_STATE_HOME", dir.join(".git/state"))
        .args(["--root", ".", "--db", ".git/by.db"])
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

fn run(dir: &Path, args: &[&str]) -> String {
    let (ok, out) = call(dir, args);
    assert!(ok, "{args:?}: {out}");
    out
}

/// A committed checkout with code, the files no parser reads, a binary and an ignored file.
fn checkout() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write(
        d,
        "src/stores.go",
        "package stores\n\ntype httpStore struct{}\n\nfunc (s *httpStore) Put(k string) error {\n\treturn nil\n}\n\ntype memStore struct{}\n\nfunc (s *memStore) Put(k string) error {\n\tprintln(\"needle go\")\n\treturn nil\n}\n",
    );
    write(d, "src/a.py", "def load(p):\n    x = p\n    return x\n");
    write(d, "tests/test_a.py", "def load():\n    return 1\n");
    write(
        d,
        "README.md",
        "# Title\n\n## Deploy steps\n\nrun the needle md command\n",
    );
    write(
        d,
        "deploy/compose.yaml",
        "services:\n  web:\n    image: needle yaml\n  db:\n    image: pg\n",
    );
    write(
        d,
        "Dockerfile",
        "FROM alpine AS build\nRUN echo needle docker\n",
    );
    write(d, "run.sh", "#!/bin/sh\nstart() {\n  echo needle sh\n}\n");
    write(d, "x.toml", "[tool.x]\nkey = \"needle toml\"\n");
    write(d, "notes.txt", "before\nneedle plain\nafter\n");
    write(d, "blob.bin", "needle bin\0\0\0");
    write(d, ".gitignore", "ignored.log\n");
    write(d, "ignored.log", "needle ignored\n");
    // Enough parts that the derived depth covers every match and candidate.
    let filler: String = (0..100)
        .map(|i| format!("def f{i}():\n    pass\n"))
        .collect();
    write(d, "src/filler.py", &filler);
    git(d, &["init", "-q"]);
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "one"]);
    dir
}

#[test]
fn text_reads_every_tracked_text_file_and_says_what_each_line_is_under() {
    let dir = checkout();
    let out = run(dir.path(), &["text", "needle"]);
    for expected in [
        "src/stores.go\n  11-14 method memStore.Put\n    12: println(\"needle go\")\n",
        "README.md\n  3-5 ## Deploy steps\n    5: run the needle md command\n",
        "deploy/compose.yaml\n  2-3 services.web\n    3: image: needle yaml\n",
        "Dockerfile\n  1-2 FROM alpine AS build\n    2: RUN echo needle docker\n",
        "run.sh\n  2-4 start()\n    3: echo needle sh\n",
        "x.toml\n  1-2 [tool.x]\n    2: key = \"needle toml\"\n",
        "notes.txt\n  1- before\n  2: needle plain\n  3- after\n",
    ] {
        assert!(out.contains(expected), "missing {expected:?} in {out}");
    }
    for skipped in ["blob.bin", "ignored.log", "needle bin"] {
        assert!(!out.contains(skipped), "{out}");
    }

    // A new file is searched; a new dot file may hold a secret, so it is named and nothing of it printed.
    write(dir.path(), "new.yaml", "a: needle fresh\n");
    write(dir.path(), ".env", "B=needle fresh\n");
    let out = run(dir.path(), &["text", "needle fresh"]);
    assert!(
        out.contains("new.yaml") && out.contains(".env\n  line 1: [withheld"),
        "{out}"
    );
    assert_eq!(out.matches("needle fresh\n").count(), 1, "{out}");
}

#[test]
fn show_answers_every_target_and_a_miss_fails_only_itself() {
    let dir = checkout();
    let out = run(
        dir.path(),
        &[
            "show",
            "memStore.Put",
            "deploy/compose.yaml:web",
            "run.sh:2-3",
            "nothing_at_all",
            "README.md:5",
        ],
    );
    for expected in [
        "println(\"needle go\")",
        "deploy/compose.yaml:2-3 of 5 lines\n  web:\n    image: needle yaml\n",
        "run.sh:2-3 of 4 lines\nstart() {\n  echo needle sh\n",
        "no part at nothing_at_all",
        "under 3-5 ## Deploy steps\n",
    ] {
        assert!(out.contains(expected), "missing {expected:?} in {out}");
    }
}

#[test]
fn show_of_a_shared_name_prints_the_likeliest_and_lists_the_rest() {
    let dir = checkout();
    let out = run(dir.path(), &["show", "load"]);
    assert!(
        out.starts_with("2 parts; showing load (not a test)\nsrc/a.py:1-3\ndef load(p):"),
        "{out}"
    );
    assert!(out.contains("others:\n  tests/test_a.py:1-2"), "{out}");

    // A qualifier nothing has: the parts with that method are offered.
    let out = run(dir.path(), &["show", "Store.Put"]);
    assert!(out.contains("no part is named Store.Put"), "{out}");
    assert!(
        out.contains("memStore.Put") && out.contains("httpStore.Put"),
        "{out}"
    );
}

#[test]
fn show_and_text_read_a_ref_without_a_checkout() {
    let dir = checkout();
    let d = dir.path();
    write(d, "src/a.py", "def load(p):\n    return 'changed'\n");
    write(d, "deploy/compose.yaml", "services: {}\n");

    let out = run(d, &["text", "needle yaml", "--ref", "HEAD"]);
    assert!(out.starts_with("at HEAD: commit "), "{out}");
    assert!(out.contains("3: image: needle yaml"), "{out}");
    assert!(run(d, &["text", "needle yaml"]).starts_with("no match"));

    let out = run(
        d,
        &["show", "load", "deploy/compose.yaml:web", "--ref", "HEAD"],
    );
    assert!(
        out.contains("src/a.py @ HEAD ") && out.contains("x = p") && !out.contains("changed"),
        "{out}"
    );
    assert!(out.contains("image: needle yaml"), "{out}");

    let (ok, out) = call(d, &["text", "needle", "--ref", "no-such-ref"]);
    assert!(!ok && out.contains("no-such-ref"), "{out}");
    let (ok, out) = call(d, &["show", "load", "--ref=--all"]);
    assert!(!ok && out.contains("--all"), "{out}");
}

#[test]
fn show_sees_edited_new_and_removed_files_without_a_refresh() {
    let dir = checkout();
    let d = dir.path();
    assert!(run(d, &["show", "load"]).contains("x = p"));
    write(d, "src/a.py", "def load(p):\n    return 'edited'\n");
    write(d, "src/b.py", "def brand_new():\n    return 2\n");
    std::fs::remove_file(d.join("tests/test_a.py")).unwrap();
    let out = run(d, &["show", "load", "brand_new"]);
    assert!(out.contains("return 'edited'"), "{out}");
    assert!(out.contains("return 2"), "{out}");
    assert!(!out.contains("test_a.py"), "{out}");
}

#[test]
fn show_runs_the_codex_only_when_asked() {
    let dir = checkout();
    let out = run(dir.path(), &["show", "memStore.Put"]);
    assert!(
        out.ends_with("code checks not run: --findings (MCP findings) runs them\n"),
        "{out}"
    );
    let asked = run(dir.path(), &["show", "memStore.Put", "--findings"]);
    assert!(!asked.contains("code checks not run"), "{asked}");
}

#[test]
fn a_common_name_answers_with_totals_the_nearest_lines_and_how_to_get_the_rest() {
    let dir = checkout();
    let d = dir.path();
    write(d, "src/def.py", "def common_zq():\n    pass\n");
    for stem in ["one", "two"] {
        let body: String = (0..300)
            .map(|i| format!("def use_{stem}_{i}():\n    common_zq()  # padding\n"))
            .collect();
        write(d, &format!("src/{stem}.py"), &body);
    }
    for (command, total) in [("callers", "600 callers"), ("text", "601 matching lines")] {
        let out = run(d, &[command, "common_zq"]);
        // Every total is stated, the whole is bounded, and the rest is one command away.
        assert!(
            out.len() < 20_000,
            "{command} printed {} characters",
            out.len()
        );
        assert!(out.contains(total), "{out}");
        assert!(out.contains("per repo and file:"), "{out}");
        for file in ["src/one.py 300", "src/two.py 300"] {
            assert!(out.contains(file), "missing {file} in {out}");
        }
        let shown = out.matches("common_zq()  # padding").count();
        assert!(shown > 0 && shown < 600, "{out}");
        assert!(out.contains("not printed: "), "{out}");
        assert!(out.contains(&format!("{command} common_zq --all")), "{out}");
        let all = run(d, &[command, "common_zq", "--all"]);
        assert_eq!(all.matches("common_zq()  # padding").count(), 600);
    }
}

#[test]
fn text_and_callers_find_tracked_files_that_an_ignore_rule_or_attribute_matches() {
    let dir = checkout();
    let d = dir.path();
    write(
        d,
        "gen/kept.py",
        "def kept():\n    return load('needle kept')\n",
    );
    write(d, "data.lock", "needle attr\n");
    write(d, ".gitattributes", "*.lock -diff\n");
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "two"]);
    write(d, ".gitignore", "ignored.log\ngen/\n*.lock\n");

    let out = run(d, &["text", "needle"]);
    for expected in ["gen/kept.py", "needle kept", "data.lock", "needle attr"] {
        assert!(out.contains(expected), "missing {expected:?} in {out}");
    }
    assert!(!out.contains("needle ignored"), "{out}");
    let out = run(d, &["callers", "load"]);
    assert!(out.contains("gen/kept.py"), "{out}");
}

#[test]
fn a_commit_answers_a_path_typed_from_above_the_repo_and_names_the_ref_when_it_lacks_the_file() {
    let above = tempfile::tempdir().unwrap();
    let d = above.path().join("repo");
    write(&d, "src/stays.py", "def stays():\n    return 1\n");
    write(&d, "src/gone.py", "def gone():\n    return 'needle gone'\n");
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "one"]);
    git(&d, &["branch", "old"]);
    std::fs::remove_file(d.join("src/gone.py")).unwrap();
    git(&d, &["commit", "-qam", "two"]);

    let call = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .current_dir(above.path())
            .args(["--root", "repo", "--db", "by.db"])
            .args(args)
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    };
    let out = call(&["show", "repo/src/gone.py", "--ref", "old"]);
    assert!(out.contains("def gone"), "{out}");
    for target in ["repo/src/gone.py:1-2", "repo/src/gone.py:gone"] {
        let out = call(&["show", target, "--ref", "old"]);
        assert!(out.contains("needle gone"), "{target}: {out}");
    }
    let out = call(&[
        "text",
        "needle",
        "--path",
        "repo/src/gone.py",
        "--ref",
        "old",
    ]);
    assert!(out.contains("needle gone"), "{out}");

    let out = call(&["show", "repo/src/never.py:1-2", "--ref", "old"]);
    assert!(out.contains("no file src/never.py at old"), "{out}");
    let out = call(&["show", "src/never.cs", "--ref", "old"]);
    assert!(out.contains("no file src/never.cs at old"), "{out}");
    let out = call(&[
        "text",
        "needle",
        "--path",
        "repo/src/never.py",
        "--ref",
        "old",
    ]);
    assert!(out.contains("no file matches src/never.py at old"), "{out}");
}

#[test]
fn a_secret_file_is_named_with_its_lines_and_its_content_is_withheld() {
    let dir = checkout();
    let d = dir.path();
    write(d, ".env", "# head\nTOKEN_NAME=hunter2-env\n");
    write(d, "server.pem", "-----BEGIN-----\nTOKEN_NAME hunter2-pem\n");
    write(d, "conf/prod.env", "TOKEN_NAME=hunter2-prod\n");
    write(
        d,
        "src/secrets.py",
        "TOKEN_NAME = 'read from the environment'\n",
    );
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "two"]);
    write(d, "credentials.json", "{\"TOKEN_NAME\": \"hunter2-new\"}\n");
    write(d, ".env.local", "TOKEN_NAME=hunter2-local\n");

    for args in [
        &["text", "TOKEN_NAME"][..],
        &["text", "TOKEN_NAME", "--all"],
        &["text", "TOKEN_NAME", "--ref", "HEAD"],
        &["callers", "TOKEN_NAME"],
        &["show", ".env"],
        &["show", ".env:1-2", "server.pem:2", "credentials.json"],
        &["show", ".env:TOKEN_NAME", "--ref", "HEAD"],
    ] {
        let out = run(d, args);
        assert!(!out.contains("hunter2"), "{args:?}: {out}");
        assert!(out.contains("withheld"), "{args:?}: {out}");
    }
    let out = run(d, &["text", "TOKEN_NAME"]);
    for named in [
        ".env\n  line 2:",
        "server.pem\n  line 2:",
        "conf/prod.env\n  line 1:",
        "credentials.json\n  line 1:",
        ".env.local\n  line 1:",
        "read from the environment",
    ] {
        assert!(out.contains(named), "missing {named:?} in {out}");
    }
}

#[test]
fn the_files_named_beside_a_shared_name_order_it_by_language_and_pick_it_by_file() {
    let dir = checkout();
    let d = dir.path();
    write(
        d,
        "tools/state.py",
        "def waiting():\n    a = 1\n    b = 2\n    return a + b\n",
    );
    write(
        d,
        "tools/state.mjs",
        "export function waiting() {\n  return 3;\n}\n",
    );
    write(
        d,
        "tools/use.mjs",
        "import { waiting } from './state.mjs';\nwaiting();\n",
    );

    let out = run(d, &["show", "waiting", "tools/use.mjs:1-2"]);
    assert!(
        out.starts_with(
            "2 parts are named waiting and nothing in the question says which is meant"
        ),
        "{out}"
    );
    assert!(out.contains("tools/state.py:1-4  python"), "{out}");
    assert!(
        out.contains("the source below is just the one in the language of the files you named: tools/state.mjs:1-3\n"),
        "{out}"
    );

    // A file named beside it that holds one of them says more than its language.
    let out = run(d, &["show", "waiting", "tools/state.py:1-1"]);
    assert!(
        out.starts_with("2 parts; showing waiting (in a file you named)\ntools/state.py:1-4\n"),
        "{out}"
    );
}

#[test]
fn a_tie_names_every_candidate_with_its_language_before_showing_one() {
    let dir = checkout();
    let d = dir.path();
    write(
        d,
        "tools/state.py",
        "def waiting():\n    a = 1\n    b = 2\n    return a + b\n",
    );
    write(
        d,
        "tools/state.mjs",
        "export function waiting() {\n  return 3;\n}\n",
    );

    let out = run(d, &["show", "waiting"]);
    let head = out.split("\nthe source below is just").next().unwrap();
    assert!(
        head.starts_with(
            "2 parts are named waiting and nothing in the question says which is meant"
        ),
        "{out}"
    );
    assert!(head.contains("tools/state.py:1-4  python"), "{out}");
    assert!(head.contains("tools/state.mjs:1-3  javascript"), "{out}");
    assert!(
        out.contains(
            "the source below is just the longest one: tools/state.py:1-4\ndef waiting():"
        ),
        "{out}"
    );
}

#[test]
fn a_shared_language_alone_does_not_pick_among_same_named_parts() {
    let dir = checkout();
    let d = dir.path();
    let python = "def helper():\n    a = 1\n    return a\n";
    write(d, "x/util.py", python);
    write(d, "y/util.py", python);
    write(d, "z/tool.py", "def helper():\n    return 1\n");
    write(d, "lib.rs", "fn helper() {}\n");
    write(d, "z/tool.rs", "fn other() {}\n");

    let out = run(d, &["show", "helper", "z/tool.rs"]);
    let head = out.split("\nthe source below is just").next().unwrap();
    assert!(
        head.contains("4 parts are named helper and nothing in the question says which is meant"),
        "{out}"
    );
    for part in [
        "lib.rs:1-1  rust",
        "x/util.py:1-3  python",
        "y/util.py:1-3  python",
        "z/tool.py:1-2  python",
    ] {
        assert!(head.contains(part), "{part}: {out}");
    }
    assert!(head.find("lib.rs:") < head.find("x/util.py:"), "{out}");
    assert!(
        out.contains(
            "the source below is just the one in the language of the files you named: lib.rs:1-1\nfn helper() {}"
        ),
        "{out}"
    );

    // Without the other target, two of one length are left to their paths.
    std::fs::remove_file(d.join("lib.rs")).unwrap();
    std::fs::remove_file(d.join("z/tool.py")).unwrap();
    let out = run(d, &["show", "helper"]);
    assert!(
        out.contains("the source below is just the first by path: x/util.py:1-3\ndef helper():"),
        "{out}"
    );
}

/// A tracked link with an open name, whose target's path even holds the word asked for.
#[cfg(unix)]
fn linked_secret() -> tempfile::TempDir {
    let dir = checkout();
    let d = dir.path();
    write(
        d,
        "conf/TOKEN_NAME.env",
        "TOKEN_NAME=hunter2-linked\ndef login(): return 'hunter2-linked'\n",
    );
    std::os::unix::fs::symlink("conf/TOKEN_NAME.env", d.join("memo.txt")).unwrap();
    std::os::unix::fs::symlink("conf/TOKEN_NAME.env", d.join("memo.py")).unwrap();
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "links"]);
    dir
}

#[cfg(unix)]
#[test]
fn show_withholds_a_secret_behind_an_open_link() {
    let dir = linked_secret();
    for args in [
        &["show", "memo.txt"][..],
        &["show", "memo.py"],
        &["show", "memo.txt:1"],
        &["show", "memo.txt:1-1"],
    ] {
        let (_, out) = call(dir.path(), args);
        assert!(!out.contains("hunter2"), "{args:?}: {out}");
    }
    let out = run(dir.path(), &["show", "memo.txt"]);
    assert!(out.contains("withheld"), "{out}");
}

/// From a subdirectory the name is looked up among the listed files, links included.
#[cfg(unix)]
#[test]
fn show_withholds_a_part_behind_an_open_link() {
    let dir = linked_secret();
    let d = dir.path();
    for cwd in [".", "conf"] {
        let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .current_dir(d.join(cwd))
            .arg("--root")
            .arg(d)
            .arg("--db")
            .arg(d.join(".git/by.db"))
            .args(["show", "memo.py:login"])
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
        assert!(!out.contains("hunter2"), "{cwd}: {out}");
        assert!(out.contains("withheld"), "{cwd}: {out}");
    }
}

/// The index still holds the parts of the file that was there.
#[cfg(unix)]
#[test]
fn map_withholds_an_indexed_file_that_became_a_link_to_a_secret() {
    let dir = linked_secret();
    let d = dir.path();
    assert!(run(d, &["map", "src/a.py"]).contains("load"));
    std::fs::remove_file(d.join("src/a.py")).unwrap();
    std::os::unix::fs::symlink("../conf/TOKEN_NAME.env", d.join("src/a.py")).unwrap();
    let (_, out) = call(d, &["map", "src/a.py"]);
    assert!(!out.contains("login"), "{out}");
}

/// The same content, moved under a secret name with a link left behind: the index still matches it.
#[cfg(unix)]
#[test]
fn show_as_json_withholds_an_indexed_file_that_became_a_link_to_a_secret() {
    let dir = linked_secret();
    let d = dir.path();
    let before = run(d, &["show", "--json", "src/a.py:1"]);
    assert!(
        before.contains("x = p") && before.contains("(p)"),
        "{before}"
    );
    std::fs::rename(d.join("src/a.py"), d.join("conf/a.env")).unwrap();
    std::os::unix::fs::symlink("../conf/a.env", d.join("src/a.py")).unwrap();
    // One part, and every part of the file: neither its source nor its signature is printed.
    for target in ["src/a.py:1", "src/a.py"] {
        let (_, out) = call(d, &["--no-refresh", "show", "--json", target]);
        assert!(out.contains("load"), "{out}");
        assert!(!out.contains("x = p"), "{out}");
        assert!(!out.contains("(p)"), "{out}");
        assert!(out.contains("withheld"), "{out}");
    }
}

#[cfg(unix)]
#[test]
fn callers_withholds_a_secret_behind_an_open_link() {
    let dir = linked_secret();
    let (_, out) = call(dir.path(), &["callers", "TOKEN_NAME"]);
    assert!(!out.contains("hunter2"), "{out}");
}
