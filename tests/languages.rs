//! Languages added by configuration, through the binary: the registry is read once per process.

use std::path::{Path, PathBuf};
use std::process::Command;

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
            "shelf.moon",
            "local rows = require(\"rows\")\nfunction add_book(name)\n  return insert_row(name)\nend\n",
        );
        b.put(
            "rows.moon",
            "function insert_row(name)\n  return name\nend\n",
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

    fn run(&self, args: &[&str]) -> (String, bool) {
        let home = self.dir.path();
        let out = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .current_dir(self.repo())
            .env("HOME", home)
            .env("XDG_STATE_HOME", home.join("state"))
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("BRICKYARD_LANGUAGES", home.join("languages.toml"))
            .env_remove("BRICKYARD_MANIFEST")
            .arg("--root")
            .arg(self.repo())
            .args(args)
            .output()
            .unwrap();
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
    let (found, _) = b.run(&["find", "add book", "--lang", "moonish"]);
    assert!(
        found.contains("shelf.moon:2") && found.contains("add_book"),
        "{found}"
    );
    let (shown, _) = b.run(&["show", "shelf.moon"]);
    assert!(shown.contains("function add_book(name)"), "{shown}");
    let (map, _) = b.run(&["map", "."]);
    let (callers, _) = b.run(&["callers", "insert_row"]);
    assert!(callers.contains("add_book"), "{callers}\n{map}");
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
    let (found, _) = b.run(&["find", "add book", "--kind", "routine"]);
    assert!(found.contains("add_book"), "{found}");
    std::fs::write(b.dir.path().join("languages.toml"), "").unwrap();
    let (found, _) = b.run(&["find", "add book", "--kind", "routine"]);
    assert!(!found.contains("shelf.moon"), "{found}");
    let (text, _) = b.run(&["text", "add_book"]);
    assert!(text.contains("shelf.moon"), "{text}");
}

#[test]
fn a_grammar_that_is_not_the_pinned_one_never_runs() {
    let b = Bench::new();
    b.configure(&"0".repeat(64), "function");
    let (checked, ok) = b.run(&["languages", "check"]);
    assert!(!ok && checked.contains("pins"), "{checked}");
    let (doctor, ok) = b.run(&["doctor"]);
    assert!(!ok && doctor.contains("added languages: fail"), "{doctor}");
    let (text, _) = b.run(&["text", "insert_row"]);
    assert!(text.contains("shelf.moon"), "{text}");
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
        change(r#"{"op":"edit","path":"rows.moon","old":"return name","new":"return ((name"}"#);
    assert!(broken.contains("syntax"), "{broken}");
    assert!(read("rows.moon").contains("return name\n"));
    change(r#"{"op":"edit","path":"rows.moon","old":"return name","new":"return name .. 1"}"#);
    assert!(read("rows.moon").contains("name .. 1"));
    let renamed = change(r#"{"op":"rename","at":"insert_row","new":"put_row"}"#);
    assert!(renamed.contains("added language"), "{renamed}");
    assert!(read("rows.moon").contains("insert_row"));
}

/// Entries that claim the extensions of secret files open none of them.
#[test]
fn an_added_language_does_not_open_secret_files() {
    let b = Bench::new();
    b.configure(SHA, "function");
    let file = b.dir.path().join("languages.toml");
    let toml = std::fs::read_to_string(&file).unwrap();
    let claims = r#"extensions = ["moon", "env", "key", "pem", "tfvars", "sh"]
files = ["kubeconfig", "id_rsa"]"#;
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
    ];
    for name in names {
        b.put(
            name,
            "function hidden_part() end -- hunter2\ndef hidden_part(): return 'hunter2'\n",
        );
    }
    b.put("open.sh", "function shown_part() end\n");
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
    ] {
        let (answer, _) = b.run(ask);
        assert!(!answer.contains("hunter2"), "{ask:?}: {answer}");
    }
    for name in names {
        let (answer, _) = b.run(&["show", name]);
        assert!(!answer.contains("hunter2"), "{name}: {answer}");
    }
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
