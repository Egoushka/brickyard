//! Remaining codex slices C2-C6: blueprint/config, worktrees/coordination, semantic rewrite ops and
//! campaigns, proof cache, and board notifications.

use brickyard::codex::{self, Severity};
use brickyard::design;
use brickyard::query::{self, FindOpts};
use brickyard::store::{Store, default_db_roots};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn write(p: &Path, text: &str) {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, text).unwrap();
}

fn cli_root_env(
    root: &Path,
    _state: &Path,
    db: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
) -> (bool, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brickyard"));
    cmd.args(["--root", root.to_str().unwrap(), "--db"])
        .arg(db)
        .args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let o = cmd.output().unwrap();
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

fn cli_ws_env(cwd: &Path, state: &Path, args: &[&str], envs: &[(&str, &str)]) -> (bool, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brickyard"));
    cmd.current_dir(cwd).env("XDG_STATE_HOME", state).args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let o = cmd.output().unwrap();
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

fn change_root(root: &Path, _state: &Path, db: &Path, req: serde_json::Value) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", root.to_str().unwrap(), "--db"])
        .arg(db)
        .arg("change")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(req.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn change_ws(cwd: &Path, state: &Path, req: serde_json::Value) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .current_dir(cwd)
        .env("XDG_STATE_HOME", state)
        .arg("change")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(req.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn open(root: &Path, db: &Path) -> Store {
    let mut s = Store::open(root, Some(db)).unwrap();
    s.refresh().unwrap();
    s
}

fn workspace_two(dir: &Path) {
    write(
        &dir.join("repos.toml"),
        "[[repo]]\nname = \"alpha\"\npath = \"personal/alpha\"\nkind = \"personal\"\nstatus = \"active\"\n\
         [[repo]]\nname = \"beta\"\npath = \"personal/beta\"\nkind = \"personal\"\nstatus = \"active\"\n",
    );
    for repo in ["alpha", "beta"] {
        write(
            &dir.join(format!("personal/{repo}/lib.py")),
            "def old_fn(x):\n    return x + 1\n",
        );
        write(
            &dir.join(format!("personal/{repo}/app.py")),
            "from lib import old_fn\n\ndef run(x):\n    return old_fn(x)\n",
        );
    }
}

#[test]
fn c2_blueprint_rules_config_and_hot_reload() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(".by.db");
    write(
        &dir.path().join("src/api/__init__.py"),
        "def api_call():\n    return 1\n",
    );
    write(
        &dir.path().join("src/core/a.py"),
        "from src.api import api_call\n\ndef core_fn():\n    return api_call()\n",
    );
    write(
        &dir.path().join("blueprint.toml"),
        "entry_points = [\"src/main.py\"]\n\n[layers]\n\"src/core\" = 0\n\"src/api\" = 1\n\n[boundaries]\nforbid = [\"src/core -> src/api\"]\n",
    );
    let store = open(dir.path(), &db);
    let findings = codex::audit(&store, None, None).unwrap();
    let boundary: Vec<_> = findings
        .iter()
        .filter(|f| f.rule == "structure.boundary")
        .collect();
    assert_eq!(boundary.len(), 1, "{findings:?}");
    assert!(
        boundary[0]
            .place
            .contains("src/core/a.py -> src/api/__init__.py"),
        "{}",
        boundary[0].place
    );
    assert!(
        boundary[0]
            .message
            .contains("forbidden boundary src/core -> src/api"),
        "{}",
        boundary[0].message
    );
    assert!(
        findings
            .iter()
            .any(|f| f.rule == "structure.layer-direction"),
        "expected layer finding"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.rule == "structure.entry-point" && f.message.contains("not indexed")),
        "expected missing entry point finding"
    );
    assert!(
        findings.iter().any(|f| f.rule == "proof.untested-callers"),
        "expected untested caller finding"
    );

    // Change the blueprint only; no reindex/refresh. The structure findings change immediately.
    write(
        &dir.path().join("blueprint.toml"),
        "entry_points = [\"src/core/a.py\"]\n\n[layers]\n\"src/core\" = 2\n\"src/api\" = 1\n",
    );
    let findings = codex::audit(&store, None, None).unwrap();
    assert!(
        findings.iter().all(|f| !f.rule.starts_with("structure.")),
        "{findings:?}"
    );

    // codex.toml can disable preference/fact rules and tighten severity, never weaken policies/invariants.
    write(
        &dir.path().join("codex.toml"),
        "[rules]\ndisable = [\"proof.untested-callers\"]\n",
    );
    let findings = codex::audit(&store, None, None).unwrap();
    assert!(
        findings.iter().all(|f| f.rule != "proof.untested-callers"),
        "{findings:?}"
    );

    write(
        &dir.path().join("codex.toml"),
        "[rules.severity]\n\"proof.untested-callers\" = \"policy\"\n",
    );
    let findings = codex::audit(&store, None, None).unwrap();
    assert!(
        findings
            .iter()
            .any(|f| f.rule == "proof.untested-callers" && f.severity == Severity::Policy),
        "{findings:?}"
    );

    write(
        &dir.path().join("codex.toml"),
        "[rules]\ndisable = [\"structure.import-cycle\"]\n",
    );
    assert!(codex::audit(&store, None, None).is_err());
    write(
        &dir.path().join("codex.toml"),
        "[rules.severity]\n\"structure.import-cycle\" = \"fact\"\n",
    );
    assert!(codex::audit(&store, None, None).is_err());
}

#[test]
fn c2_waiver_expiry_and_cli_until() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("waive.db");
    write(
        &dir.path().join("lib.py"),
        "def one(a, b):\n    return a + b\n\n\ndef two(a, b):\n    return a + b\n",
    );
    let store = open(dir.path(), &db);
    let findings = codex::audit(&store, None, Some(Severity::Preference)).unwrap();
    let dup = findings
        .iter()
        .find(|f| f.rule == "reuse.duplicate-shape")
        .unwrap();
    let id = dup.id.clone();

    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["waive", &id, "--reason", "temp", "--until", "2000-01-01"],
        &[],
    );
    assert!(!ok, "{out}");
    assert!(out.contains("not in the future"), "{out}");

    let future = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
        + 3_600_000;
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &[
            "waive",
            &id,
            "--reason",
            "short expiry",
            "--until",
            &future.to_string(),
        ],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("until"), "{out}");
    let store = open(dir.path(), &db);
    let f = codex::audit(&store, None, None)
        .unwrap()
        .into_iter()
        .find(|f| f.id == id)
        .unwrap();
    assert_eq!(f.waived.as_deref(), Some("short expiry"));
    // Move the expiry into the past instead of sleeping past it: a loaded machine can outlast a short one.
    let moved = store
        .facts()
        .unwrap()
        .execute(
            "UPDATE codex_waivers SET expires_at = 1 WHERE expires_at > 1",
            [],
        )
        .unwrap();
    assert_eq!(moved, 1);
    let f = codex::audit(&store, None, None)
        .unwrap()
        .into_iter()
        .find(|f| f.id == id)
        .unwrap();
    assert!(
        f.waived.is_none(),
        "expired waiver should no longer hide finding"
    );
}

