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
        [
            "design_dups",
            "design_find",
            "design_guard",
            "design_map",
            "design_same",
            "design_show",
            "design_stats",
            "design_take",
            "design_verdict",
            "dups",
            "find",
            "map",
            "refresh",
            "show"
        ]
    );

    send(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
        "name":"find","arguments":{"query":"retry after a pause"}}}),
    );
    let call = recv(3);
    let text = call["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(text.contains("retry_with_backoff"), "{call}");

    send(
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{
        "name":"design_stats","arguments":{}}}),
    );
    let design = recv(4);
    let dtext = design["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(dtext.contains("design parts:"), "{design}");

    drop(stdin);
    child.wait().unwrap();
}
