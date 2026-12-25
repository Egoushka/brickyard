//! Languages added by configuration, through the binary: the registry is read once per process.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const GRAMMAR: &[u8] = include_bytes!("fixtures/tree-sitter-lua.wasm");
const SHA: &str = "6d95607fc7d78964cfdf065ccb1ba76be5ed217c5ec0d0a3cace13c59fa1ae43";

struct Bench {
    dir: tempfile::TempDir,
}

impl Bench {
    fn new() -> Bench {
        let b = Bench {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(b.repo()).unwrap();
        std::fs::write(b.dir.path().join("lua.wasm"), GRAMMAR).unwrap();
        b.put(
            "door.moon",
            "local handle = require(\"handle\")\nfunction open_door(name)\n  return turn_handle(name)\nend\n",
        );
        b.put(
            "handle.moon",
            "function turn_handle(name)\n  return name\nend\n",
        );
        b
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn put(&self, name: &str, text: impl AsRef<[u8]>) {
        std::fs::write(self.repo().join(name), text).unwrap();
    }

    /// A language brickyard has never heard of: the entry below is all there is to it.
    fn configure(&self, sha: &str, kind: &str) {
        let toml = format!(
            r#"
[[language]]
name = "moonish"
extensions = ["moon"]
comments = ["--"]
query = '''
(function_declaration name: (identifier) @name) @definition.{kind}
(function_call name: (identifier) @name) @reference.call
((function_call name: (identifier) @_require arguments: (arguments (string) @import))
  (#eq? @_require "require"))
'''
grammar = {{ symbol = "lua", sha256 = "{sha}", path = "lua.wasm" }}
sample = {{ code = "function a() b() end", parts = ["{shown} a"], calls = ["b"] }}
"#,
            shown = if kind == "function" { "fn" } else { kind },
        );
        std::fs::write(self.dir.path().join("languages.toml"), toml).unwrap();
    }

    fn column(&self, sql: &str, file: &str) -> Vec<String> {
        let db = rusqlite::Connection::open(self.dir.path().join("index.db")).unwrap();
        let mut rows = db.prepare(sql).unwrap();
        rows.query_map([file], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// The names the index holds of a file, whatever the file says now.
    fn parts(&self, file: &str) -> Vec<String> {
        self.column(
            "SELECT p.name FROM parts p JOIN files f ON f.id = p.file_id WHERE f.path = ?1",
            file,
        )
    }

    fn revision(&self, file: &str) -> Vec<String> {
        self.column("SELECT revision FROM file_language WHERE path = ?1", file)
    }

    fn command(&self) -> Command {
        let home = self.dir.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_brickyard"));
        command
            .current_dir(self.repo())
            .env("HOME", home)
            .env("XDG_STATE_HOME", home.join("state"))
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("BRICKYARD_LANGUAGES", home.join("languages.toml"))
            .env_remove("BRICKYARD_MANIFEST")
            .arg("--root")
            .arg(self.repo())
            .arg("--db")
            .arg(home.join("index.db"));
        command
    }

    /// What the tools of one MCP session answer.
    fn mcp(&self, calls: &[(&str, Value)]) -> Vec<String> {
        let mut child = self
            .command()
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut ask = |id: usize, method: &str, params: Value| {
            let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            writeln!(stdin, "{request}").unwrap();
            if id == 0 {
                let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
                writeln!(stdin, "{ready}").unwrap();
            }
            loop {
                let mut line = String::new();
                assert!(out.read_line(&mut line).unwrap() > 0, "server closed");
                let answer: Value = serde_json::from_str(&line).unwrap();
                if answer["id"] == id {
                    return answer;
                }
            }
        };
        let client = json!({"name": "test", "version": "0"});
        ask(
            0,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": client}),
        );
        let answers = calls
            .iter()
            .enumerate()
            .map(|(i, (tool, arguments))| {
                let params = json!({"name": tool, "arguments": arguments});
                let answer = ask(i + 1, "tools/call", params);
                assert!(answer["error"].is_null(), "{tool}: {answer}");
                answer["result"].to_string()
            })
            .collect();
        child.kill().unwrap();
        child.wait().unwrap();
        answers
    }

    fn run(&self, args: &[&str]) -> (String, bool) {
        let out = self.command().args(args).output().unwrap();
        let text = [out.stdout, out.stderr].concat();
        (
            String::from_utf8_lossy(&text).into_owned(),
            out.status.success(),
        )
    }
}

#[test]
fn a_language_added_by_configuration_alone_has_parts_calls_and_imports() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let (checked, ok) = b.run(&["languages", "check"]);
    assert!(ok && checked.contains("moonish  .moon  ready"), "{checked}");
    let (found, _) = b.run(&["find", "open door", "--lang", "moonish"]);
    assert!(
        found.contains("door.moon:2") && found.contains("open_door"),
        "{found}"
    );
    let (shown, _) = b.run(&["show", "door.moon"]);
    assert!(shown.contains("function open_door(name)"), "{shown}");
    let (map, _) = b.run(&["map", "."]);
    let (callers, _) = b.run(&["callers", "turn_handle"]);
    assert!(callers.contains("open_door"), "{callers}\n{map}");
    let (doctor, ok) = b.run(&["doctor"]);
    assert!(ok && doctor.contains("moonish"), "{doctor}");
}

#[test]
fn a_changed_entry_reparses_unchanged_files() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let (first, _) = b.run(&["index"]);
    assert!(first.contains('2'), "{first}");
    b.configure(SHA, "routine");
    let (found, _) = b.run(&["find", "open door", "--kind", "routine"]);
    assert!(found.contains("open_door"), "{found}");
    std::fs::write(b.dir.path().join("languages.toml"), "").unwrap();
    let (found, _) = b.run(&["find", "open door", "--kind", "routine"]);
    assert!(!found.contains("door.moon"), "{found}");
    let (text, _) = b.run(&["text", "open_door"]);
    assert!(text.contains("door.moon"), "{text}");
}

#[test]
fn a_grammar_that_is_not_the_pinned_one_never_runs() {
    let b = Bench::new();
    b.configure(&"0".repeat(64), "function");
    let (checked, ok) = b.run(&["languages", "check"]);
    assert!(!ok && checked.contains("pins"), "{checked}");
    let (doctor, ok) = b.run(&["doctor"]);
    assert!(!ok && doctor.contains("added languages: fail"), "{doctor}");
    let (text, _) = b.run(&["text", "turn_handle"]);
    assert!(text.contains("door.moon"), "{text}");
}

/// Damage and repair leave the entry and the files as they were: only the grammar's own bytes change.
#[test]
fn a_failed_grammar_keeps_the_old_parts_and_is_tried_again() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let grammar = b.dir.path().join("lua.wasm");
    b.run(&["index"]);
    std::fs::write(&grammar, b"damaged").unwrap();
    b.put("door.moon", "function close_window() end\n");
    b.put("lamp.moon", "function light_lamp() end\n");
    let (index, _) = b.run(&["index"]);
    assert!(index.contains("pins"), "{index}");
    assert_eq!(b.parts("door.moon"), ["open_door"]);
    assert!(b.parts("lamp.moon").is_empty());
    std::fs::write(&grammar, GRAMMAR).unwrap();
    b.run(&["index"]);
    assert_eq!(b.parts("door.moon"), ["close_window"]);
    assert_eq!(b.parts("lamp.moon"), ["light_lamp"]);
}

#[test]
fn a_wrong_symbol_is_repaired_by_correcting_it() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let file = b.dir.path().join("languages.toml");
    let right = std::fs::read_to_string(&file).unwrap();
    let wrong = right.replace(r#"symbol = "lua""#, r#"symbol = "moon""#);
    assert_ne!(right, wrong);
    b.run(&["index"]);
    std::fs::write(&file, &wrong).unwrap();
    b.run(&["index"]);
    assert_eq!(b.parts("door.moon"), ["open_door"]);
    b.put("lamp.moon", "function light_lamp() end\n");
    b.run(&["index"]);
    assert!(b.parts("lamp.moon").is_empty());
    std::fs::write(&file, &right).unwrap();
    b.run(&["index"]);
    assert_eq!(b.parts("lamp.moon"), ["light_lamp"]);
}

/// The comment marks shape a part's doc, so another set of them is another description of the language.
#[test]
fn other_comment_marks_reparse_unchanged_files() {
    let b = Bench::new();
    b.configure(SHA, "function");
    b.run(&["index"]);
    let before = b.revision("door.moon");
    let file = b.dir.path().join("languages.toml");
    let toml = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, toml.replace(r#"["--"]"#, r#"["--", "//"]"#)).unwrap();
    b.run(&["index"]);
    assert_ne!(b.revision("door.moon"), before);
}

#[test]
fn a_bad_entry_leaves_the_other_languages_and_their_parts() {
    let b = Bench::new();
    b.configure(SHA, "function");
    b.run(&["index"]);
    let file = b.dir.path().join("languages.toml");
    let toml = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        toml + "\n[[language]]\nname = \"sunnish\"\ntypo = 1\n",
    )
    .unwrap();
    b.run(&["index"]);
    assert_eq!(b.parts("door.moon"), ["open_door"]);
    let (checked, ok) = b.run(&["languages", "check"]);
    assert!(!ok && checked.contains("sunnish"), "{checked}");
    assert!(checked.contains("moonish  .moon  ready"), "{checked}");
    let (doctor, ok) = b.run(&["doctor"]);
    assert!(!ok && doctor.contains("sunnish"), "{doctor}");
}

/// A cloned repo can hold a `repos.toml` and a grammar entry beside it; working inside it must not run them.
#[test]
fn a_manifest_found_on_the_way_up_brings_no_languages() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let clone = b.dir.path().join("clone");
    std::fs::create_dir_all(clone.join("code")).unwrap();
    std::fs::copy(
        b.dir.path().join("languages.toml"),
        clone.join("brickyard-languages.toml"),
    )
    .unwrap();
    std::fs::write(clone.join("lua.wasm"), GRAMMAR).unwrap();
    std::fs::write(clone.join("code/a.moon"), "function a() end\n").unwrap();
    let manifest = clone.join("repos.toml");
    std::fs::write(
        &manifest,
        "[[repo]]\nname = \"code\"\npath = \"code\"\nkind = \"personal\"\nstatus = \"active\"\n",
    )
    .unwrap();
    let list = |named: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .current_dir(&clone)
            .env("HOME", b.dir.path())
            .env("XDG_STATE_HOME", b.dir.path().join("state"))
            .env("XDG_CONFIG_HOME", b.dir.path().join("config"))
            .env_remove("BRICKYARD_LANGUAGES")
            .env_remove("BRICKYARD_MANIFEST")
            .args(named)
            .args(["languages", "list"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned()
    };
    let found = list(&[]);
    assert!(
        found.contains("configuration: none") && !found.contains("moonish"),
        "{found}"
    );
    let named = list(&["--manifest", manifest.to_str().unwrap()]);
    assert!(named.contains("moonish  .moon  ready"), "{named}");
}

#[test]
fn a_query_that_does_not_fit_the_grammar_is_named() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let file = b.dir.path().join("languages.toml");
    let toml = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, toml.replace("function_declaration", "no_such_node")).unwrap();
    let (checked, ok) = b.run(&["languages", "check"]);
    assert!(!ok && checked.contains("no_such_node"), "{checked}");
}