#[test]
fn c3_worktree_roots_duplicate_guard_claims_and_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("repos.toml"),
        "[[repo]]\nname = \"alpha\"\npath = \"personal/alpha\"\nkind = \"personal\"\nstatus = \"active\"\n",
    );
    write(
        &dir.path().join("personal/alpha/main.py"),
        "def keep(a):\n    return a + 1\n",
    );
    write(
        &dir.path().join("personal/alpha/.claude/worktrees/w1/.keep"),
        "",
    );
    write(
        &dir.path().join("personal/alpha/.claude/worktrees/w2/.keep"),
        "",
    );

    let (ok, out) = change_ws(
        dir.path(),
        state.path(),
        json!({
            "op":"add", "repo":"alpha@w1", "path":"extra.py",
            "source":"def helper(a, b):\n    return a * b + 1\n"
        }),
    );
    assert!(ok, "{out}");
    assert!(out.contains("extra.py"), "{out}");
    assert!(
        dir.path()
            .join("personal/alpha/.claude/worktrees/w1/extra.py")
            .exists()
    );

    let (ok, out) = change_ws(
        dir.path(),
        state.path(),
        json!({
            "op":"add", "repo":"alpha@w2", "path":"extra.py",
            "source":"def helper_two(a, b):\n    return a * b + 1\n"
        }),
    );
    assert!(!ok, "{out}");
    assert!(out.contains("copies"), "{out}");
    assert!(
        out.contains("alpha@w1:extra.py"),
        "refusal must name holding tree: {out}"
    );
    assert!(
        !dir.path()
            .join("personal/alpha/.claude/worktrees/w2/extra.py")
            .exists()
    );

    // Claims: one active holder; release lets another claim; ledger records both.
    let (ok, out) = cli_ws_env(
        dir.path(),
        state.path(),
        &[
            "claim",
            "cap.parser",
            "--agent",
            "a1",
            "--reason",
            "implement parser",
        ],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("claimed cap.parser by a1"), "{out}");
    let (ok, out) = cli_ws_env(
        dir.path(),
        state.path(),
        &[
            "claim",
            "cap.parser",
            "--agent",
            "a2",
            "--reason",
            "also parser",
        ],
        &[],
    );
    assert!(!ok, "{out}");
    assert!(out.contains("claimed by a1"), "{out}");
    let (ok, out) = cli_ws_env(
        dir.path(),
        state.path(),
        &["release", "cap.parser", "--agent", "a2"],
        &[],
    );
    assert!(!ok, "{out}");
    let (ok, out) = cli_ws_env(
        dir.path(),
        state.path(),
        &["release", "cap.parser", "--agent", "a1"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("released cap.parser"), "{out}");
    let (ok, out) = cli_ws_env(
        dir.path(),
        state.path(),
        &[
            "claim",
            "cap.parser",
            "--agent",
            "a2",
            "--reason",
            "take over",
        ],
        &[],
    );
    assert!(ok, "{out}");
    let (ok, out) = cli_ws_env(dir.path(), state.path(), &["claims"], &[]);
    assert!(ok, "{out}");
    assert!(out.contains("cap.parser by a2"), "{out}");
    let (ok, out) = cli_ws_env(dir.path(), state.path(), &["ledger"], &[]);
    assert!(ok, "{out}");
    assert!(out.contains("claim"), "{out}");
    assert!(out.contains("release"), "{out}");
}

