//! A3: MCP round trip over stdio.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[test]
fn a3_initialize_list_and_call_find() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy("tests/fixtures/billing.py", dir.path().join("billing.py")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.path().to_str().unwrap(), "--db"])
        .arg(dir.path().join(".by.db"))
        .arg("mcp")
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
    assert!(
        init["result"]["capabilities"]["tools"].is_object(),
        "{init}"
    );
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));

    send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let list = recv(2);
    let mut tools: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    tools.sort();
    assert_eq!(
        tools,
        ["dups", "feature", "find", "map", "refresh", "same", "show"]
    );

    send(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
        "name":"find","arguments":{"query":"retry after a pause"}}}),
    );
    let call = recv(3);
    let text = call["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(text.contains("retry_with_backoff"), "{call}");

    drop(stdin);
    child.wait().unwrap();
}

/// A repo cloned after the server started is indexed on the next call.
#[test]
fn a3_roots_are_resolved_again_on_each_call() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("repos.toml"),
        "[[repo]]\nname = \"late\"\npath = \"personal/late\"\nkind = \"personal\"\nstatus = \"active\"\n\
         [[repo]]\nname = \"early\"\npath = \"personal/early\"\nkind = \"personal\"\nstatus = \"active\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("personal/early")).unwrap();
    std::fs::write(
        dir.path().join("personal/early/a.py"),
        "def early_fn():\n    return 1\n",
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .current_dir(dir.path())
        .env("XDG_STATE_HOME", state.path())
        .arg("mcp")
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
    recv(1);
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let find = |id: i64, q: &str| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
            "name":"find","arguments":{"query":q}}})
    };
    send(find(2, "early fn"));
    let first = recv(2);
    assert!(
        first["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("early_fn")
    );
    std::fs::create_dir_all(dir.path().join("personal/late")).unwrap();
    std::fs::write(
        dir.path().join("personal/late/b.py"),
        "def late_clone_fn():\n    return 2\n",
    )
    .unwrap();
    send(find(3, "late clone fn"));
    let second = recv(3);
    let text = second["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("late:b.py") && text.contains("late_clone_fn"),
        "{second}"
    );
    drop(stdin);
    child.wait().unwrap();
}