#[test]
fn an_unknown_language_is_searchable_as_text() {
    let b = Bench::new();
    std::fs::write(b.dir.path().join("languages.toml"), "").unwrap();
    b.put("job.cobolish", "PERFORM settle-ledger.\n");
    b.put("Justfile", "deploy:\n  settle-ledger now\n");
    b.put("blob.bin", b"\0\x01settle-ledger");
    b.put("prod.key", "settle-ledger secret");
    let (text, _) = b.run(&["text", "settle-ledger"]);
    assert!(
        text.contains("job.cobolish") && text.contains("Justfile"),
        "{text}"
    );
    assert!(
        !text.contains("blob.bin") && !text.contains("ledger secret"),
        "{text}"
    );
    let (shown, _) = b.run(&["show", "job.cobolish"]);
    assert!(shown.contains("PERFORM settle-ledger"), "{shown}");
    std::fs::remove_file(b.repo().join("job.cobolish")).unwrap();
    let (text, _) = b.run(&["text", "settle-ledger"]);
    assert!(!text.contains("job.cobolish"), "{text}");
}

#[test]
fn an_added_language_is_edited_but_not_renamed() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let change = |json: &str| {
        let file = b.dir.path().join("change.json");
        std::fs::write(&file, json).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .env("HOME", b.dir.path())
            .env("XDG_STATE_HOME", b.dir.path().join("state"))
            .env("BRICKYARD_LANGUAGES", b.dir.path().join("languages.toml"))
            .env_remove("BRICKYARD_MANIFEST")
            .arg("--root")
            .arg(b.repo())
            .arg("change")
            .stdin(std::fs::File::open(&file).unwrap())
            .output()
            .unwrap();
        String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned()
    };
    let read = |p: &str| std::fs::read_to_string(Path::new(&b.repo()).join(p)).unwrap();
    let broken =
        change(r#"{"op":"edit","path":"handle.moon","old":"return name","new":"return ((name"}"#);
    assert!(broken.contains("syntax"), "{broken}");
    assert!(read("handle.moon").contains("return name\n"));
    change(r#"{"op":"edit","path":"handle.moon","old":"return name","new":"return name .. 1"}"#);
    assert!(read("handle.moon").contains("name .. 1"));
    let renamed = change(r#"{"op":"rename","at":"turn_handle","new":"push_handle"}"#);
    assert!(renamed.contains("added language"), "{renamed}");
    assert!(read("handle.moon").contains("turn_handle"));
}

/// Entries that claim the extensions of secret files open none of them.
#[test]
fn an_added_language_does_not_open_secret_files() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let file = b.dir.path().join("languages.toml");
    let toml = std::fs::read_to_string(&file).unwrap();
    let claims = r#"extensions = ["moon", "env", "key", "pem", "tfvars", "sh"]
files = ["kubeconfig", "id_rsa", ".env"]"#;
    let python = "\n[[language]]\nname = \"python\"\nextensions = [\"p12\", \"jks\"]\n";
    std::fs::write(
        &file,
        toml.replace(r#"extensions = ["moon"]"#, claims) + python,
    )
    .unwrap();
    let names = [
        "prod.env",
        "server.key",
        "server.pem",
        "prod.tfvars",
        "secrets.sh",
        "kubeconfig",
        "id_rsa",
        "store.p12",
        "app.jks",
        ".env",
        "UPPER.KEY",
        "Mixed.Env",
        "server.key.bak",
    ];
    for name in names {
        b.put(
            name,
            "function hidden_part() end -- hunter2\ndef hidden_part(): return 'hunter2'\n",
        );
    }
    b.put("open.sh", "function shown_part() end\n");
    // Reached by an open name.
    #[cfg(unix)]
    std::os::unix::fs::symlink(b.repo().join(".env"), b.repo().join("link.moon")).unwrap();
    let (checked, ok) = b.run(&["languages", "check"]);
    assert!(ok, "{checked}");
    let (found, _) = b.run(&["find", "shown part hidden part"]);
    assert!(
        found.contains("open.sh") && !found.contains("hidden_part"),
        "{found}"
    );
    for ask in [
        &["text", "hidden_part"][..],
        &["callers", "hidden_part"],
        &["show", "hidden_part"],
        &["show", "link.moon"],
        &["map"],
        &["map", "secrets.sh"],
        &["audit"],
    ] {
        let (answer, _) = b.run(ask);
        assert!(!answer.contains("hunter2"), "{ask:?}: {answer}");
    }
    for ask in [&["map"][..], &["audit"]] {
        let (answer, _) = b.run(ask);
        assert!(!answer.contains("hidden_part"), "{ask:?}: {answer}");
    }
    let answers = b.mcp(&[
        ("find", json!({"query": "hidden part"})),
        ("text", json!({"literals": ["hidden_part"]})),
        ("callers", json!({"name": "hidden_part"})),
        ("show", json!({"at": "hidden_part"})),
        ("show", json!({"at": ".env"})),
        ("show", json!({"at": "link.moon"})),
        ("map", json!({})),
        ("audit", json!({})),
    ]);
    for answer in answers {
        assert!(!answer.contains("hunter2"), "{answer}");
    }
    for name in names {
        let (answer, _) = b.run(&["show", name]);
        assert!(!answer.contains("hunter2"), "{name}: {answer}");
    }
}

/// A stylesheet named as secret is not read, and what an older brickyard stored of it goes.
#[test]
fn a_secret_design_file_leaves_the_index() {
    let b = Bench::new();
    let css = ":root { --hunter2: #123456; }\n.hunter2-card { color: var(--hunter2); }\n";
    b.put("open.css", css);
    let map = ["design", "map"];
    let find = ["design", "find", "hunter2"];
    assert!(b.run(&find).0.contains("hunter2"));
    // The rows an older version left behind.
    std::fs::rename(b.repo().join("open.css"), b.repo().join("secrets.css")).unwrap();
    let store = rusqlite::Connection::open(b.dir.path().join("index.db")).unwrap();
    for table in ["design_files", "design_parts", "design_token_uses"] {
        store
            .execute(&format!("UPDATE {table} SET path = 'secrets.css'"), [])
            .unwrap();
    }
    drop(store);
    for ask in [&map[..], &find] {
        let (answer, _) = b.run(ask);
        assert!(
            !answer.contains("--hunter2") && !answer.contains("hunter2-card"),
            "{answer}"
        );
    }
    let store = rusqlite::Connection::open(b.dir.path().join("index.db")).unwrap();
    let left: i64 = store
        .query_row(
            "SELECT count(*) FROM design_parts WHERE path = 'secrets.css'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

/// The sandbox offers a grammar nothing but memory: one that asks for a system call does not load.
#[test]
fn a_grammar_that_reaches_for_the_system_does_not_load() {
    let b = Bench::new();
    let mut wasm = GRAMMAR.to_vec();
    // The import section names what the module wants; rename one import to a WASI call of the same length.
    let at = wasm.windows(6).position(|w| w == b"memory").unwrap();
    wasm[at..at + 6].copy_from_slice(b"fdopen");
    std::fs::write(b.dir.path().join("lua.wasm"), &wasm).unwrap();
    use sha2::Digest;
    let sha: String = sha2::Sha256::digest(&wasm)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    b.configure(&sha, "function");
    let (checked, ok) = b.run(&["languages", "check"]);
    assert!(!ok && !checked.contains("ready"), "{checked}");
    assert!(checked.contains("fdopen"), "{checked}");
}

/// Its grammar runs in the sandbox, which `twins` does not compare in.
#[test]
fn twins_says_an_added_language_was_not_checked() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let (said, ok) = b.run(&["twins", "handle.moon"]);
    assert!(ok && said.starts_with("not checked: moonish "), "{said}");
}

#[test]
fn twins_says_a_candidate_in_an_added_language_was_not_checked() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let (indexed, ok) = b.run(&["index"]);
    assert!(ok, "{indexed}");
    b.put("a.py", "def turn_handle(name):\n    return name\n");
    let (said, ok) = b.run(&["twins", "a.py"]);
    assert!(
        ok && said.starts_with("not checked: 1 candidate: moonish ")
            && said.contains("handle.moon")
            && !said.contains("no twin"),
        "{said}"
    );
    let (answer, _) = b.run(&["twins", "a.py", "--json"]);
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["skipped"][0]["count"], 1, "{answer}");
}
