//! `brickyard mcp --tools`: a server offers, lists and names only the chosen tools.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

struct Answers {
    instructions: String,
    /// What the server calls itself.
    server: Value,
    tools: Vec<String>,
    /// The reply to a call of `map`.
    map: Value,
}

fn ask(args: &[&str]) -> Answers {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy("tests/fixtures/billing.py", dir.path().join("billing.py")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.path().to_str().unwrap(), "--db"])
        .arg(dir.path().join(".by.db"))
        .arg("mcp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut send = |v: Value| writeln!(stdin, "{v}").unwrap();
    let mut recv = |id: i64| loop {
        let mut line = String::new();
        assert!(out.read_line(&mut line).unwrap() > 0, "server closed");
        let v: Value = serde_json::from_str(&line).unwrap();
        if v["id"] == id {
            return v;
        }
    };
    send(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},
        "clientInfo":{"name":"test","version":"0"}}}),
    );
    let init = recv(1);
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let list = recv(2);
    send(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
        "name":"map","arguments":{}}}),
    );
    let map = recv(3);
    child.kill().unwrap();
    child.wait().unwrap();
    let mut tools: Vec<String> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    tools.sort();
    Answers {
        server: init["result"]["serverInfo"].clone(),
        instructions: init["result"]["instructions"].as_str().unwrap().into(),
        tools,
        map,
    }
}

fn grouped() -> Vec<&'static str> {
    let mut names: Vec<&str> = brickyard::toolset::GROUPS
        .iter()
        .flat_map(|(_, t)| t.iter().copied())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn every_tool_is_in_a_group_and_all_is_the_default() {
    assert_eq!(ask(&[]).tools, grouped());
    assert_eq!(ask(&["--tools", "all"]).tools, grouped());
}

#[test]
fn core_offers_and_names_only_its_tools() {
    let core = ask(&["--tools", "core"]);
    assert_eq!(core.tools, ["audit", "callers", "edit", "find", "show"]);
    let said: Vec<&str> = core
        .instructions
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .collect();
    for absent in grouped() {
        if !core.tools.iter().any(|t| t == absent) {
            assert!(!said.contains(&absent), "{absent}: {}", core.instructions);
        }
    }
    assert!(core.map.get("error").is_some(), "{}", core.map);
}

#[test]
fn an_unknown_group_lists_the_valid_ones() {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["mcp", "--tools", "core,nope"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success(), "{err}");
    assert!(
        err.contains("nope") && err.contains("core, read, write"),
        "{err}"
    );
}

#[test]
fn the_server_names_itself_and_speaks_of_your_code() {
    let answers = ask(&[]);
    assert_eq!(answers.server["name"], "brickyard");
    let version = answers.server["version"].as_str().unwrap();
    assert!(version.starts_with(env!("CARGO_PKG_VERSION")), "{version}");
    assert!(
        answers.instructions.contains("in your repositories"),
        "{}",
        answers.instructions
    );
    assert!(
        !answers.instructions.contains("codex"),
        "{}",
        answers.instructions
    );
}
