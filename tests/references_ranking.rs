//! What `brickyard references find` puts first, and how much of it it shows. Local folders, so no git is needed.

use std::path::PathBuf;
use std::process::Command;

struct Store {
    tmp: tempfile::TempDir,
}

impl Store {
    fn new() -> Store {
        Store {
            tmp: tempfile::tempdir().unwrap(),
        }
    }

    fn write(&self, rel: &str, text: &str) {
        let p: PathBuf = self.tmp.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn run(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .arg("references")
            .args(args)
            .current_dir(self.tmp.path())
            .env("BRICKYARD_REFERENCES", self.tmp.path().join("store"))
            .env("XDG_STATE_HOME", self.tmp.path().join("state"))
            .env_remove("BRICKYARD_MANIFEST")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "{args:?}: {text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        text
    }

    /// The paths of the hits, best first.
    fn paths(&self, args: &[&str]) -> Vec<String> {
        let hits: serde_json::Value = serde_json::from_str(&self.run(args)).unwrap();
        hits.as_array()
            .unwrap()
            .iter()
            .map(|h| h["path"].as_str().unwrap().to_string())
            .collect()
    }
}

const RETRY: &str = "def retry_with_backoff(call):\n    return call()\n";

#[test]
fn a_copy_of_another_project_stands_behind_the_repos_own_code_and_is_named() {
    let s = Store::new();
    let copy = "vendor/github.com/acme/retry/retry.py";
    s.write(&format!("app/{copy}"), RETRY);
    s.write("app/zz/retry.py", RETRY);
    s.run(&["add", "app"]);
    assert_eq!(
        s.paths(&["find", "retry backoff", "--json", "--limit", "5"]),
        ["zz/retry.py", copy]
    );
    let text = s.run(&["find", "retry backoff", "--limit", "5"]);
    assert_eq!(
        text.matches("copy of github.com/acme/retry").count(),
        1,
        "{text}"
    );
}

#[test]
fn copies_do_not_fill_the_share_of_the_repos_own_code() {
    let s = Store::new();
    for i in 0..40 {
        s.write(&format!("app/third_party/lib{i}/retry.py"), RETRY);
    }
    // The same name in a longer part: below every copy as scored, above them once they are set back.
    let longer = RETRY.replace(
        "    return",
        "    first = call\n    second = first\n    third = second\n    return",
    );
    s.write("app/own.py", &longer);
    s.run(&["add", "app"]);
    let paths = s.paths(&["find", "retry backoff", "--json", "--limit", "3"]);
    assert_eq!(paths[0], "own.py", "{paths:?}");
}

#[test]
fn a_rare_word_does_not_hide_the_parts_that_answer_the_rest() {
    let s = Store::new();
    s.write("locks/a.py", "def landlock_parse_feed(x):\n    return x\n");
    s.run(&["add", "locks"]);
    for name in ["one", "two", "three", "four"] {
        s.write(
            &format!("{name}/a.py"),
            "def parse_feed(x):\n    return x\n",
        );
        s.run(&["add", name]);
    }
    let text = s.run(&["find", "landlock parse feed"]);
    let hits = text.matches("outside signature|").count();
    assert!(hits > 1, "{text}");
    assert_eq!(
        text.matches("missing: landlock").count(),
        hits - 1,
        "{text}"
    );
}