#[test]
fn c4_semantic_rename_move_delete_and_campaign_apply_rollback() {
    // Semantic rename/move/delete in one tree.
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("ops.db");
    write(
        &dir.path().join("lib.py"),
        "def old_name(a, b):\n    return a + b\n\n\ndef other(a):\n    return old_name(a, 1)\n",
    );
    write(
        &dir.path().join("app.py"),
        "from lib import old_name\n\n\ndef run(a):\n    return old_name(a, 2)\n",
    );
    write(
        &dir.path().join("test_lib.py"),
        "from lib import old_name\n\n\ndef test_old():\n    return old_name(1, 2)\n",
    );
    let (ok, out) = change_root(
        dir.path(),
        state.path(),
        &db,
        json!({"op":"rename","at":"old_name","new":"new_name"}),
    );
    assert!(ok, "{out}");
    assert!(out.contains("applied rename"), "{out}");
    for f in ["lib.py", "app.py", "test_lib.py"] {
        let text = std::fs::read_to_string(dir.path().join(f)).unwrap();
        assert!(text.contains("new_name"), "{f}: {text}");
        assert!(!text.contains("old_name"), "{f}: {text}");
    }

    write(
        &dir.path().join("spare.py"),
        "def spare(x):\n    return x + 7\n",
    );
    let (ok, out) = change_root(
        dir.path(),
        state.path(),
        &db,
        json!({"op":"delete","at":"spare"}),
    );
    assert!(ok, "{out}");
    assert!(out.contains("applied delete"), "{out}");
    assert!(
        !std::fs::read_to_string(dir.path().join("spare.py"))
            .unwrap()
            .contains("spare")
    );

    write(
        &dir.path().join("source.py"),
        "def moved(x):\n    return x * 3\n",
    );
    write(
        &dir.path().join("caller.py"),
        "from source import moved\n\ndef use(x):\n    return moved(x)\n",
    );
    let (ok, out) = change_root(
        dir.path(),
        state.path(),
        &db,
        json!({"op":"move","at":"moved","path":"dest.py"}),
    );
    assert!(!ok, "{out}");
    assert!(out.contains("caller(s) still reference"), "{out}");
    let (ok, out) = change_root(
        dir.path(),
        state.path(),
        &db,
        json!({"op":"move","at":"moved","path":"dest.py","receipt":"imports updated later"}),
    );
    assert!(ok, "{out}");
    assert!(out.contains("applied move"), "{out}");
    assert!(out.contains("receipt accepted"), "{out}");
    assert!(
        std::fs::read_to_string(dir.path().join("dest.py"))
            .unwrap()
            .contains("def moved")
    );
    assert!(
        !std::fs::read_to_string(dir.path().join("source.py"))
            .unwrap()
            .contains("def moved")
    );

    // Campaign rename across two trees, then a conflict in one tree rolls that tree back only.
    let ws = tempfile::tempdir().unwrap();
    let ws_state = tempfile::tempdir().unwrap();
    workspace_two(ws.path());
    let (ok, out) = cli_ws_env(
        ws.path(),
        ws_state.path(),
        &["campaign", "plan", "ren", "--rename", "old_fn=new_fn"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("[planned] rename alpha:lib.py"), "{out}");
    assert!(out.contains("[planned] rename beta:lib.py"), "{out}");
    let (ok, out) = cli_ws_env(
        ws.path(),
        ws_state.path(),
        &["campaign", "apply", "ren"],
        &[],
    );
    assert!(ok, "{out}");
    for repo in ["alpha", "beta"] {
        let lib =
            std::fs::read_to_string(ws.path().join(format!("personal/{repo}/lib.py"))).unwrap();
        let app =
            std::fs::read_to_string(ws.path().join(format!("personal/{repo}/app.py"))).unwrap();
        assert!(lib.contains("def new_fn"), "{repo} lib: {lib}");
        assert!(app.contains("return new_fn(x)"), "{repo} app: {app}");
        assert!(
            lib.contains("from lib import new_fn") || !lib.contains("from lib"),
            "{lib}"
        );
        assert!(app.contains("from lib import new_fn"), "{repo} app: {app}");
    }
    let (ok, out) = cli_ws_env(
        ws.path(),
        ws_state.path(),
        &["campaign", "apply", "ren"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("[applied]"), "idempotent apply: {out}");

    let (ok, out) = cli_ws_env(
        ws.path(),
        ws_state.path(),
        &["campaign", "plan", "ren2", "--rename", "new_fn=last_fn"],
        &[],
    );
    assert!(ok, "{out}");
    write(
        &ws.path().join("personal/beta/lib.py"),
        "def broken(:\n    pass\n",
    );
    let (ok, out) = cli_ws_env(
        ws.path(),
        ws_state.path(),
        &["campaign", "apply", "ren2"],
        &[],
    );
    assert!(!ok, "{out}");
    assert!(out.contains("[conflict]"), "{out}");
    let alpha = std::fs::read_to_string(ws.path().join("personal/alpha/lib.py")).unwrap();
    assert!(alpha.contains("def last_fn"), "{alpha}");
    let beta = std::fs::read_to_string(ws.path().join("personal/beta/lib.py")).unwrap();
    assert_eq!(beta, "def broken(:\n    pass\n");
}

#[test]
fn c4_c5_duplicate_campaign_unproven_then_proven_with_proof() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("dup.db");
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\n\ndef plus(a, b):\n    return a + b\n",
    );
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &[
            "campaign",
            "plan",
            "dedup",
            "--rule",
            "reuse.duplicate-shape",
        ],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("proof required; tests 0"), "{out}");
    assert!(out.contains("[planned] delete"), "{out}");

    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "apply", "dedup"],
        &[],
    );
    assert!(!ok, "auto-apply without tests/proof must be blocked: {out}");
    assert!(out.contains("blocked: no tests reach part"), "{out}");
    assert!(out.contains("[unproven]"), "{out}");
    assert!(
        std::fs::read_to_string(dir.path().join("lib.py"))
            .unwrap()
            .contains("def plus")
    );

    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "apply", "dedup", "--allow-unproven"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("applied with --allow-unproven"), "{out}");
    assert!(
        !std::fs::read_to_string(dir.path().join("lib.py"))
            .unwrap()
            .contains("def plus")
    );

    // With a test reaching the part and a proof command, the same rewrite is labelled proven.
    let dir2 = tempfile::tempdir().unwrap();
    let state2 = tempfile::tempdir().unwrap();
    let db2 = state2.path().join("dup2.db");
    write(
        &dir2.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\n\ndef plus(a, b):\n    return a + b\n",
    );
    write(
        &dir2.path().join("test_lib.py"),
        "from lib import plus\n\n\ndef test_plus():\n    return plus(1, 2)\n",
    );
    let (ok, out) = cli_root_env(
        dir2.path(),
        state2.path(),
        &db2,
        &[
            "campaign",
            "plan",
            "proven",
            "--rule",
            "reuse.duplicate-shape",
            "--proof",
            "python3 -m py_compile lib.py",
        ],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("tests 1"), "{out}");
    let (ok, out) = cli_root_env(
        dir2.path(),
        state2.path(),
        &db2,
        &["campaign", "apply", "proven"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("[proven]"), "{out}");
    assert!(
        !std::fs::read_to_string(dir2.path().join("lib.py"))
            .unwrap()
            .contains("def plus")
    );
}

#[test]
fn c5_proof_cache_and_failure_exit() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("proof.db");
    write(&dir.path().join("lib.py"), "def alpha():\n    return 1\n");
    // The counter lives outside the tree; a command that edits the tree changes its own cache key.
    let marker = state.path().join("marker.txt");
    let command = format!("echo run >> {}", marker.display());
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["proof", "--command", &command],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("proof ok"), "{out}");
    assert!(!out.contains("cached"), "{out}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap().lines().count(), 1);

    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["proof", "--command", &command],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("proof cached ok"), "{out}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap().lines().count(), 1);

    // A non-indexed input that a proof command reads (fixtures/config) invalidates the cache too.
    write(&dir.path().join("fixtures/input.json"), "{\"value\":1}\n");
    let store = open(dir.path(), &db);
    let indexed: i64 = store
        .conn
        .query_row(
            "SELECT count(*) FROM files WHERE path=?1",
            ["fixtures/input.json"],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(indexed, 0, "fixture must not be an indexed source file");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["proof", "--command", &command],
        &[],
    );
    assert!(ok, "{out}");
    assert!(!out.contains("cached"), "{out}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap().lines().count(), 2);

    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["proof", "--command", &command],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("proof cached ok"), "{out}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap().lines().count(), 2);

    write(&dir.path().join("fixtures/input.json"), "{\"value\":2}\n");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["proof", "--command", &command],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("proof ok"), "{out}");
    assert!(!out.contains("cached"), "{out}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap().lines().count(), 3);

    write(&dir.path().join("lib.py"), "def alpha():\n    return 2\n");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["proof", "--command", &command],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("proof ok"), "{out}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap().lines().count(), 4);

    // Cached failures keep and print the real exit code, and fresh output is never stored.
    let proof_secret = "LEAKED_PROOF_OUTPUT_98765";
    let proof_cmd = "printf '%s\\n' \"$PROOF_SECRET\"; exit 7";
    let envs = [("PROOF_SECRET", proof_secret)];
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["proof", "--command", proof_cmd],
        &envs,
    );
    assert!(!ok, "{out}");
    assert!(out.contains("proof failed"), "{out}");
    assert!(out.contains("exit: 7"), "{out}");
    assert!(out.contains(proof_secret), "fresh output is shown: {out}");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["proof", "--command", proof_cmd],
        &envs,
    );
    assert!(!ok, "{out}");
    assert!(out.contains("proof cached failed"), "{out}");
    assert!(out.contains("exit: 7"), "{out}");
    assert!(
        !out.contains(proof_secret),
        "cached output must not be replayed: {out}"
    );
    let store = open(dir.path(), &db);
    let stored: String = store
        .conn
        .query_row(
            "SELECT output FROM proofs WHERE command=?1",
            [proof_cmd],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, "", "proof output must not be persisted");
}

