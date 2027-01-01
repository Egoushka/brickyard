//! Consolidation verbs: facts in `find`, `same`, scoped `dups` and `feature`.

use std::path::Path;
use std::process::Command;

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn run(dir: &Path, state: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .current_dir(dir)
        .env("XDG_STATE_HOME", state)
        .env_remove("BRICKYARD_LANGUAGES")
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

fn repo_row(name: &str, kind: &str, status: &str) -> String {
    format!(
        "[[repo]]\nname = \"{name}\"\npath = \"personal/{name}\"\nkind = \"{kind}\"\nstatus = \"{status}\"\n"
    )
}

#[test]
fn workspace_root_skips_every_repo_dir_and_reads_scripts() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("repos.toml"),
        &format!(
            "[workspace]\nremote = \"git@example.com:Egoushka/workspace.git\"\n{}{}{}",
            repo_row("alpha", "personal", "active"),
            repo_row("old", "personal", "archived"),
            repo_row("bare", "personal", "active"),
        ),
    );
    write(
        &dir.path().join("bin/tool"),
        "#!/usr/bin/env python3\ndef shebang_marker_tool():\n    return 1\n",
    );
    write(
        &dir.path().join("personal/alpha/a.py"),
        "def alpha_marker_fn():\n    return 1\n",
    );
    write(
        &dir.path().join("personal/old/o.py"),
        "def archived_marker_fn():\n    return 1\n",
    );
    write(&dir.path().join("personal/bare/README.md"), "# nothing\n");

    let map = run(dir.path(), state.path(), &["map"]);
    let ws = map
        .lines()
        .find(|l| l.starts_with("repo workspace"))
        .unwrap();
    assert!(ws.contains("files 1 "), "{map}");

    let all = |q: &str| run(dir.path(), state.path(), &["find", "--limit", "20", q]);
    let alpha = all("alpha marker fn");
    assert_eq!(
        alpha
            .lines()
            .filter(|l| l.contains("alpha_marker_fn"))
            .count(),
        1,
        "{alpha}"
    );
    assert!(!all("archived marker fn").contains("archived_marker_fn"));
    assert!(all("shebang marker tool").contains("workspace:bin/tool"));
    assert!(
        !run(
            dir.path(),
            state.path(),
            &["find", "--repo", "workspace", "--limit", "50", "marker"]
        )
        .contains("personal/")
    );
}

fn price_repo(dir: &Path) {
    write(
        &dir.join("src/price.py"),
        "def price_turn(n):\n    \"\"\"Price of a turn.\"\"\"\n    return n * 3\n",
    );
    write(
        &dir.join("src/old/price.py"),
        "def turn_price(n):\n    \"\"\"Price of a turn.\"\"\"\n    return n * 3\n",
    );
    write(
        &dir.join("src/bill.py"),
        "from price import price_turn\n\ndef bill_one():\n    return price_turn(1)\n\ndef bill_two():\n    return price_turn(2)\n\ndef bill_three():\n    return price_turn(3)\n",
    );
    write(
        &dir.join("tests/test_price.py"),
        "from price import price_turn\n\ndef test_price():\n    assert price_turn(2) == 6\n",
    );
}

#[test]
fn find_ranks_a_tested_used_part_above_an_untested_copy_and_prints_facts() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    price_repo(dir.path());
    let out = run(
        dir.path(),
        state.path(),
        &[
            "--root",
            dir.path().to_str().unwrap(),
            "find",
            "price of a turn",
        ],
    );
    let tested = out
        .lines()
        .position(|l| l.contains("price_turn"))
        .unwrap_or(usize::MAX);
    let copy = out
        .lines()
        .position(|l| l.contains("turn_price"))
        .unwrap_or(usize::MAX);
    assert!(tested < copy, "{out}");
    let first = out.lines().nth(tested).unwrap();
    assert!(
        first.contains("tested by about 1") && first.contains("used in about 3 places"),
        "{out}"
    );
    assert!(first.contains("1 copy"), "{out}");
    let second = out.lines().nth(copy).unwrap();
    assert!(
        second.contains("not tested") && second.contains("not used"),
        "{out}"
    );
}

