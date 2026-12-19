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
    let tool_objs = list["result"]["tools"].as_array().unwrap();
    let mut tools: Vec<&str> = tool_objs
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    tools.sort();
    assert_eq!(
        tools,
        [
            "add",
            "audit",
            "campaign_apply",
            "campaign_pause",
            "campaign_plan",
            "campaign_resume",
            "campaign_status",
            "claim",
            "claims",
            "context",
            "delete",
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
            "edit",
            "find",
            "ledger",
            "map",
            "move",
            "notify",
            "proof",
            "refresh",
            "release",
            "rename",
            "replace",
            "rules",
            "show",
            "waive"
        ]
    );

    let read_only = [
        "audit",
        "campaign_status",
        "claims",
        "context",
        "design_dups",
        "design_find",
        "design_map",
        "design_same",
        "design_show",
        "design_stats",
        "design_verdict",
        "dups",
        "find",
        "ledger",
        "map",
        "rules",
        "show",
    ];
    let destructive = [
        "campaign_apply",
        "campaign_plan",
        "delete",
        "edit",
        "move",
        "notify",
        "proof",
        "rename",
        "replace",
    ];
    let open_world = ["campaign_apply", "notify", "proof"];
    let non_idempotent = [
        "add",
        "campaign_plan",
        "claim",
        "delete",
        "edit",
        "move",
        "notify",
        "proof",
        "release",
        "rename",
        "replace",
        "waive",
    ];
    for t in tool_objs {
        let name = t["name"].as_str().unwrap();
        let schema = &t["inputSchema"];
        assert_eq!(schema["type"], "object", "{name}: {schema}");
        assert_eq!(
            schema["additionalProperties"], false,
            "{name}: input schema must reject unknown fields: {schema}"
        );
        let ann = &t["annotations"];
        assert!(ann.is_object(), "{name}: missing annotations");
        assert_eq!(
            ann["readOnlyHint"],
            read_only.contains(&name),
            "{name}: readOnlyHint wrong: {ann}"
        );
        assert_eq!(
            ann["destructiveHint"],
            destructive.contains(&name),
            "{name}: destructiveHint wrong: {ann}"
        );
        assert_eq!(
            ann["openWorldHint"],
            open_world.contains(&name),
            "{name}: openWorldHint wrong: {ann}"
        );
        assert_eq!(
            ann["idempotentHint"],
            !non_idempotent.contains(&name),
            "{name}: idempotentHint wrong: {ann}"
        );
        if name == "proof" || name == "notify" {
            assert_eq!(ann["destructiveHint"], true, "{name}: {ann}");
            assert_eq!(ann["readOnlyHint"], false, "{name}: {ann}");
        }
        if name == "claims" {
            assert_eq!(ann["readOnlyHint"], true, "{name}: {ann}");
        }
    }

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

    send(
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{
        "name":"edit","arguments":{"path":"billing.py","old":"delay = 0.1","new":"delay = 0.2","dry_run":true}}}),
    );
    let edit = recv(5);
    let etext = edit["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(etext.starts_with("would apply edit billing.py"), "{edit}");
    assert!(
        etext.contains("~ billing.py:4-13 fn retry_with_backoff"),
        "{edit}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("billing.py"))
            .unwrap()
            .matches("delay = 0.1")
            .count(),
        1
    );

    send(
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{
        "name":"rules","arguments":{}}}),
    );
    let rules = recv(6);
    let rtext = rules["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(rtext.contains("validity.syntax [invariant]"), "{rules}");

    send(
        json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{
        "name":"audit","arguments":{}}}),
    );
    let audit = recv(7);
    let atext = audit["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(atext.starts_with("audit:"), "{audit}");

    send(
        json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{
        "name":"rename","arguments":{"at":"invoice_total","new":"total_with_tax","dry_run":true}}}),
    );
    let rename = recv(8);
    let rntext = rename["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(
        rntext.starts_with("would apply rename billing.py"),
        "{rename}"
    );
    assert!(!rntext.contains("syntax errors"), "{rename}");

    send(
        json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{
        "name":"delete","arguments":{"at":"invoice_total","dry_run":true}}}),
    );
    let del = recv(9);
    let dtext = del["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(dtext.starts_with("would apply delete billing.py"), "{del}");

    send(
        json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{
        "name":"move","arguments":{"at":"invoice_total","path":"pricing.py","dry_run":true}}}),
    );
    let mv = recv(10);
    let mtext = mv["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(mtext.starts_with("would apply move billing.py"), "{mv}");

    send(
        json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{
        "name":"find","arguments":{"query":"retry","bogus":1}}}),
    );
    let bad = recv(11);
    assert!(
        bad.get("error").is_some() || bad["result"]["isError"] == true,
        "unknown argument was accepted: {bad}"
    );

    drop(stdin);
    child.wait().unwrap();
}

#[test]
fn lazy_worktree_is_activated_by_mcp_repo_and_change_mentions() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    std::fs::create_dir_all(alpha.join(".claude/worktrees/w1")).unwrap();
    std::fs::write(
        alpha.join("main.py"),
        "def alpha_part(x):\n    return x + 1\n",
    )
    .unwrap();
    std::fs::write(
        alpha.join(".claude/worktrees/w1/work.py"),
        "def worktree_part(x):\n    return x * 7\n",
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", alpha.to_str().unwrap(), "--db"])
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

    send(
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
        "name":"find","arguments":{"query":"worktree part","repo":"alpha@w1"}}}),
    );
    let found = recv(2);
    let ftext = found["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(ftext.contains("worktree_part"), "{found}");

    send(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
        "name":"edit","arguments":{
            "repo":"alpha@w1","path":"work.py",
            "old":"return x * 7","new":"return x * 8"}}}),
    );
    let edited = recv(3);
    let etext = edited["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(etext.contains("worktree_part"), "{edited}");
    let after = std::fs::read_to_string(alpha.join(".claude/worktrees/w1/work.py")).unwrap();
    assert!(
        after.contains("return x * 8"),
        "response: {etext}\nfile: {after}"
    );
    drop(stdin);
    child.wait().unwrap();
}