#[test]
fn c6_notify_files_one_board_item_once() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("notify.db");
    write(
        &dir.path().join("a.py"),
        "import b\n\ndef a_fn():\n    return b.b_fn()\n",
    );
    write(
        &dir.path().join("b.py"),
        "import a\n\ndef b_fn():\n    return a.a_fn()\n",
    );
    let log = state.path().join("board.log");
    let script = state.path().join("board.sh");
    write(
        &script,
        "#!/bin/sh\nprintf '%s|%s\\n' \"$BRICKYARD_FINDING_ID\" \"$BRICKYARD_FINDING_TITLE\" >> \"$BOARD_LOG\"\necho b-test1\n",
    );
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log_s = log.to_str().unwrap().to_string();
    let script_s = script.to_str().unwrap().to_string();
    let envs = [
        ("BOARD_LOG", log_s.as_str()),
        ("BRICKYARD_BOARD_CMD", script_s.as_str()),
    ];
    let (ok, out) = cli_root_env(dir.path(), state.path(), &db, &["notify"], &envs);
    assert!(ok, "{out}");
    assert!(out.contains("notify: filed"), "{out}");
    assert!(out.contains("b-test1"), "{out}");
    let first = std::fs::read_to_string(&log).unwrap();
    assert_eq!(first.lines().count(), 1, "{first}");
    assert!(first.contains("structure.import-cycle"), "{first}");

    let (ok, out) = cli_root_env(dir.path(), state.path(), &db, &["notify"], &envs);
    assert!(ok, "{out}");
    assert!(out.contains("notify: 0 new high-impact findings"), "{out}");
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);

    let (ok, out) = cli_root_env(dir.path(), state.path(), &db, &["ledger"], &[]);
    assert!(ok, "{out}");
    assert!(out.contains("board"), "{out}");
}

#[test]
fn campaign_pause_resume_and_apply_refuses_paused() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("pause.db");
    write(
        &dir.path().join("lib.py"),
        "def old_fn(x):\n    return x + 1\n",
    );
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "plan", "ren", "--rename", "old_fn=new_fn"],
        &[],
    );
    assert!(ok, "{out}");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "pause", "ren"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("paused"), "{out}");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "pause", "ren"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("already paused"), "{out}");

    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "apply", "ren"],
        &[],
    );
    assert!(!ok, "{out}");
    assert!(out.contains("is paused"), "{out}");
    assert!(
        std::fs::read_to_string(dir.path().join("lib.py"))
            .unwrap()
            .contains("def old_fn")
    );

    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "resume", "ren"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("resumed"), "{out}");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "apply", "ren"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("applied"), "{out}");
    assert!(
        std::fs::read_to_string(dir.path().join("lib.py"))
            .unwrap()
            .contains("def new_fn")
    );
}

#[test]
fn campaign_dry_run_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("dry.db");
    write(
        &dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n\n\ndef plus(a, b):\n    return a + b\n",
    );
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &[
            "campaign",
            "plan",
            "dedup",
            "--rule",
            "reuse.duplicate-shape",
        ],
        &[],
    );
    assert!(ok, "{out}");
    let path = dir.path().join("lib.py");
    let before = std::fs::read_to_string(&path).unwrap();
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    let (_, status_before) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "status", "dedup"],
        &[],
    );
    let (_, ledger_before) = cli_root_env(dir.path(), state.path(), &db, &["ledger"], &[]);

    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &[
            "campaign",
            "apply",
            "dedup",
            "--allow-unproven",
            "--dry-run",
        ],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("would apply"), "{out}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        mtime,
        "dry run must not rewrite files"
    );
    let (_, status_after) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "status", "dedup"],
        &[],
    );
    let (_, ledger_after) = cli_root_env(dir.path(), state.path(), &db, &["ledger"], &[]);
    assert_eq!(
        status_before, status_after,
        "dry run changed campaign items"
    );
    assert_eq!(ledger_before, ledger_after, "dry run wrote ledger");
}

#[test]
fn campaign_rolls_back_when_proof_returns_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("rollback.db");
    let original = "def add(a, b):\n    return a + b\n\n\ndef plus(a, b):\n    return a + b\n";
    write(&dir.path().join("lib.py"), original);
    let data = dir.path().join("data.txt");
    write(&data, "non-indexed input read by the proof\n");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &[
            "campaign",
            "plan",
            "dedup",
            "--rule",
            "reuse.duplicate-shape",
            "--proof",
            "true",
        ],
        &[],
    );
    assert!(ok, "{out}");
    // Snapshot/apply only touch indexed files; the proof tree hash reads every input and errors.
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &["campaign", "apply", "dedup"],
        &[],
    );
    assert!(!ok, "{out}");
    let after = std::fs::read_to_string(dir.path().join("lib.py")).unwrap();
    assert_eq!(
        after, original,
        "proof error must roll the tree back: {out}"
    );
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn claim_is_atomic_concurrent_and_expired_takeover() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("claims.db");
    write(
        &dir.path().join("lib.py"),
        "def one(x):\n    return x + 1\n",
    );
    let n = 6;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
    let mut handles = Vec::new();
    for i in 0..n {
        let root = dir.path().to_path_buf();
        let state_p = state.path().to_path_buf();
        let db = db.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            let agent = format!("agent{i}");
            let ttl = "60";
            let args = [
                "claim",
                "scope-race",
                "--agent",
                &agent,
                "--reason",
                "parallel",
                "--ttl",
                ttl,
            ];
            barrier.wait();
            let out = cli_root_env(&root, &state_p, &db, &args, &[]);
            (agent, out)
        }));
    }
    let results: Vec<(String, (bool, String))> =
        handles.into_iter().map(|h| h.join().unwrap()).collect();
    let winners: Vec<_> = results.iter().filter(|(_, (ok, _))| *ok).collect();
    assert_eq!(
        winners.len(),
        1,
        "exactly one agent may hold a claim: {results:?}"
    );

    // A live claim refuses another agent; after expiry the next agent takes over.
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &[
            "claim",
            "scope-exp",
            "--agent",
            "a",
            "--reason",
            "first",
            "--ttl",
            "60",
        ],
        &[],
    );
    assert!(ok, "{out}");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &[
            "claim",
            "scope-exp",
            "--agent",
            "b",
            "--reason",
            "second",
            "--ttl",
            "60",
        ],
        &[],
    );
    assert!(!ok, "{out}");
    assert!(out.contains("claimed by a"), "{out}");
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &[
            "claim",
            "scope-exp",
            "--agent",
            "a",
            "--reason",
            "short",
            "--ttl",
            "1",
        ],
        &[],
    );
    assert!(ok, "{out}");
    std::thread::sleep(std::time::Duration::from_millis(1200));
    let (ok, out) = cli_root_env(
        dir.path(),
        state.path(),
        &db,
        &[
            "claim",
            "scope-exp",
            "--agent",
            "b",
            "--reason",
            "takeover",
            "--ttl",
            "60",
        ],
        &[],
    );
    assert!(ok, "expired claim should be taken over: {out}");
    let (ok, out) = cli_root_env(dir.path(), state.path(), &db, &["claims"], &[]);
    assert!(ok, "{out}");
    assert!(out.contains("scope-exp by b"), "{out}");
    assert!(out.contains("scope-race by"), "{out}");
}

