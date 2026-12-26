//! Every tool that writes files acts in the caller's own checkout, or refuses. It never falls back to the main one.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// Every source file of a checkout, by its path, so that "unchanged" means byte for byte.
fn files(top: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![top.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name == ".git" || name == ".claude" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(top)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// A workspace with one repository that has a linked worktree, and a server that stands in its main checkout.
struct Fixture {
    main: PathBuf,
    tree: PathBuf,
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    id: i64,
    _dir: tempfile::TempDir,
}

impl Fixture {
    /// Two roots in the workspace: the repository `app` and a folder of files beside it.
    fn new() -> Self {
        Self::start(
            &[("app", "personal/app"), ("kit", "personal/kit")],
            "personal/app",
            &[
                (
                    "personal/app/src/a.py",
                    "def alpha_total(items):\n    return sum(items)\n\n\ndef beta_label(name):\n    return \"label \" + name\n\n\ndef gamma_unused():\n    return 7\n",
                ),
                (
                    "personal/app/src/b.py",
                    "from a import alpha_total\n\n\ndef report(items):\n    return alpha_total(items)\n",
                ),
                (
                    "personal/app/styles/tokens.css",
                    ":root {\n  --ink: #000000;\n}\n",
                ),
                (
                    "personal/kit/tokens.css",
                    ":root {\n  --brand-live: #7bd9d0;\n}\n",
                ),
            ],
        )
    }

    /// One repository whose two folders are each a root of the workspace.
    fn two_folders() -> Self {
        Self::start(
            &[
                ("front", "personal/mono/front"),
                ("back", "personal/mono/back"),
            ],
            "personal/mono",
            &[
                (
                    "personal/mono/front/notes.py",
                    "def front_note():\n    return 1\n",
                ),
                (
                    "personal/mono/back/notes.py",
                    "def back_note(value):\n    total = value * 2\n    return total\n",
                ),
            ],
        )
    }

    fn start(roots: &[(&str, &str)], repository: &str, sources: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let manifest: String = roots
            .iter()
            .map(|(name, path)| {
                format!("[[repo]]\nname = \"{name}\"\npath = \"{path}\"\nkind = \"personal\"\nstatus = \"active\"\n")
            })
            .collect();
        write(&top.join("repos.toml"), &manifest);
        for (path, text) in sources {
            write(&top.join(path), text);
        }
        let main = top.join(repository);
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["add", "-A"]);
        git(&main, &["commit", "-q", "-m", "start"]);
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                ".claude/worktrees/side",
            ],
        );
        let tree = main.join(".claude/worktrees/side");
        let mut child = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .current_dir(&main)
            .env("HOME", top.join("home"))
            .env("XDG_STATE_HOME", top.join("state"))
            .env("XDG_CONFIG_HOME", top.join("config"))
            .arg("--manifest")
            .arg(top.join("repos.toml"))
            .arg("--db")
            .arg(top.join("by.db"))
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut fixture = Fixture {
            main,
            tree,
            child,
            stdin,
            out,
            id: 0,
            _dir: dir,
        };
        fixture.request(
            "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}),
        );
        fixture.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        fixture
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        loop {
            let mut line = String::new();
            assert!(self.out.read_line(&mut line).unwrap() > 0, "server closed");
            let answer: Value = serde_json::from_str(&line).unwrap();
            if answer["id"] == id {
                return answer;
            }
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> String {
        let answer = self.request("tools/call", json!({"name":tool,"arguments":arguments}));
        answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{answer}"))
            .to_string()
    }

    /// Without a checkout the tool refuses and touches nothing; with the worktree's it writes there and only there.
    fn writes_only_where_told(&mut self, tool: &str, arguments: Value) -> (String, String) {
        let (main, tree) = (files(&self.main), files(&self.tree));
        let refused = self.call(tool, arguments.clone());
        assert!(
            refused.contains("pass `dir`"),
            "{tool} without dir: {refused}"
        );
        assert_eq!(
            files(&self.main),
            main,
            "{tool} without dir changed the main checkout"
        );
        assert_eq!(
            files(&self.tree),
            tree,
            "{tool} without dir changed the worktree"
        );

        let mut told = arguments;
        told["dir"] = json!(self.tree.to_str().unwrap());
        let answer = self.call(tool, told);
        assert_eq!(
            files(&self.main),
            main,
            "{tool} changed the main checkout: {answer}"
        );
        assert_ne!(
            files(&self.tree),
            tree,
            "{tool} wrote nothing in the worktree: {answer}"
        );
        (refused, answer)
    }

    fn in_tree(&self, path: &str) -> String {
        std::fs::read_to_string(self.tree.join(path)).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn edit_writes_the_callers_checkout_or_refuses() {
    let mut f = Fixture::new();
    let (_, answer) = f.writes_only_where_told(
        "edit",
        json!({"repo":"app","path":"src/a.py","old":"return sum(items)","new":"return sum(items) + 1"}),
    );
    // The same files in the main checkout are not copies of the ones just written.
    assert!(!answer.contains("app:src/"), "{answer}");
    // Nor to anything else that compares parts, once the worktree is indexed beside the main checkout.
    let dups = f.call("dups", json!({"all":true}));
    assert!(!dups.contains("app@side"), "{dups}");
    assert!(f.in_tree("src/a.py").contains("sum(items) + 1"));
}

#[test]
fn an_absolute_path_names_the_checkout() {
    let mut f = Fixture::new();
    let main = files(&f.main);
    let file = f.tree.join("src/a.py");
    let answer = f.call(
        "edit",
        json!({"path":file.to_str().unwrap(),"old":"return 7","new":"return 8"}),
    );
    assert_eq!(files(&f.main), main, "{answer}");
    assert!(f.in_tree("src/a.py").contains("return 8"), "{answer}");
}

#[test]
fn the_main_checkout_is_written_when_it_is_named() {
    let mut f = Fixture::new();
    let tree = files(&f.tree);
    let answer = f.call(
        "edit",
        json!({"repo":"app","dir":f.main.to_str().unwrap(),"path":"src/a.py","old":"return 7","new":"return 8"}),
    );
    assert!(
        std::fs::read_to_string(f.main.join("src/a.py"))
            .unwrap()
            .contains("return 8"),
        "{answer}"
    );
    assert_eq!(files(&f.tree), tree, "{answer}");
}

#[test]
fn add_writes_the_callers_checkout_or_refuses() {
    let mut f = Fixture::new();
    f.writes_only_where_told(
        "add",
        json!({"repo":"app","path":"src/fresh.py","source":"def delta_fresh(q):\n    return q * 31\n"}),
    );
    assert!(f.in_tree("src/fresh.py").contains("delta_fresh"));
}

#[test]
fn replace_writes_the_callers_checkout_or_refuses() {
    let mut f = Fixture::new();
    let (_, answer) = f.writes_only_where_told(
        "replace",
        json!({"at":"app:src/a.py:5","source":"def beta_label(name):\n    return \"tag \" + name\n"}),
    );
    assert!(!answer.contains("app:src/"), "{answer}");
    assert!(f.in_tree("src/a.py").contains("tag "));
}

#[test]
fn rename_writes_the_callers_checkout_or_refuses() {
    let mut f = Fixture::new();
    f.writes_only_where_told("rename", json!({"at":"app:src/a.py:1","new":"alpha_sum"}));
    assert!(f.in_tree("src/a.py").contains("alpha_sum"));
}

#[test]
fn delete_writes_the_callers_checkout_or_refuses() {
    let mut f = Fixture::new();
    f.writes_only_where_told("delete", json!({"at":"app:gamma_unused"}));
    assert!(!f.in_tree("src/a.py").contains("gamma_unused"));
}

#[test]
fn move_writes_the_callers_checkout_or_refuses() {
    let mut f = Fixture::new();
    f.writes_only_where_told("move", json!({"at":"app:gamma_unused","path":"src/b.py"}));
    assert!(f.in_tree("src/b.py").contains("gamma_unused"));
}

#[test]
fn campaign_apply_writes_the_callers_checkout_or_refuses() {
    let mut f = Fixture::new();
    let planned = f.call(
        "campaign_plan",
        json!({"name":"c1","target":"app","rename":"beta_label=beta_tag"}),
    );
    assert!(planned.contains("beta_label"), "{planned}");
    f.writes_only_where_told("campaign_apply", json!({"name":"c1","allow_unproven":true}));
    assert!(f.in_tree("src/a.py").contains("beta_tag"));
}

#[test]
fn design_take_writes_the_callers_checkout_or_refuses() {
    let mut f = Fixture::new();
    f.writes_only_where_told("design_take", json!({"part":"--brand-live","into":"app"}));
    assert!(f.in_tree("styles/tokens.css").contains("--brand-live"));
}

#[test]
fn a_folder_of_the_repository_is_picked_by_where_the_caller_is() {
    let mut f = Fixture::two_folders();
    let main = files(&f.main);
    let back = f.tree.join("back");
    let answer = f.call(
        "edit",
        json!({"dir":back.to_str().unwrap(),"path":"notes.py","old":"def ","new":"# kept\ndef "}),
    );
    assert_eq!(files(&f.main), main, "{answer}");
    assert!(f.in_tree("back/notes.py").starts_with("# kept"), "{answer}");
    assert!(!f.in_tree("front/notes.py").contains("# kept"), "{answer}");

    let file = f.tree.join("back/notes.py");
    let answer = f.call(
        "edit",
        json!({"path":file.to_str().unwrap(),"old":"value * 2","new":"value * 3"}),
    );
    assert_eq!(files(&f.main), main, "{answer}");
    assert!(f.in_tree("back/notes.py").contains("value * 3"), "{answer}");
}

#[test]
fn a_checkout_of_two_folders_alone_does_not_pick_one() {
    let mut f = Fixture::two_folders();
    let (main, tree) = (files(&f.main), files(&f.tree));
    let new_file = |dir: &Path| json!({"dir":dir.to_str().unwrap(),"path":"fresh.py","source":"def fresh(items):\n    return [i for i in items if i]\n"});
    let mut asked = new_file(&f.tree);
    let answer = f.call("add", asked.clone());
    assert!(answer.contains("pass `repo`"), "{answer}");
    assert_eq!(files(&f.main), main, "{answer}");
    assert_eq!(files(&f.tree), tree, "{answer}");

    asked["repo"] = json!("back");
    let answer = f.call("add", asked);
    assert_eq!(files(&f.main), main, "{answer}");
    assert!(f.in_tree("back/fresh.py").contains("fresh"), "{answer}");
}

#[test]
fn a_worktree_git_records_by_a_relative_path_still_counts() {
    let mut f = Fixture::new();
    std::fs::write(
        f.main.join(".git/worktrees/side/gitdir"),
        "../../../.claude/worktrees/side/.git\n",
    )
    .unwrap();
    let main = files(&f.main);
    let answer = f.call(
        "edit",
        json!({"repo":"app","path":"src/a.py","old":"return 7","new":"return 8"}),
    );
    assert!(answer.contains("pass `dir`"), "{answer}");
    assert_eq!(files(&f.main), main, "{answer}");
}