#[test]
fn same_groups_renamed_copies_from_two_repos_and_names_both() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("repos.toml"),
        &format!(
            "{}{}",
            repo_row("alpha", "personal", "active"),
            repo_row("beta", "personal", "active")
        ),
    );
    write(
        &dir.path().join("personal/alpha/src/cost.py"),
        "def fee_for_turn(n, rate):\n    total = n * rate\n    return total + 1\n",
    );
    write(
        &dir.path().join("personal/beta/lib/charge.py"),
        "def charge_for_trip(count, unit):\n    amount = count * unit\n    return amount + 7\n",
    );
    write(
        &dir.path().join("personal/beta/lib/other.py"),
        "def unrelated(x):\n    for i in x:\n        print(i)\n",
    );
    let out = run(dir.path(), state.path(), &["same", "fee", "for", "turns"]);
    let line = out
        .lines()
        .find(|l| l.contains("same shape"))
        .unwrap_or_else(|| panic!("no group line:\n{out}"));
    assert!(line.contains("alpha") && line.contains("beta"), "{out}");
    assert!(
        line.contains("fee_for_turn") && line.contains("charge_for_trip"),
        "{out}"
    );
    assert!(!out.contains("unrelated"), "{out}");
    let only_alpha = run(
        dir.path(),
        state.path(),
        &["same", "--repo", "alpha", "fee", "for", "turns"],
    );
    assert!(
        only_alpha.contains("alpha") && only_alpha.contains("fee_for_turn"),
        "{only_alpha}"
    );
    assert!(
        !only_alpha.contains("beta:lib/charge.py") && !only_alpha.contains("charge_for_trip"),
        "{only_alpha}"
    );
    assert!(only_alpha.contains("1 parts:"), "{only_alpha}");
}

#[test]
fn same_language_filter_excludes_shape_mates_in_another_language() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::copy(
        "tests/fixtures/tree-sitter-lua.wasm",
        home.path().join("lua.wasm"),
    )
    .unwrap();
    let entry = |name: &str, ext: &str| {
        format!(
            r#"
[[language]]
name = "{name}"
extensions = ["{ext}"]
comments = ["--"]
query = '''
(function_declaration name: (identifier) @name) @definition.function
(function_call name: (identifier) @name) @reference.call
'''
grammar = {{ symbol = "lua", sha256 = "6d95607fc7d78964cfdf065ccb1ba76be5ed217c5ec0d0a3cace13c59fa1ae43", path = "lua.wasm" }}
sample = {{ code = "function a() b() end", parts = ["fn a"], calls = ["b"] }}
"#
        )
    };
    write(
        &home.path().join("languages.toml"),
        &format!("{}{}", entry("alpha-lang", "l1"), entry("beta-lang", "l2")),
    );
    write(
        &dir.path().join("a.l1"),
        "function fee_for_turn(n)\n  return n + 1\nend\n",
    );
    write(
        &dir.path().join("b.l2"),
        "function charge_for_trip(x)\n  return x + 1\nend\n",
    );
    let brick = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .current_dir(dir.path())
            .env("HOME", home.path())
            .env("XDG_STATE_HOME", state.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env("BRICKYARD_LANGUAGES", home.path().join("languages.toml"))
            .args(["--root", dir.path().to_str().unwrap()])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    brick(&["index"]);
    let all = brick(&["same", "fee", "for", "turns"]);
    assert!(
        all.contains("a.l1") && all.contains("b.l2"),
        "unfiltered same should group both shape mates:\n{all}"
    );
    let only_lang = brick(&["same", "--lang", "alpha-lang", "fee", "for", "turns"]);
    assert!(only_lang.contains("a.l1"), "{only_lang}");
    assert!(
        !only_lang.contains("b.l2") && !only_lang.contains("charge_for_trip"),
        "language filter leaked a shape mate:\n{only_lang}"
    );
}