#[test]
fn notify_is_atomic_under_concurrency() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("notify-race.db");
    write(
        &dir.path().join("a.py"),
        "import b\n\ndef a_fn():\n    return b.b_fn()\n",
    );
    write(
        &dir.path().join("b.py"),
        "import a\n\ndef b_fn():\n    return a.a_fn()\n",
    );
    let log = state.path().join("board.log");
    let script = state.path().join("board.sh");
    write(
        &script,
        "#!/bin/sh\nprintf '%s|%s\\n' \"$BRICKYARD_FINDING_ID\" \"$BRICKYARD_FINDING_TITLE\" >> \"$BOARD_LOG\"\necho b-race\n",
    );
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let n = 6;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
    let mut handles = Vec::new();
    for _ in 0..n {
        let root = dir.path().to_path_buf();
        let state_p = state.path().to_path_buf();
        let db = db.clone();
        let barrier = barrier.clone();
        let script_s = script.to_str().unwrap().to_string();
        let log_s = log.to_str().unwrap().to_string();
        handles.push(std::thread::spawn(move || {
            let envs = [
                ("BOARD_LOG", log_s.as_str()),
                ("BRICKYARD_BOARD_CMD", script_s.as_str()),
            ];
            barrier.wait();
            cli_root_env(&root, &state_p, &db, &["notify"], &envs)
        }));
    }
    let results: Vec<(bool, String)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert!(results.iter().all(|(ok, _)| *ok), "{results:?}");
    let text = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        text.lines().count(),
        1,
        "board item filed more than once: {text}"
    );
    assert!(text.contains("structure.import-cycle"), "{text}");
    let filed = results
        .iter()
        .filter(|(_, out)| out.contains("notify: filed"))
        .count();
    assert_eq!(filed, 1, "only the reserving run files: {results:?}");
}

#[test]
fn rename_updates_import_only_files_and_leaves_unrelated_same_name_identifiers() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("rename.db");
    write(
        &dir.path().join("lib.py"),
        "def old_fn(x):\n    return x + 1\n",
    );
    write(
        &dir.path().join("app.py"),
        "from lib import old_fn\n# old_fn comment\n\ndef run(x):\n    return old_fn(x)\n\ndef other():\n    old_fn = 3\n    text = \"old_fn\"\n    return old_fn + len(text)\n",
    );
    write(
        &dir.path().join("import_only.py"),
        "from lib import old_fn\n\nVALUE = 1\n",
    );
    write(
        &dir.path().join("unrelated.py"),
        "def old_fn(x):\n    return x * 2\n",
    );
    let (ok, out) = change_root(
        dir.path(),
        state.path(),
        &db,
        json!({"op":"rename","at":"lib.py:1","new":"new_fn"}),
    );
    assert!(ok, "{out}");
    let lib = std::fs::read_to_string(dir.path().join("lib.py")).unwrap();
    assert!(lib.contains("def new_fn(x):"), "{lib}");
    let app = std::fs::read_to_string(dir.path().join("app.py")).unwrap();
    assert!(app.contains("from lib import new_fn"), "{app}");
    assert!(app.contains("return new_fn(x)"), "{app}");
    assert!(app.contains("# old_fn comment"), "{app}");
    assert!(app.contains("old_fn = 3"), "{app}");
    assert!(app.contains("\"old_fn\""), "{app}");
    assert!(app.contains("return old_fn + len(text)"), "{app}");
    let imp = std::fs::read_to_string(dir.path().join("import_only.py")).unwrap();
    assert!(imp.contains("from lib import new_fn"), "{imp}");
    let unrelated = std::fs::read_to_string(dir.path().join("unrelated.py")).unwrap();
    assert!(unrelated.contains("def old_fn(x):"), "{unrelated}");
}

#[test]
fn rename_skips_shadowed_callables_and_other_module_imports() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("rename-shadow.db");
    write(
        &dir.path().join("lib.py"),
        "def old(x):\n    return x + 1\n",
    );
    write(
        &dir.path().join("other.py"),
        "def old(x):\n    return x - 1\n",
    );
    write(
        &dir.path().join("shadow.py"),
        "from lib import old\n\ndef caller(old):\n    return old(1)\n\ndef real(x):\n    return old(x)\n",
    );
    write(
        &dir.path().join("mixed.py"),
        "from lib import old\nfrom other import old as other_old\n\ndef caller(old):\n    return old(1)\n",
    );
    write(
        &dir.path().join("other_import.py"),
        "from other import old\n\nVALUE = old(2)\n",
    );
    let (ok, out) = change_root(
        dir.path(),
        state.path(),
        &db,
        json!({"op":"rename","at":"lib.py:1","new":"fresh"}),
    );
    assert!(ok, "{out}");
    let lib = std::fs::read_to_string(dir.path().join("lib.py")).unwrap();
    assert!(lib.contains("def fresh(x):"), "{lib}");
    let shadow = std::fs::read_to_string(dir.path().join("shadow.py")).unwrap();
    assert!(shadow.contains("from lib import fresh"), "{shadow}");
    assert!(
        shadow.contains("def caller(old):\n    return old(1)"),
        "{shadow}"
    );
    assert!(shadow.contains("return fresh(x)"), "{shadow}");
    let mixed = std::fs::read_to_string(dir.path().join("mixed.py")).unwrap();
    assert!(mixed.contains("from lib import fresh"), "{mixed}");
    assert!(
        mixed.contains("from other import old as other_old"),
        "{mixed}"
    );
    assert!(
        mixed.contains("def caller(old):\n    return old(1)"),
        "{mixed}"
    );
    let other_import = std::fs::read_to_string(dir.path().join("other_import.py")).unwrap();
    assert!(
        other_import.contains("from other import old"),
        "{other_import}"
    );
    assert!(other_import.contains("VALUE = old(2)"), "{other_import}");
}

