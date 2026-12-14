//! Consolidation verbs: the workspace root and its skips, scripts and Kotlin, facts in `find`, `same`, scoped
//! `dups` and `feature`.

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
            "[workspace]\nname = \"ws\"\n{}{}{}",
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
        &dir.path().join("scripts/deploy.sh"),
        "#!/bin/bash\nshell_marker_deploy() {\n  echo hi\n}\n",
    );
    write(
        &dir.path().join("jvm/Money.kt"),
        "class KotlinMarkerMoney {\n    fun kotlinMarkerAdd(a: Int): Int = a + 1\n}\n",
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
    assert!(!ws.contains("files 0 "), "{map}");
    let bare = map.lines().find(|l| l.starts_with("repo bare")).unwrap();
    assert!(bare.contains("no file of a supported language"), "{map}");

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
    assert!(
        alpha.starts_with("alpha:personal/alpha/a.py") || alpha.starts_with("alpha:a.py"),
        "{alpha}"
    );
    assert!(!all("archived marker fn").contains("archived_marker_fn"));
    assert!(all("shebang marker tool").contains("workspace:bin/tool"));
    assert!(all("shell marker deploy").contains("workspace:scripts/deploy.sh"));
    let kt = all("kotlin marker add");
    assert!(
        kt.contains("workspace:jvm/Money.kt") && kt.contains("kotlinMarkerAdd"),
        "{kt}"
    );
    // The parts of a file in a nested repo never appear under the workspace.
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
}

#[test]
fn dups_default_is_one_line_per_group_with_a_trailer_for_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    // Twelve shapes, two renamed copies each; the shapes differ in how many statements they have.
    for shape in 1..=12 {
        for copy in ["a", "b"] {
            let body: String = (0..shape * shape)
                .map(|k| format!("    v{k} = x + {k}\n"))
                .collect();
            write(
                &dir.path().join(format!("{copy}/m{shape}.py")),
                &format!("def f_{copy}_{shape}(x):\n{body}    return x\n"),
            );
        }
    }
    let root = dir.path().to_str().unwrap();
    let all = run(dir.path(), state.path(), &["--root", root, "dups", "--all"]);
    let group_lines = |s: &str| s.lines().filter(|l| l.contains(" copies")).count();
    assert_eq!(group_lines(&all), 12, "{all}");
    assert_eq!(all.lines().count(), 12, "{all}");
    let cut = run(dir.path(), state.path(), &["--root", root, "dups"]);
    let n = group_lines(&cut);
    assert!((1..=12).contains(&n), "{cut}");
    let extra = cut.lines().count() - n;
    assert_eq!(extra, usize::from(n < 12), "{cut}");
    if n < 12 {
        assert!(
            cut.lines()
                .last()
                .unwrap()
                .contains(&format!("{} more groups", 12 - n)),
            "{cut}"
        );
    }
    // Members of one group come from --group.
    let hash = all
        .lines()
        .next()
        .unwrap()
        .rsplit('[')
        .next()
        .unwrap()
        .trim_end_matches(']')
        .to_string();
    let members = run(
        dir.path(),
        state.path(),
        &["--root", root, "dups", "--group", &hash],
    );
    assert_eq!(members.lines().count(), 3, "{members}");
}

#[test]
fn dups_across_keeps_only_groups_spanning_two_repos() {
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
        &dir.path().join("personal/alpha/c.py"),
        &format!("def four(x):\n{other}\ndef five(x):\n{other}"),
    );
    let across = run(dir.path(), state.path(), &["dups", "--across"]);
    assert_eq!(across.matches(" copies").count(), 1, "{across}");
    assert!(
        across.contains("3 copies") && across.contains("beta:b.py"),
        "{across}"
    );
    let scoped = run(dir.path(), state.path(), &["dups", "beta"]);
    assert_eq!(scoped.matches(" copies").count(), 1, "{scoped}");
    let alpha = run(
        dir.path(),
        state.path(),
        &["dups", "--repo", "alpha", "--all"],
    );
    assert_eq!(alpha.matches(" copies").count(), 2, "{alpha}");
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
}