#[test]
fn dups_scopes_by_across_repo_and_target() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("repos.toml"),
        &format!(
            "{}{}",
            repo_row("alpha", "personal", "active"),
            repo_row("beta", "personal", "active")
        ),
    );
    let body = "    t = x * 2\n    u = t + 1\n    return u\n";
    write(
        &dir.path().join("personal/alpha/a.py"),
        &format!("def one(x):\n{body}\ndef two(x):\n{body}"),
    );
    write(
        &dir.path().join("personal/beta/b.py"),
        &format!("def three(x):\n{body}"),
    );
    let other = "    for i in x:\n        print(i)\n        print(i)\n";
    write(
        &dir.path().join("personal/alpha/src/c.py"),
        &format!("def four(x):\n{other}\ndef five(x):\n{other}"),
    );
    write(
        &dir.path().join("personal/alpha/j.js"),
        "function jone(a) {\n  return a + 1;\n}\nfunction jtwo(b) {\n  return b + 1;\n}\n",
    );
    let across = run(dir.path(), state.path(), &["dups", "--across"]);
    assert!(
        across.starts_with("dups: 1 same-shape group(s),"),
        "{across}"
    );
    assert!(across.contains("beta:b.py"), "{across}");
    assert!(!across.contains("alpha:src/c.py"), "{across}");
    let scoped = run(dir.path(), state.path(), &["dups", "beta"]);
    assert!(scoped.contains("beta:b.py"), "{scoped}");
    let alpha = run(
        dir.path(),
        state.path(),
        &["dups", "--repo", "alpha", "--all"],
    );
    assert_eq!(
        alpha
            .lines()
            .filter(|l| l.contains(" duplicated lines, "))
            .count(),
        3,
        "{alpha}"
    );
    let prefix = run(dir.path(), state.path(), &["dups", "alpha:src", "--all"]);
    assert!(
        prefix.contains("alpha:src/c.py") && !prefix.contains("alpha:a.py"),
        "{prefix}"
    );
    assert_eq!(
        prefix
            .lines()
            .filter(|l| l.contains(" duplicated lines, "))
            .count(),
        1,
        "{prefix}"
    );
    let js = run(
        dir.path(),
        state.path(),
        &["dups", "--lang", "javascript", "--all"],
    );
    assert!(js.contains("alpha:j.js"), "{js}");
    assert!(!js.contains(".py"), "language filter leaked python:\n{js}");
    let py = run(
        dir.path(),
        state.path(),
        &["dups", "--lang", "python", "--all"],
    );
    assert!(
        py.contains("alpha:a.py") && py.contains("alpha:src/c.py"),
        "{py}"
    );
    assert!(
        !py.contains("j.js"),
        "language filter leaked javascript:\n{py}"
    );
    let json: Vec<serde_json::Value> =
        serde_json::from_str(&run(dir.path(), state.path(), &["dups", "--json", "--all"])).unwrap();
    let first = json
        .iter()
        .find(|g| {
            g["parts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["path"] == "a.py")
        })
        .unwrap();
    let hash = first["shape_hash"].as_str().unwrap();
    let one = run(
        dir.path(),
        state.path(),
        &["dups", "--group", &hash[..8], "--all"],
    );
    assert_eq!(
        one.lines()
            .filter(|l| l.contains(" duplicated lines, "))
            .count(),
        1,
        "{one}"
    );
    assert!(
        one.contains("alpha:a.py") && !one.contains("alpha:src/c.py"),
        "{one}"
    );
    assert!(!one.contains("alpha:j.js"), "{one}");
}

#[test]
fn feature_lists_entry_points_and_follows_one_through_calls_tests_and_config() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("server.js"),
        "const app = require('express')();\n\nfunction handlePrices(req, res) {\n  res.send(priceOf(req.query.n));\n}\n\nfunction priceOf(n) {\n  return load('prices.json')[n];\n}\n\napp.get('/prices', handlePrices);\n",
    );
    write(
        &dir.path().join("server.test.js"),
        "function testPriceOf() {\n  priceOf(1);\n}\n",
    );
    let root = dir.path().to_str().unwrap();
    let list = run(dir.path(), state.path(), &["--root", root, "feature"]);
    assert!(
        list.contains("http route") && list.contains("GET /prices"),
        "{list}"
    );
    let one = run(
        dir.path(),
        state.path(),
        &["--root", root, "feature", "prices"],
    );
    assert!(
        one.contains("handlePrices") && one.contains("priceOf"),
        "{one}"
    );
    assert!(one.contains("server.test.js"), "{one}");
    assert!(one.contains("prices.json"), "{one}");
    let stop = run(
        dir.path(),
        state.path(),
        &["--root", root, "feature", "the"],
    );
    assert_eq!(stop, "no entry point matches the\n", "{stop}");
}