#[test]
fn rename_scopes_python_defaults_decorators_and_shadowed_bodies() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("rename-scope.db");
    write(
        &dir.path().join("lib.py"),
        "def old(x):\n    return x + 1\n",
    );
    write(
        &dir.path().join("defaults.py"),
        "from lib import old\n\ndef caller(old=old(1)):\n    return old\n\ndef local(x=old(2)):\n    old = 3\n    return old\n",
    );
    write(
        &dir.path().join("decorated.py"),
        "from lib import old\n\n@old(1)\ndef wrapped(old):\n    return old(2)\n\n@old(3)\ndef plain():\n    return old(4)\n",
    );
    let (ok, out) = change_root(
        dir.path(),
        state.path(),
        &db,
        json!({"op":"rename","at":"lib.py:1","new":"fresh"}),
    );
    assert!(ok, "{out}");
    let lib = std::fs::read_to_string(dir.path().join("lib.py")).unwrap();
    assert!(lib.contains("def fresh(x):"), "{lib}");
    let defaults = std::fs::read_to_string(dir.path().join("defaults.py")).unwrap();
    assert!(defaults.contains("from lib import fresh"), "{defaults}");
    assert!(
        defaults.contains("def caller(old=fresh(1)):\n    return old"),
        "{defaults}"
    );
    assert!(
        defaults.contains("def local(x=fresh(2)):\n    old = 3\n    return old"),
        "{defaults}"
    );
    let decorated = std::fs::read_to_string(dir.path().join("decorated.py")).unwrap();
    assert!(decorated.contains("from lib import fresh"), "{decorated}");
    assert!(
        decorated.contains("@fresh(1)\ndef wrapped(old):\n    return old(2)"),
        "{decorated}"
    );
    assert!(
        decorated.contains("@fresh(3)\ndef plain():\n    return fresh(4)"),
        "{decorated}"
    );
}

#[test]
fn proof_cache_hashes_gitignored_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("proof-ignore.db");
    write(&dir.path().join("lib.py"), "def alpha():\n    return 1\n");
    write(&dir.path().join(".gitignore"), "ignored.txt\n");
    write(&dir.path().join("ignored.txt"), "v1\n");
    let args = ["proof", "--command", "cat ignored.txt"];
    let (ok, out) = cli_root_env(dir.path(), state.path(), &db, &args, &[]);
    assert!(ok, "{out}");
    assert!(out.contains("proof ok") && out.contains("v1"), "{out}");
    assert!(!out.contains("cached"), "{out}");
    let (ok, out) = cli_root_env(dir.path(), state.path(), &db, &args, &[]);
    assert!(ok, "{out}");
    assert!(out.contains("proof cached ok"), "{out}");
    write(&dir.path().join("ignored.txt"), "v2\n");
    let (ok, out) = cli_root_env(dir.path(), state.path(), &db, &args, &[]);
    assert!(ok, "{out}");
    assert!(out.contains("proof ok") && out.contains("v2"), "{out}");
    assert!(!out.contains("cached"), "{out}");
}

fn finds_code(store: &Store, query: &str, repo: &str) -> bool {
    let opts = FindOpts {
        repo: Some(repo.to_string()),
        ..Default::default()
    };
    query::find(store, query, &opts)
        .unwrap()
        .iter()
        .any(|h| h.repo == repo)
}

#[test]
fn worktree_roots_index_lazily_until_named_or_pointed_at() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    let beta = dir.path().join("beta");
    write(
        &alpha.join("main.py"),
        "def alpha_part(x):\n    return x + 1\n",
    );
    write(
        &beta.join("main.py"),
        "def beta_part(x):\n    return x + 2\n",
    );
    let w1 = alpha.join(".claude/worktrees/w1");
    write(
        &w1.join("work.py"),
        "def worktree_part(x):\n    return x + 2\n",
    );
    let roots = brickyard::store::plain_roots(&[alpha.clone(), beta.clone()]).unwrap();
    assert!(roots.iter().any(|r| r.name == "alpha@w1" && r.lazy));
    let db = state.path().join("ws.db");
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    assert!(finds_code(&store, "alpha part", "alpha"));
    assert!(!finds_code(&store, "worktree part", "alpha@w1"));
    assert!(store.activate_mentions(["alpha@w1"]));
    store.refresh().unwrap();
    assert!(finds_code(&store, "worktree part", "alpha@w1"));
    // A fresh process keeps an already-indexed worktree active.
    let roots = brickyard::store::plain_roots(&[alpha.clone(), beta.clone()]).unwrap();
    let mut again = Store::open_roots(roots, Some(&db)).unwrap();
    again.refresh().unwrap();
    assert!(finds_code(&again, "worktree part", "alpha@w1"));

    // `repo@branch:path` activates by prefix.
    let w2 = alpha.join(".claude/worktrees/w2");
    write(
        &w2.join("work2.py"),
        "def prefix_part(x):\n    return x * 2\n",
    );
    let db2 = state.path().join("prefix.db");
    let roots = brickyard::store::plain_roots(&[alpha.clone(), beta.clone()]).unwrap();
    let mut store = Store::open_roots(roots, Some(&db2)).unwrap();
    store.refresh().unwrap();
    assert!(!finds_code(&store, "prefix part", "alpha@w2"));
    assert!(store.activate_mentions(["alpha@w2:work2.py:1"]));
    store.refresh().unwrap();
    assert!(finds_code(&store, "prefix part", "alpha@w2"));

    // A path inside a dormant worktree activates it on first mention.
    let w3 = alpha.join(".claude/worktrees/w3");
    write(
        &w3.join("work3.py"),
        "def path_part(x):\n    return x - 2\n",
    );
    let db3 = state.path().join("path.db");
    let roots = brickyard::store::plain_roots(&[alpha.clone(), beta.clone()]).unwrap();
    let mut store = Store::open_roots(roots, Some(&db3)).unwrap();
    store.refresh().unwrap();
    assert!(!finds_code(&store, "path part", "alpha@w3"));
    let file = w3.join("work3.py");
    assert!(store.activate_mentions([file.to_string_lossy()]));
    store.refresh().unwrap();
    assert!(finds_code(&store, "path part", "alpha@w3"));

    // A CLI-style `--flag=repo@branch` token activates as well.
    let w4 = alpha.join(".claude/worktrees/w4");
    write(
        &w4.join("work4.py"),
        "def flag_part(x):\n    return x * 3\n",
    );
    let db4 = state.path().join("flag.db");
    let roots = brickyard::store::plain_roots(&[alpha, beta]).unwrap();
    let mut store = Store::open_roots(roots, Some(&db4)).unwrap();
    store.refresh().unwrap();
    assert!(!finds_code(&store, "flag part", "alpha@w4"));
    assert!(store.activate_mentions(["--repo=alpha@w4"]));
    store.refresh().unwrap();
    assert!(finds_code(&store, "flag part", "alpha@w4"));
}

