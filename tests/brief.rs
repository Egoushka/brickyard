//! What a first user sees: a bounded `map`, what is indexed, and what to set before `notify`.

use std::fs;
use std::path::Path;
use std::process::Command;

const GROUPS: usize = 150;

/// `a/` and `b/` hold the same 150 functions under different names: 300 files, 150 groups of same-shape parts.
/// The kind of each of the eight statements spells the group's number, so no two groups share a shape.
fn repo(dir: &Path) {
    for side in ["a", "b"] {
        fs::create_dir_all(dir.join(side)).unwrap();
        for group in 0..GROUPS {
            let body: String = (0..8)
                .map(|bit| {
                    let op = if group >> bit & 1 == 1 { "+=" } else { "=" };
                    format!("    total {op} value\n")
                })
                .collect();
            let source = format!("def {side}_{group}(total, value):\n{body}    return total\n");
            fs::write(dir.join(format!("{side}/f{group:03}.py")), source).unwrap();
        }
    }
}

fn run(dir: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.to_str().unwrap(), "--db"])
        .arg(dir.join(".by.db"))
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(o.stdout).unwrap()
}

fn json(dir: &Path, args: &[&str]) -> Vec<serde_json::Value> {
    serde_json::from_str(&run(dir, args)).unwrap()
}

#[test]
fn a_long_map_shows_folders_and_how_to_go_deeper() {
    let d = tempfile::tempdir().unwrap();
    repo(d.path());
    let first = run(d.path(), &["map"]);
    assert!(first.len() <= 8_000, "{}", first.len());
    assert!(
        first.starts_with("files 300, parts 300, modules "),
        "{first}"
    );
    assert!(first.contains("  a/  files 150, parts 150\n"), "{first}");
    assert!(first.contains("`brickyard map PATH`"), "{first}");
    // A folder whose map fits is printed as before.
    let folder = run(d.path(), &["map", "a"]);
    assert!(folder.contains("  unit a/f149.py  parts 1"), "{folder}");
    let all = run(d.path(), &["map", "--all"]);
    assert!(all.len() > 8_000);
    assert!(all.contains("  unit b/f149.py  parts 1"));
    assert_eq!(json(d.path(), &["map", "--json"])[0]["files"], 300);
    // Pages of the whole listing, each within one page, together the listing itself.
    let store = brickyard::store::Store::open(d.path(), Some(&d.path().join(".by.db"))).unwrap();
    let mut listed = String::new();
    for page in 1.. {
        let text = brickyard::brief::map_page(&store, None, page).unwrap();
        assert!(text.len() <= 8_000, "page {page}: {}", text.len());
        let (body, last) = text.trim_end().rsplit_once('\n').unwrap();
        listed.push_str(body);
        listed.push('\n');
        if !last.contains("more follows") {
            assert!(last.ends_with(", the last"), "{last}");
            break;
        }
    }
    assert_eq!(listed, all);
    assert!(
        brickyard::brief::map_page(&store, None, 10_000)
            .unwrap()
            .contains("there is no such page")
    );
}

#[test]
fn a_reader_that_stops_early_ends_the_listing_quietly() {
    let d = tempfile::tempdir().unwrap();
    repo(d.path());
    let mut child = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", d.path().to_str().unwrap(), "--db"])
        .arg(d.path().join(".by.db"))
        .args(["map", "--all"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}");
    assert!(!said.contains("panicked"), "{said}");
}

/// Run in `dir` with no `--root`: what is indexed is picked as it is for a new user.
fn here(dir: &Path, state: &Path, args: &[&str]) -> (String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .current_dir(dir)
        .env("XDG_STATE_HOME", state)
        .env_remove("BRICKYARD_MANIFEST")
        .args(args)
        .output()
        .unwrap();
    (
        String::from_utf8(o.stdout).unwrap(),
        String::from_utf8(o.stderr).unwrap(),
    )
}

#[test]
fn a_manifest_that_replaces_the_current_repo_is_said() {
    let ws = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    for repo in ["listed", "mine"] {
        fs::create_dir_all(ws.path().join(repo)).unwrap();
        let git = Command::new("git")
            .args(["init", "-q"])
            .arg(ws.path().join(repo))
            .status()
            .unwrap();
        assert!(git.success());
        fs::write(
            ws.path().join(repo).join("a.py"),
            format!("def {repo}_entry():\n    return 1\n"),
        )
        .unwrap();
    }
    fs::write(
        ws.path().join("repos.toml"),
        "[[repo]]\nname = \"listed\"\npath = \"listed\"\nstatus = \"active\"\nkind = \"personal\"\n",
    )
    .unwrap();
    let mine = ws.path().join("mine");
    let (out, err) = here(&mine, state.path(), &["find", "listed entry"]);
    assert!(out.contains("listed_entry"), "{out}");
    assert!(err.contains("mine is NOT indexed"), "{err}");
    let (_, err) = here(&mine, state.path(), &["find", "listed entry"]);
    assert!(!err.contains("NOT indexed"), "said once: {err}");
    let (out, _) = here(&mine, state.path(), &["index"]);
    assert!(out.contains("mine is NOT indexed"), "{out}");
    let (out, _) = here(&mine, state.path(), &["doctor"]);
    assert!(out.contains("this repo NOT among them"), "{out}");
}

#[test]
fn an_index_with_no_code_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("notes.txt"), "no code here\n").unwrap();
    for args in [&["index"][..], &["find", "anything"]] {
        let (out, err) = here(dir.path(), state.path(), args);
        assert!(out.contains("nothing indexed: "), "{args:?}: {out}{err}");
    }
    // Nothing to compare is not a clean result: `dups` refuses.
    let (out, err) = here(dir.path(), state.path(), &["dups"]);
    assert!(err.contains("nothing is indexed in"), "{out}{err}");
    fs::write(dir.path().join("a.py"), "def one():\n    return 1\n").unwrap();
    let (out, _) = here(dir.path(), state.path(), &["find", "zzqqxx"]);
    assert!(out.starts_with("no match"), "{out}");
}

#[test]
fn notify_without_a_command_says_what_to_set() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.py"), "def one():\n    return 1\n").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .args(["--root", dir.path().to_str().unwrap(), "--db"])
        .arg(dir.path().join(".by.db"))
        .env_remove("BRICKYARD_BOARD_CMD")
        .arg("notify")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success(), "{err}");
    assert!(err.contains("Set BRICKYARD_BOARD_CMD"), "{err}");
}