#[test]
fn feature_lists_entry_point_families_across_languages() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("Controller.cs"),
        "public class PricingController {\n    [HttpGet(\"/cs/attr\")]\n    public IActionResult CsGet() { return Ok(); }\n    public void Setup(IEndpointRouteBuilder app) {\n        app.MapPost(\"/cs/map\", CsPost);\n        var cmd = new Command(\"cs-cli\");\n        RecurringJob.AddOrUpdate(\"cs-job\", () => {});\n    }\n    public void CsPost() { }\n}\n",
    );
    write(
        &dir.path().join("app.py"),
        "from flask import Flask\napp = Flask(__name__)\n@app.get(\"/py/get\")\ndef py_get():\n    return py_helper()\n@app.command(\"py-cli\")\ndef py_cli():\n    return 1\n@mcp.tool(\"py-mcp\")\ndef py_mcp():\n    return 1\n@celery.task(\"py-job\")\ndef py_job():\n    return 1\n",
    );
    write(
        &dir.path().join("main.rs"),
        "#[get(\"/rs/get\")]\nfn rs_get() {}\n#[tool(name = \"rs-mcp\")]\nfn rs_mcp() {}\nfn setup() {\n    time::interval(Duration::from_secs(60));\n}\n#[derive(Subcommand)]\nenum Cmd {\n    BuildAll,\n}\nfn run(cmd: Cmd) {\n    match cmd {\n        Cmd::BuildAll => build_all(),\n    }\n}\nfn build_all() {}\n",
    );
    write(
        &dir.path().join("main.go"),
        "package main\nfunc main() {\n    r.GET(\"/go/get\", handler)\n    r.HandleFunc(\"/go/handle\", handler)\n    cmd := &cobra.Command{Use: \"go-cli\"}\n}\nfunc handler() {}\n",
    );
    write(
        &dir.path().join("hooks/pre_push.py"),
        "def check_push():\n    return 1\n",
    );
    let root = dir.path().to_str().unwrap();
    let list = run(dir.path(), state.path(), &["--root", root, "feature"]);
    for needle in [
        "http route",
        "GET /cs/attr",
        "POST /cs/map",
        "cli command",
        "cs-cli",
        "scheduled job",
        "cs-job",
        "GET /py/get",
        "py-cli",
        "py-mcp",
        "py-job",
        "GET /rs/get",
        "rs-mcp",
        "build-all",
        "GET /go/get",
        "ANY /go/handle",
        "go-cli",
        "hook",
        "pre_push",
    ] {
        assert!(list.contains(needle), "missing {needle} in:\n{list}");
    }
}

#[test]
fn an_extensionless_script_is_read_once_not_on_every_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::copy(
        "tests/fixtures/tree-sitter-lua.wasm",
        home.path().join("lua.wasm"),
    )
    .unwrap();
    write(
        &home.path().join("languages.toml"),
        r#"
[[language]]
name = "bash"
extensions = ["sh"]
comments = ["--"]
query = '''
(function_declaration name: (identifier) @name) @definition.function
(function_call name: (identifier) @name) @reference.call
'''
grammar = { symbol = "lua", sha256 = "6d95607fc7d78964cfdf065ccb1ba76be5ed217c5ec0d0a3cace13c59fa1ae43", path = "lua.wasm" }
sample = { code = "function a() b() end", parts = ["fn a"], calls = ["b"] }
"#,
    );
    write(
        &dir.path().join("bin/tool"),
        "#!/usr/bin/env bash\nfunction shebang_tool()\n  return 1\nend\n",
    );
    let index = || {
        let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .current_dir(dir.path())
            .env("HOME", home.path())
            .env("XDG_STATE_HOME", state.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env("BRICKYARD_LANGUAGES", home.path().join("languages.toml"))
            .args(["--root", dir.path().to_str().unwrap(), "index"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    let first = index();
    assert!(first.contains("reparsed 1 "), "{first}");
    let second = index();
    assert!(second.contains("reparsed 0 "), "{second}");
}