#[test]
fn default_store_path_ignores_lazy_worktree_roots() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("main.py"), "def alpha_part(x):\n    return x\n");
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let before = default_db_roots(&roots);
    assert!(roots.iter().all(|r| !r.lazy));
    write(
        &alpha.join(".claude/worktrees/w1/work.py"),
        "def worktree_part(x):\n    return x\n",
    );
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    assert!(roots.iter().any(|r| r.lazy));
    assert_eq!(default_db_roots(&roots), before);
    let non_lazy: Vec<_> = roots.iter().filter(|r| !r.lazy).cloned().collect();
    assert_eq!(default_db_roots(&roots), default_db_roots(&non_lazy));
    std::fs::remove_dir_all(alpha.join(".claude/worktrees/w1")).unwrap();
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    assert!(roots.iter().all(|r| !r.lazy));
    assert_eq!(default_db_roots(&roots), before);
}

#[test]
fn design_only_lazy_worktree_stays_indexed_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("main.py"), "def alpha_part(x):\n    return x\n");
    write(
        &alpha.join(".claude/worktrees/design/tokens.css"),
        ":root {\n  --brand-live: #7bd9d0;\n}\n",
    );
    let db = state.path().join("design.db");
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    let (hits, _) = design::find(&store, "brand live", None, Some("alpha@design"), None).unwrap();
    assert!(hits.is_empty());
    assert!(store.activate_mentions(["alpha@design"]));
    store.refresh().unwrap();
    let (hits, _) = design::find(&store, "brand live", None, Some("alpha@design"), None).unwrap();
    assert!(
        hits.iter().any(|h| h.name.contains("brand")),
        "hits: {}",
        hits.len()
    );

    // Reopen and refresh without naming the worktree: its persisted design index keeps it active.
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut reopened = Store::open_roots(roots, Some(&db)).unwrap();
    reopened.refresh().unwrap();
    let (hits, _) =
        design::find(&reopened, "brand live", None, Some("alpha@design"), None).unwrap();
    assert!(
        hits.iter().any(|h| h.name.contains("brand")),
        "design-only lazy worktree was pruned on reopen: {} hits",
        hits.len()
    );
    let listed = brickyard::graph::map(&reopened, None).unwrap();
    assert!(listed.contains("repo alpha@design "), "{listed}");
}

#[test]
fn design_take_into_lazy_worktree_stays_indexed_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("main.py"), "def alpha_part(x):\n    return x\n");
    write(
        &alpha.join("tokens.css"),
        ":root {\n  --brand-live: #7bd9d0;\n}\n",
    );
    let w1 = alpha.join(".claude/worktrees/take");
    std::fs::create_dir_all(&w1).unwrap();
    let db = state.path().join("design-take.db");
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    let taken = design::take(&mut store, "--brand-live", "alpha@take", false, None, None).unwrap();
    assert!(taken.contains("wrote: styles/tokens.css"), "{taken}");
    assert!(w1.join("styles/tokens.css").exists());

    // The take row alone marks the worktree active; reopen indexes the CSS even without naming it.
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut reopened = Store::open_roots(roots, Some(&db)).unwrap();
    reopened.refresh().unwrap();
    let (hits, _) = design::find(&reopened, "brand live", None, Some("alpha@take"), None).unwrap();
    assert!(
        hits.iter().any(|h| h.name.contains("brand")),
        "hits: {}",
        hits.len()
    );
    let listed = brickyard::graph::map(&reopened, None).unwrap();
    assert!(listed.contains("repo alpha@take "), "{listed}");
}

#[test]
fn manifest_only_lazy_worktree_stays_listed_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("main.py"), "def alpha_part(x):\n    return x\n");
    write(
        &alpha.join(".claude/worktrees/meta/Cargo.toml"),
        "[workspace]\nmembers = []\n",
    );
    let db = state.path().join("manifest.db");
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    assert!(
        !brickyard::graph::map(&store, None)
            .unwrap()
            .contains("alpha@meta")
    );
    assert!(store.activate_mentions(["alpha@meta"]));
    store.refresh().unwrap();
    let listed = brickyard::graph::map(&store, None).unwrap();
    assert!(listed.contains("repo alpha@meta "), "{listed}");

    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut reopened = Store::open_roots(roots, Some(&db)).unwrap();
    reopened.refresh().unwrap();
    let listed = brickyard::graph::map(&reopened, None).unwrap();
    assert!(
        listed.contains("repo alpha@meta files 0 parts 0 modules 0"),
        "manifest-only lazy worktree was pruned on reopen: {listed}"
    );
}

#[test]
fn design_notes_only_lazy_worktree_stays_listed_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("main.py"), "def alpha_part(x):\n    return x\n");
    write(
        &alpha.join(".claude/worktrees/notes/theme.scss"),
        "// notes only\n",
    );
    let db = state.path().join("design-notes.db");
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    assert!(
        !brickyard::graph::map(&store, None)
            .unwrap()
            .contains("alpha@notes")
    );
    assert!(store.activate_mentions(["alpha@notes"]));
    store.refresh().unwrap();
    let listed = brickyard::graph::map(&store, None).unwrap();
    assert!(listed.contains("repo alpha@notes "), "{listed}");

    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut reopened = Store::open_roots(roots, Some(&db)).unwrap();
    reopened.refresh().unwrap();
    let listed = brickyard::graph::map(&reopened, None).unwrap();
    assert!(
        listed.contains("repo alpha@notes "),
        "design-notes-only lazy worktree was pruned on reopen: {listed}"
    );
}

#[test]
fn graph_repo_list_skips_dormant_lazy_worktrees() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("main.py"), "def alpha_part(x):\n    return x\n");
    write(
        &alpha.join(".claude/worktrees/w1/work.py"),
        "def worktree_part(x):\n    return x\n",
    );
    std::fs::create_dir_all(alpha.join(".claude/worktrees/empty")).unwrap();
    let db = state.path().join("graph.db");
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    let listed = brickyard::graph::map(&store, None).unwrap();
    assert!(!listed.contains("alpha@w1"), "{listed}");
    assert!(!listed.contains("alpha@empty"), "{listed}");
    assert!(listed.contains("repo alpha "), "{listed}");
    assert!(store.activate_mentions(["alpha@w1"]));
    store.refresh().unwrap();
    let listed = brickyard::graph::map(&store, None).unwrap();
    assert!(listed.contains("repo alpha@w1 "), "{listed}");
    assert!(store.activate_mentions(["alpha@empty"]));
    store.refresh().unwrap();
    let listed = brickyard::graph::map(&store, None).unwrap();
    assert!(
        listed.contains("repo alpha@empty files 0 parts 0 modules 0"),
        "{listed}"
    );
}

