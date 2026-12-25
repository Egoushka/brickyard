//! `twins`: what is said about the functions a change added, and what is left alone. It reads an indexed store and
//! writes nothing to it.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_brickyard");

fn write(p: &Path, text: &str) {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, text).unwrap();
}

const SLUG: &str = "def github_slug(url):
    found = PATTERN.match(url.strip())
    if found is None:
        return None
    return f\"{found[1]}/{found[2]}\"
";

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    /// An indexed repo holding `files`.
    fn new(files: &[(&str, &str)]) -> Repo {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            write(&dir.path().join(path), text);
        }
        let repo = Repo { dir };
        repo.run(&["index"]);
        repo
    }

    fn path(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn run(&self, args: &[&str]) -> String {
        let out = Command::new(BIN)
            .arg("--root")
            .arg(self.path())
            .arg("--db")
            .arg(self.path().join(".by.db"))
            .args(args)
            .current_dir(self.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// What a refused `args` says.
    fn refused(&self, args: &[&str]) -> String {
        let out = Command::new(BIN)
            .arg("--root")
            .arg(self.path())
            .arg("--db")
            .arg(self.path().join(".by.db"))
            .args(args)
            .current_dir(self.path())
            .output()
            .unwrap();
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    /// Write `new` at `path` after the store was built, and ask about the change from `old`.
    fn change(&self, path: &str, old: &str, new: &str) -> Value {
        write(&self.path().join(path), new);
        let before = self.path().join(".before");
        std::fs::write(&before, old).unwrap();
        let out = self.run(&["twins", path, "--old", before.to_str().unwrap(), "--json"]);
        serde_json::from_str(&out).unwrap()
    }
}

fn found(answer: &Value) -> Vec<(String, String, String)> {
    answer["twins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let s = |v: &Value| v.as_str().unwrap().to_string();
            (s(&t["new"]["name"]), s(&t["path"]), s(&t["same"]))
        })
        .collect()
}

fn one(name: &str, path: &str, same: &str) -> Vec<(String, String, String)> {
    vec![(name.to_string(), path.to_string(), same.to_string())]
}

#[test]
fn copies_are_facts_and_a_reworded_one_a_suggestion() {
    let repo = Repo::new(&[("lib.py", SLUG)]);
    let copy = repo.change("a.py", "", SLUG);
    assert_eq!(found(&copy), one("github_slug", "lib.py", "text"));
    assert_eq!(copy["twins"][0]["line"], 1);

    let renamed = SLUG
        .replace("github_slug", "owner_and_repo")
        .replace("url", "remote")
        .replace("found", "m");
    let answer = repo.change("b.py", "", &renamed);
    assert_eq!(found(&answer), one("owner_and_repo", "lib.py", "renamed"));

    let reworded = "def slug_of_github(url):
    found = PATTERN.match(url)
    return f\"{found[1]}/{found[2]}\" if found else None
";
    let answer = repo.change("c.py", "", reworded);
    assert_eq!(found(&answer), one("slug_of_github", "lib.py", "job"));
}

#[test]
fn a_look_alike_that_calls_other_things_or_shares_only_a_name_is_left_alone() {
    let repo = Repo::new(&[
        (
            "lib.py",
            "def read_name(row):\n    return clean(row.name)\n",
        ),
        ("other.py", "def handle(event):\n    log(event)\n"),
    ]);
    // The same shape with another call and another member.
    let answer = repo.change(
        "a.py",
        "",
        "def read_title(page):\n    return trim(page.title)\n",
    );
    assert_eq!(found(&answer), vec![]);
    let answer = repo.change(
        "b.py",
        "",
        "def handle(request):\n    queue.put(request.body, timeout=LIMIT)\n",
    );
    assert_eq!(found(&answer), vec![]);
}

#[test]
fn a_caller_is_no_second_copy() {
    let repo = Repo::new(&[(
        "prices.py",
        "def price(model):\n    return TABLE.get(model)\n",
    )]);
    let answer = repo.change(
        "usage.py",
        "",
        "def price(model):\n    import prices\n    return prices.price(model)\n",
    );
    assert_eq!(answer["added"].as_array().unwrap().len(), 1);
    assert_eq!(found(&answer), vec![]);
}

#[test]
fn only_what_the_change_added_is_asked_about() {
    let repo = Repo::new(&[("lib.py", SLUG)]);
    // An edit of a function the file had.
    let answer = repo.change("a.py", SLUG, &SLUG.replace("strip()", "lower()"));
    assert_eq!(answer["added"], serde_json::json!([]));
    // A rename inside the file.
    let answer = repo.change("b.py", SLUG, &SLUG.replace("github_slug", "slug"));
    assert_eq!(answer["added"], serde_json::json!([]));
    // The edited file's own older copy in the store is not its twin.
    let answer = repo.change("lib.py", "", SLUG);
    assert_eq!(found(&answer), vec![]);
    // A test is not asked about.
    let answer = repo.change("tests/a.py", "", SLUG);
    assert_eq!(answer["added"], serde_json::json!([]));
}

#[test]
fn a_function_moved_away_is_not_a_twin_and_the_store_is_not_written() {
    let repo = Repo::new(&[("lib.py", SLUG)]);
    let db = std::fs::read(repo.path().join(".by.db")).unwrap();
    std::fs::remove_file(repo.path().join("lib.py")).unwrap();
    let answer = repo.change("moved.py", "", SLUG);
    assert_eq!(found(&answer), vec![]);
    assert_eq!(answer["gone"], 1, "{answer}");
    assert_eq!(std::fs::read(repo.path().join(".by.db")).unwrap(), db);
}

#[test]
fn a_changed_file_is_read_again_and_answers_with_its_line_now() {
    let repo = Repo::new(&[("lib.py", SLUG)]);
    write(
        &repo.path().join("lib.py"),
        &format!("import re\n\n\n{SLUG}"),
    );
    let answer = repo.change("a.py", "", SLUG);
    assert_eq!(answer["twins"][0]["line"], 4);
}

#[test]
fn a_method_is_compared_inside_its_class() {
    let body = "class A {
  clock(at: number): string {
    return new Date(at).toLocaleString(undefined, { hour: '2-digit' });
  }
}
";
    let repo = Repo::new(&[("a.ts", body)]);
    let answer = repo.change("b.ts", "", &body.replace("class A", "class B"));
    assert_eq!(found(&answer), one("clock", "a.ts", "text"));
}

#[test]
fn a_store_with_nothing_to_compare_says_so_instead_of_no_twin() {
    for (files, say) in [
        (&[][..], "nothing is indexed in"),
        (&[("a.py", "LIMIT = 1\n")][..], "no code parts"),
    ] {
        let repo = Repo::new(files);
        write(&repo.path().join("b.py"), SLUG);
        let said = repo.refused(&["twins", "b.py"]);
        assert!(said.contains(say) && said.contains(".by.db"), "{said}");
    }
}

#[test]
fn a_copy_written_into_an_indexed_function_after_the_index_is_still_found() {
    let full = "def load_config(path, retries, timeout, encoding, strict):
    attempts = [retries for _ in range(timeout)]
    with open(path, encoding=encoding) as handle:
        body = handle.read()
    if strict and not body:
        raise ValueError(path)
    return body, attempts
";
    let repo = Repo::new(&[("a.py", "def load_config(path):\n    return path\n")]);
    write(&repo.path().join("a.py"), full);
    let answer = repo.change("new.py", "", full);
    assert_eq!(found(&answer), one("load_config", "a.py", "text"));
}

#[test]
fn the_answer_says_how_old_the_index_is() {
    let repo = Repo::new(&[("lib.py", SLUG)]);
    // With a twin to name and without one.
    for (path, text) in [("a.py", SLUG), ("b.py", "def other(x):\n    return x\n")] {
        let answer = repo.change(path, "", text);
        let behind = answer["behind"].as_str().unwrap();
        assert!(
            behind.starts_with("index checked ") && behind.contains("may be missing"),
            "{behind}"
        );
        let said = repo.run(&["twins", path]);
        assert!(
            said.lines().count() == 2 && said.contains("\nindex checked "),
            "{said}"
        );
    }
}

#[test]
fn a_file_that_cannot_be_parsed_is_not_called_free_of_copies() {
    let repo = Repo::new(&[("lib.py", SLUG)]);
    write(&repo.path().join("notes.zzz"), "open_door(name)\n");
    let said = repo.run(&["twins", "notes.zzz"]);
    assert!(
        said.starts_with("not checked: ") && !said.contains("no twin"),
        "{said}"
    );
    let answer: Value = serde_json::from_str(&repo.run(&["twins", "notes.zzz", "--json"])).unwrap();
    assert!(answer["unchecked"].is_string(), "{answer}");
}

#[cfg(unix)]
#[test]
fn an_indexed_file_that_now_links_to_a_secret_is_not_opened() {
    let repo = Repo::new(&[("lib.py", SLUG)]);
    write(&repo.path().join(".env"), SLUG);
    std::fs::remove_file(repo.path().join("lib.py")).unwrap();
    std::os::unix::fs::symlink(".env", repo.path().join("lib.py")).unwrap();
    let answer = repo.change("a.py", "", SLUG);
    assert_eq!(found(&answer), vec![]);
    assert_eq!(answer["skipped"][0]["count"], 1, "{answer}");
    assert_eq!(answer["skipped"][0]["files"], serde_json::json!([]));
    let said = repo.run(&["twins", "a.py"]);
    assert!(
        said.starts_with("not checked: 1 candidate: ")
            && !said.contains("lib.py")
            && !said.contains("no twin"),
        "{said}"
    );
}

#[cfg(unix)]
#[test]
fn a_link_to_a_secret_that_is_asked_about_is_not_read() {
    let repo = Repo::new(&[("lib.py", SLUG)]);
    write(&repo.path().join(".env"), SLUG);
    std::os::unix::fs::symlink(".env", repo.path().join("memo.py")).unwrap();
    let said = repo.run(&["twins", "memo.py"]);
    assert!(
        said.starts_with("not checked: ") && !said.contains("github_slug"),
        "{said}"
    );
    let answer = repo.run(&["twins", "memo.py", "--json"]);
    assert!(!answer.contains("github_slug"), "{answer}");
}

#[test]
fn syntax_errors_are_counted_on_both_sides() {
    let repo = Repo::new(&[("lib.py", SLUG), ("broken.py", "x = (\n")]);
    write(&repo.path().join("a.py"), "y = (\n");
    let said = repo.run(&["twins", "a.py"]);
    assert!(
        said.contains("syntax errors in this file can hide an added function: "),
        "{said}"
    );
    let answer = repo.change("b.py", "", SLUG);
    assert_eq!(answer["errors"], 0, "{answer}");
    assert_eq!(answer["broken"], 1, "{answer}");
    let said = repo.run(&["twins", "b.py"]);
    assert!(
        said.contains("is a copy of") && !said.contains("indexed files"),
        "{said}"
    );
}

#[test]
fn a_candidate_that_syntax_errors_hide_is_not_called_gone() {
    let repo = Repo::new(&[("lib.py", SLUG)]);
    // An unterminated string swallows the function below it.
    write(&repo.path().join("lib.py"), &format!("x = \"\"\"\n{SLUG}"));
    write(&repo.path().join("a.py"), SLUG);
    let said = repo.run(&["twins", "a.py"]);
    assert!(
        said.starts_with("not checked: 1 candidate: syntax errors")
            && said.contains("lib.py")
            && !said.contains("no twin"),
        "{said}"
    );
}

#[test]
fn a_file_in_no_repo_is_not_called_free_of_copies() {
    let manifest = "[workspace]
remote = \"git@example.com:someone/space.git\"

[[repo]]
name = \"old\"
path = \"old\"
kind = \"personal\"
status = \"archived\"
";
    let repo = Repo::new(&[("lib.py", SLUG), ("repos.toml", manifest)]);
    // A folder the manifest leaves out, and a file outside every root.
    write(&repo.path().join("old/a.py"), SLUG);
    let outside = tempfile::tempdir().unwrap();
    let out = outside.path().join("a.py");
    write(&out, &format!("{SLUG}y = (\n"));
    let listed = repo.path().join("repos.toml");
    for file in ["old/a.py", out.to_str().unwrap()] {
        let args = ["--manifest", listed.to_str().unwrap(), "twins", file];
        let said = repo.run(&args);
        assert!(
            said.starts_with("not checked: the file is in no repo of the store\n"),
            "{said}"
        );
        assert!(!said.contains("no twin"), "{said}");
        let answer = repo.run(&[&args[..], &["--json"]].concat());
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert!(answer["unchecked"].is_string(), "{answer}");
    }
    let said = repo.run(&["twins", out.to_str().unwrap()]);
    assert!(
        said.contains("syntax errors in this file can hide an added function: "),
        "{said}"
    );
    // With no function added there is nothing to check.
    let same = out.to_str().unwrap();
    assert!(
        repo.run(&["twins", same, "--old", same])
            .starts_with("no twin")
    );
}