#[test]
fn cli_repo_equals_and_show_prefix_activate_lazy_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("main.py"), "def alpha_part(x):\n    return x\n");
    write(
        &alpha.join(".claude/worktrees/w1/flag.py"),
        "def flag_part(x):\n    return x * 3\n",
    );
    let db = state.path().join("cli-flag.db");
    let (ok, out) = cli_root_env(
        &alpha,
        state.path(),
        &db,
        &["find", "flag part", "--repo=alpha@w1"],
        &[],
    );
    assert!(ok && out.contains("flag_part"), "{out}");
    let db2 = state.path().join("cli-show.db");
    let (ok, out) = cli_root_env(
        &alpha,
        state.path(),
        &db2,
        &["show", "alpha@w1:flag.py:1"],
        &[],
    );
    assert!(ok && out.contains("def flag_part"), "{out}");
}

#[test]
fn cli_design_verdict_activates_lazy_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("main.py"), "def alpha_part(x):\n    return x\n");
    write(
        &alpha.join(".claude/worktrees/w1/work.py"),
        "def worktree_part(x):\n    return x * 2\n",
    );
    write(
        &alpha.join(".devbox/state/ui-gate/records.jsonl"),
        "{\"id\":\"rec1\",\"repo\":\"alpha@w1\",\"pass\":true,\"judge\":{\"pass\":true},\"at\":\"2020-01-01T00:00:00.000Z\",\"file\":\"/tmp/fixture.png\"}\n",
    );
    let db = state.path().join("design-verdict.db");
    let (ok, out) = cli_root_env(
        &alpha,
        state.path(),
        &db,
        &["design", "verdict", "alpha@w1"],
        &[],
    );
    assert!(ok, "{out}");
    assert!(out.contains("repo alpha@w1: pass=1 fail=0"), "{out}");
    assert!(
        out.contains("shot stale since") && out.contains("alpha@w1:work.py changed"),
        "design verdict did not activate the lazy worktree: {out}"
    );
}

#[test]
fn change_path_in_lazy_worktree_activates_before_execute() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(
        &alpha.join("main.py"),
        "def alpha_part(x):\n    if x > 0:\n        return x\n    return -x\n",
    );
    write(
        &alpha.join(".claude/worktrees/w1/work.py"),
        "def worktree_part(x):\n    return x * 2\n",
    );
    let db = state.path().join("change.db");
    let (ok, out) = change_root(
        &alpha,
        state.path(),
        &db,
        json!({"op":"edit","path":"work.py","old":"return x * 2","new":"return x * 3"}),
    );
    assert!(ok && out.contains("worktree_part"), "{out}");
    assert!(
        std::fs::read_to_string(alpha.join(".claude/worktrees/w1/work.py"))
            .unwrap()
            .contains("return x * 3")
    );
    // Reopen without mentioning the worktree: it must already be indexed with the edited part.
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    assert!(finds_code(&store, "worktree part", "alpha@w1"));
    let shown = query::show(&store, "alpha@w1:work.py:1").unwrap();
    assert!(shown.contains("return x * 3"), "{shown}");
}

#[test]
fn change_at_lazy_worktree_activates_before_execute() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("main.py"), "def alpha_part(x):\n    return x\n");
    write(
        &alpha.join(".claude/worktrees/at/work.py"),
        "def worktree_part(x):\n    return x * 2\n",
    );
    let db = state.path().join("change-at.db");
    let (ok, out) = change_root(
        &alpha,
        state.path(),
        &db,
        json!({
            "op":"replace","at":"alpha@at:work.py:1",
            "source":"def worktree_part(x):\n    return x * 5\n"
        }),
    );
    assert!(ok && out.contains("worktree_part"), "{out}");
    assert!(
        std::fs::read_to_string(alpha.join(".claude/worktrees/at/work.py"))
            .unwrap()
            .contains("return x * 5")
    );
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    assert!(finds_code(&store, "worktree part", "alpha@at"));
}

#[test]
fn explicit_repo_change_does_not_activate_path_selected_lazy_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(
        &alpha.join("main.py"),
        "def alpha_part(x):\n    return x + 1\n",
    );
    write(
        &alpha.join(".claude/worktrees/w1/foo.py"),
        "def shared(x):\n    return x * 2\n",
    );
    let db = state.path().join("change-repo.db");
    let (ok, out) = change_root(
        &alpha,
        state.path(),
        &db,
        json!({
            "op":"add","repo":"alpha","path":"foo.py",
            "source":"def shared(x):\n    return x * 2\n"
        }),
    );
    assert!(ok, "{out}");
    assert!(alpha.join("foo.py").exists());
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    let listed = brickyard::graph::map(&store, None).unwrap();
    assert!(
        !listed.contains("alpha@w1"),
        "explicit repo request activated path-matched worktree: {listed}"
    );
}

#[test]
fn worktree_roots_reject_symlink_escape() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    write(&alpha.join("lib.py"), "def alpha(x):\n    return x + 1\n");
    write(
        &outside.path().join("secret.py"),
        "def escaped_secret():\n    return 42\n",
    );
    write(&alpha.join(".claude/worktrees/real/.keep"), "");
    std::os::unix::fs::symlink(outside.path(), alpha.join(".claude/worktrees/escape")).unwrap();
    let roots = brickyard::store::plain_roots(std::slice::from_ref(&alpha)).unwrap();
    assert!(
        roots
            .iter()
            .all(|r| r.path.canonicalize().unwrap() != outside.path().canonicalize().unwrap()),
        "symlinked worktree became a root: {roots:?}"
    );
    assert!(
        roots.iter().any(|r| r.name.contains("@real")),
        "real worktree root missing: {roots:?}"
    );
    let db = dir.path().join("ws.db");
    let mut store = Store::open_roots(roots, Some(&db)).unwrap();
    store.refresh().unwrap();
    let mut st = store
        .conn
        .prepare("SELECT path FROM files ORDER BY path")
        .unwrap();
    let paths: Vec<String> = st
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(
        paths
            .iter()
            .all(|p| !p.contains("secret.py") && !p.contains("escape")),
        "symlink escape was indexed: {paths:?}"
    );
}
