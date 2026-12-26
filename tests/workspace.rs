//! B1: one store over many repos, every answer line names its repo.

use std::path::Path;
use std::process::Command;

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A manifest with two active repos and one parked, and an archived repo and a work repo that must stay out.
fn workspace(dir: &Path) {
    write(
        &dir.join("repos.toml"),
        "[[repo]]\nname = \"alpha\"\npath = \"personal/alpha\"\nkind = \"personal\"\nstatus = \"active\"\n\
         [[repo]]\nname = \"beta\"\npath = \"personal/beta\"\nkind = \"infra\"\nstatus = \"active\"\n\
         [[repo]]\nname = \"old\"\npath = \"personal/old\"\nkind = \"personal\"\nstatus = \"archived\"\n\
         [[repo]]\nname = \"idle\"\npath = \"personal/idle\"\nkind = \"personal\"\nstatus = \"parked\"\n\
         [[repo]]\nname = \"employer\"\npath = \"work/employer\"\nkind = \"work\"\nstatus = \"active\"\n",
    );
    write(
        &dir.join("personal/alpha/src/mail.py"),
        "def send_password_reset(user):\n    return user\n",
    );
    write(
        &dir.join("personal/beta/lib/slug.ts"),
        "export function slugifyTitle(t: string) { return t.toLowerCase(); }\n",
    );
    write(
        &dir.join("personal/old/x.py"),
        "def archived_secret_helper():\n    return 1\n",
    );
    write(
        &dir.join("personal/idle/z.py"),
        "def resume_parked_job():\n    return 1\n",
    );
    write(
        &dir.join("work/employer/y.py"),
        "def employer_secret_helper():\n    return 1\n",
    );
}

fn run(dir: &Path, state: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .current_dir(dir)
        .env("XDG_STATE_HOME", state)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8(o.stdout).unwrap();
    // Not part of the answer: how long ago the index was checked.
    out.split_inclusive('\n')
        .filter(|l| !l.starts_with(brickyard::fresh::BEHIND))
        .collect()
}

#[test]
fn manifest_find_names_the_repo_on_every_line_and_skips_archived_and_work() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    workspace(dir.path());
    // No --root: the repos.toml in the current directory is the workspace.
    let a = run(dir.path(), state.path(), &["find", "send password reset"]);
    assert!(a.lines().all(|l| l.starts_with("alpha:")), "{a}");
    assert!(a.contains("send_password_reset"), "{a}");
    let b = run(dir.path(), state.path(), &["find", "slugify title"]);
    assert!(b.starts_with("beta:lib/slug.ts:"), "{b}");
    for hidden in ["archived_secret_helper", "employer_secret_helper"] {
        let c = run(dir.path(), state.path(), &["find", hidden]);
        assert!(c.contains("no match") || !c.contains(hidden), "{c}");
    }
    let only = run(
        dir.path(),
        state.path(),
        &["find", "password slugify", "--repo", "beta", "--limit", "9"],
    );
    assert!(only.lines().all(|l| l.starts_with("beta:")), "{only}");
}

#[test]
fn the_manifests_own_repo_is_indexed_without_any_tree_a_row_names() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    workspace(dir.path());
    let m = dir.path().join("repos.toml");
    let rows = std::fs::read_to_string(&m).unwrap();
    write(
        &m,
        &format!("[workspace]\nremote = \"https://example.test/me/base.git\"\n\n{rows}"),
    );
    write(
        &dir.path().join("bin/tool.py"),
        "def rank_waiting_items(rows):\n    return rows\n",
    );
    let own = run(dir.path(), state.path(), &["find", "rank waiting items"]);
    assert!(own.starts_with("base:bin/tool.py:"), "{own}");
    // an active repo keeps its own name; an archived or employer tree is in no repo, the own one included
    let a = run(dir.path(), state.path(), &["find", "send password reset"]);
    assert!(a.lines().all(|l| l.starts_with("alpha:")), "{a}");
    for hidden in ["archived_secret_helper", "employer_secret_helper"] {
        let c = run(dir.path(), state.path(), &["find", hidden]);
        assert!(c.contains("no match") || !c.contains(hidden), "{c}");
    }
    let map = run(dir.path(), state.path(), &["map"]);
    assert!(map.contains("repo base files 1 "), "{map}");
}

#[test]
fn every_repo_that_is_not_archived_is_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    workspace(dir.path());
    let parked = run(dir.path(), state.path(), &["find", "resume parked job"]);
    assert!(parked.starts_with("idle:z.py:"), "{parked}");
    let map = run(dir.path(), state.path(), &["map"]);
    for name in ["alpha", "beta", "idle"] {
        assert!(map.contains(&format!("repo {name} files 1 ")), "{map}");
    }
    assert!(!map.contains("repo old "), "{map}");
}

#[test]
fn nothing_in_the_employer_folder_is_indexed_whatever_a_row_says() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    workspace(dir.path());
    let m = dir.path().join("repos.toml");
    let rows = std::fs::read_to_string(&m).unwrap();
    // A wrong kind, a path that walks back in, and the manifest's own repo over a folder no row names.
    write(
        &m,
        &format!(
            "[workspace]\nremote = \"https://example.test/me/base.git\"\n\n{rows}\
             [[repo]]\nname = \"wrong\"\npath = \"work/wrong\"\nkind = \"personal\"\nstatus = \"active\"\n\
             [[repo]]\nname = \"around\"\npath = \"personal/../work/around\"\nkind = \"infra\"\nstatus = \"active\"\n"
        ),
    );
    for (folder, name) in [
        ("work/wrong", "wrong_kind_helper"),
        ("work/around", "walked_back_helper"),
        ("work/unlisted", "unlisted_folder_helper"),
    ] {
        write(
            &dir.path().join(folder).join("w.py"),
            &format!("def {name}():\n    return 1\n"),
        );
    }
    let map = run(dir.path(), state.path(), &["map"]);
    assert!(
        !map.contains("repo wrong ") && !map.contains("repo around "),
        "{map}"
    );
    for hidden in [
        "wrong_kind_helper",
        "walked_back_helper",
        "unlisted_folder_helper",
    ] {
        let said = run(dir.path(), state.path(), &["find", hidden]);
        assert!(!said.contains("w.py"), "{said}");
    }
}

#[test]
fn show_takes_the_repo_prefix_and_refreshes_a_changed_repo() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    workspace(dir.path());
    let shown = run(dir.path(), state.path(), &["show", "beta:slugifyTitle"]);
    assert!(shown.starts_with("beta:lib/slug.ts:1-1"), "{shown}");
    assert!(shown.contains("toLowerCase"), "{shown}");
    let by_line = run(dir.path(), state.path(), &["show", "alpha:src/mail.py:1"]);
    assert!(by_line.contains("return user"), "{by_line}");
    write(
        &dir.path().join("personal/alpha/src/new.py"),
        "def brand_new_thing():\n    return 2\n",
    );
    let f = run(dir.path(), state.path(), &["find", "brand new thing"]);
    assert!(f.starts_with("alpha:src/new.py:"), "{f}");
}

#[test]
fn repeated_root_flags_make_a_workspace_and_one_root_stays_per_root() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    workspace(dir.path());
    let (a, b) = (
        dir.path().join("personal/alpha"),
        dir.path().join("personal/beta"),
    );
    let both = run(
        dir.path(),
        state.path(),
        &[
            "--root",
            a.to_str().unwrap(),
            "--root",
            b.to_str().unwrap(),
            "find",
            "slugify title",
        ],
    );
    assert!(both.starts_with("beta:lib/slug.ts:"), "{both}");
    let one = run(
        dir.path(),
        state.path(),
        &["--root", a.to_str().unwrap(), "find", "send password reset"],
    );
    assert!(
        one.starts_with("src/mail.py:"),
        "per-root lines stay bare: {one}"
    );
}

#[test]
fn a_root_nested_in_another_is_indexed_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    workspace(dir.path());
    let outer = dir.path().join("personal");
    let inner = dir.path().join("personal/alpha");
    let out = run(
        dir.path(),
        state.path(),
        &[
            "--root",
            outer.to_str().unwrap(),
            "--root",
            inner.to_str().unwrap(),
            "find",
            "send password reset",
            "--limit",
            "9",
        ],
    );
    let n = out
        .lines()
        .filter(|l| l.contains("send_password_reset"))
        .count();
    assert_eq!(n, 1, "{out}");
}

#[test]
fn lookups_from_a_linked_worktree_read_its_files_without_a_flag() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let state = dir.path().join("state");
    let write = |rel: &str, text: &str| {
        std::fs::create_dir_all(ws.join(rel).parent().unwrap()).unwrap();
        std::fs::write(ws.join(rel), text).unwrap();
    };
    write(
        "repos.toml",
        "[[repo]]\nname = \"alpha\"\npath = \"alpha\"\nkind = \"personal\"\nstatus = \"active\"\n\n[[repo]]\nname = \"boss\"\npath = \"boss\"\nkind = \"work\"\nstatus = \"active\"\n",
    );
    write("alpha/a.py", "def greet():\n    return \"from main\"\n");
    // A linked worktree as git lays it out, of a listed repo and of one that is not.
    for (repo, text) in [("alpha", "from the worktree"), ("boss", "secret")] {
        let tree = format!("{repo}/.claude/worktrees/b");
        let gitdir = ws.join(repo).join(".git/worktrees/b");
        std::fs::create_dir_all(&gitdir).unwrap();
        write(
            &format!("{tree}/.git"),
            &format!("gitdir: {}\n", gitdir.display()),
        );
        write(
            &format!("{tree}/a.py"),
            &format!("def greet():\n    return \"{text}\"\n"),
        );
    }
    let ask = |cwd: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .args(args)
            .current_dir(cwd)
            .env("XDG_STATE_HOME", &state)
            .env_remove("BRICKYARD_MANIFEST")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let tree = ws.join("alpha/.claude/worktrees/b").canonicalize().unwrap();
    for args in [
        &["show", "greet"][..],
        &["show", "alpha:a.py:2"][..],
        &["text", "from"][..],
    ] {
        let out = ask(&tree, args);
        assert!(
            out.starts_with(&format!("root: {} (worktree of alpha)\n", tree.display())),
            "{out}"
        );
        assert!(
            out.contains("from the worktree") && !out.contains("from main"),
            "{out}"
        );
    }
    let absolute = tree.join("a.py");
    let out = ask(&ws, &["show", absolute.to_str().unwrap()]);
    assert!(
        out.starts_with("root: ") && out.contains("def greet"),
        "{out}"
    );
    assert!(ask(&tree, &["callers", "greet"]).starts_with("root: "));
    assert!(ask(&tree, &["map", "alpha"]).contains("a.py"));
    // Outside a worktree, and in one of a repo the workspace does not list, the workspace store answers.
    let main = ask(&ws.join("alpha"), &["show", "greet"]);
    assert!(
        main.contains("from main") && !main.contains("root:"),
        "{main}"
    );
    let boss = ask(&ws.join("boss/.claude/worktrees/b"), &["text", "secret"]);
    assert!(boss.starts_with("no match"), "{boss}");
}

fn git_init(dir: &Path) {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["init", "-q"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// alpha defines `helper_zq`; beta, a git checkout, only uses it, from Rust, Python and a shell script.
fn used_from_another_repo(dir: &Path) {
    workspace(dir);
    write(
        &dir.join("personal/alpha/src/lib.rs"),
        "pub fn helper_zq() {}\n\npub fn lonely_zq() {}\n",
    );
    write(
        &dir.join("personal/beta/src/lib.rs"),
        "use alpha::helper_zq;\n\npub fn caller() {\n    helper_zq();\n}\n",
    );
    write(
        &dir.join("personal/beta/tool.py"),
        "def drive(lib):\n    lib.helper_zq()\n",
    );
    write(
        &dir.join("personal/beta/run.sh"),
        "# helper_zq in a comment\nalpha helper_zq --now\n",
    );
    git_init(&dir.join("personal/beta"));
}

#[test]
fn callers_scans_every_repo_and_every_language_that_mentions_the_name() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    used_from_another_repo(dir.path());
    for cwd in [dir.path().to_path_buf(), dir.path().join("personal/alpha")] {
        let out = run(&cwd, state.path(), &["callers", "helper_zq"]);
        for expected in [
            "[by-name] beta:src/lib.rs:4 caller: helper_zq();",
            "[by-name mention] beta:tool.py:2 drive: lib.helper_zq()",
            "[by-name mention] beta:run.sh:2 top level: alpha helper_zq --now",
        ] {
            assert!(out.contains(expected), "missing {expected:?} in {out}");
        }
        assert!(!out.contains("run.sh:1"), "{out}");
        assert!(!out.contains("no other"), "{out}");
    }
}

#[test]
fn callers_says_no_use_only_of_what_it_searched_and_names_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    used_from_another_repo(dir.path());
    let out = run(dir.path(), state.path(), &["callers", "lonely_zq"]);
    assert!(
        out.contains("no other line calls or uses lonely_zq in what was searched"),
        "{out}"
    );
    assert!(out.contains("searched: "), "{out}");
    assert!(out.contains("ignored files"), "{out}");

    let out = run(
        dir.path(),
        state.path(),
        &["callers", "helper_zq", "--repo", "alpha"],
    );
    assert!(out.contains("searched: alpha only"), "{out}");

    // A repo with its own definition: its lines are counted and named, not silently dropped.
    write(
        &dir.path().join("personal/beta/src/own.rs"),
        "pub fn lonely_zq() {}\n\npub fn here() {\n    lonely_zq();\n}\n",
    );
    let out = run(
        &dir.path().join("personal/alpha"),
        state.path(),
        &["callers", "lonely_zq"],
    );
    assert!(
        out.contains("lonely_zq is also defined in beta")
            && out.contains("1 lines naming it there"),
        "{out}"
    );
    assert!(!out.contains("no other line"), "{out}");
}

#[test]
fn callers_marks_a_file_that_changed_after_it_was_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    used_from_another_repo(dir.path());
    run(dir.path(), state.path(), &["callers", "helper_zq"]);
    write(
        &dir.path().join("personal/alpha/src/lib.rs"),
        "// moved\n// down\npub fn helper_zq() {}\n",
    );
    let out = run(
        dir.path(),
        state.path(),
        &["callers", "helper_zq", "--no-refresh"],
    );
    assert!(
        out.contains("defines alpha:src/lib.rs fn helper_zq: file changed after it was indexed; run a refresh"),
        "{out}"
    );
    // The definition's new line is not listed as a use of itself.
    assert!(!out.contains("alpha:src/lib.rs:3"), "{out}");
}

/// Takes every permission away from a path until dropped, so a failed assert still leaves a removable tempdir.
struct Locked(std::path::PathBuf, std::fs::Permissions);

impl Locked {
    /// None where permissions do not bind (a test run as root).
    fn new(path: std::path::PathBuf) -> Option<Locked> {
        use std::os::unix::fs::PermissionsExt;
        let before = std::fs::metadata(&path).unwrap().permissions();
        let folder = path.is_dir();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let locked = Locked(path, before);
        let readable = match folder {
            true => std::fs::read_dir(&locked.0).is_ok(),
            false => std::fs::read(&locked.0).is_ok(),
        };
        (!readable).then_some(locked)
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, self.1.clone());
    }
}

/// `only_zq` is defined in alpha and used by one file, in `beta/deep/user.rs` (beta is git, the file tracked) or
/// `alpha/deep/user.py` (alpha is a plain directory).
fn one_user(dir: &Path, user: &str, body: &str) {
    workspace(dir);
    write(
        &dir.join("personal/alpha/src/lib.rs"),
        "pub fn only_zq() {}\n",
    );
    write(&dir.join(user), body);
    git_init(&dir.join("personal/beta"));
    let added = Command::new("git")
        .arg("-C")
        .arg(dir.join("personal/beta"))
        .args(["add", "-A"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .status()
        .unwrap();
    assert!(added.success());
}

#[test]
fn a_file_or_folder_that_cannot_be_read_is_named_and_its_repo_not_counted_as_searched() {
    let cases = [
        // The user of the name, its body, what is locked, what the answer must name.
        (
            "personal/beta/deep/user.rs",
            "fn go() {\n    only_zq();\n}\n",
            "personal/beta/deep/user.rs",
            "beta:deep/user.rs",
        ),
        (
            "personal/beta/deep/user.rs",
            "fn go() {\n    only_zq();\n}\n",
            "personal/beta/deep",
            "beta:deep",
        ),
        (
            "personal/beta/deep/user.rs",
            "fn go() {\n    only_zq();\n}\n",
            "personal/beta",
            "beta",
        ),
        (
            "personal/alpha/deep/user.py",
            "def go():\n    only_zq()\n",
            "personal/alpha/deep/user.py",
            "alpha:deep/user.py",
        ),
        (
            "personal/alpha/deep/user.py",
            "def go():\n    only_zq()\n",
            "personal/alpha/deep",
            "alpha:deep",
        ),
    ];
    for (user, body, lock, named) in cases {
        // Locked before the first index, and after it.
        for indexed_first in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = tempfile::tempdir().unwrap();
            one_user(dir.path(), user, body);
            if indexed_first {
                run(dir.path(), state.path(), &["callers", "only_zq"]);
            }
            let Some(_locked) = Locked::new(dir.path().join(lock)) else {
                return;
            };
            let case = format!("{lock} indexed_first={indexed_first}");

            let out = run(dir.path(), state.path(), &["callers", "only_zq"]);
            let missed = out
                .lines()
                .find(|l| l.starts_with("could not be read: "))
                .unwrap_or_else(|| panic!("{case}: no unread line in {out}"));
            assert!(missed.contains(named), "{case}: {out}");
            assert!(!out.contains("in what was searched"), "{case}: {out}");
            assert!(!out.contains("searched: 3 repos"), "{case}: {out}");
            assert!(out.contains("in part"), "{case}: {out}");

            let out = run(dir.path(), state.path(), &["text", "only_zq();"]);
            let missed = out
                .lines()
                .find(|l| l.starts_with("could not be read: "))
                .unwrap_or_else(|| panic!("{case}: text has no unread line in {out}"));
            assert!(missed.contains(named), "{case}: {out}");
        }
    }
}

#[test]
fn a_file_that_vanished_is_not_reported_as_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    one_user(
        dir.path(),
        "personal/beta/deep/user.rs",
        "fn go() {\n    only_zq();\n}\n",
    );
    run(dir.path(), state.path(), &["callers", "only_zq"]);
    // Still listed by git and by the index, gone from disk.
    std::fs::remove_file(dir.path().join("personal/beta/deep/user.rs")).unwrap();
    for args in [
        ["callers", "only_zq", "--no-refresh"],
        ["text", "only_zq();", "--no-refresh"],
    ] {
        let out = run(dir.path(), state.path(), &args);
        assert!(!out.contains("could not be read"), "{out}");
    }
}

/// A file never indexed because it could not be read is not reported as a file that does not exist.
#[test]
fn show_of_a_file_that_cannot_be_read_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    one_user(
        dir.path(),
        "personal/alpha/deep/user.py",
        "def go():\n    only_zq()\n",
    );
    let Some(_locked) = Locked::new(dir.path().join("personal/alpha/deep/user.py")) else {
        return;
    };
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .current_dir(dir.path())
        .env("XDG_STATE_HOME", state.path())
        .args(["show", "deep/user.py"])
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        said.contains("could not be read: alpha:deep/user.py"),
        "{said}"
    );
}

#[test]
fn a_manifest_named_by_a_relative_path_still_leaves_the_employer_folder_out() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let base = dir.path().join("c");
    workspace(&base);
    let m = base.join("repos.toml");
    let rows = std::fs::read_to_string(&m).unwrap();
    write(
        &m,
        &format!("[workspace]\nremote = \"https://example.test/me/base.git\"\n\n{rows}"),
    );
    for manifest in ["c/repos.toml", "c/personal/../repos.toml"] {
        let found = run(
            dir.path(),
            state.path(),
            &["--manifest", manifest, "find", "employer secret helper"],
        );
        assert!(!found.contains("employer_secret_helper"), "{found}");
    }
    // One store, however the manifest is named: what was indexed by one name is found by the other.
    let found = run(
        dir.path(),
        state.path(),
        &[
            "--manifest",
            m.to_str().unwrap(),
            "--no-refresh",
            "find",
            "send password reset",
        ],
    );
    assert!(found.contains("send_password_reset"), "{found}");
}

#[test]
fn a_row_that_holds_the_employer_folder_is_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let base = dir.path().join("c");
    workspace(&base);
    let m = base.join("repos.toml");
    let rows = std::fs::read_to_string(&m).unwrap();
    let holding: String = [("itself", "."), ("empty", ""), ("above", "..")]
        .iter()
        .map(|(name, path)| {
            format!("[[repo]]\nname = \"{name}\"\npath = \"{path}\"\nkind = \"personal\"\nstatus = \"active\"\n")
        })
        .collect();
    write(&m, &format!("{rows}{holding}"));

    let found = run(&base, state.path(), &["find", "employer secret helper"]);
    assert!(!found.contains("employer_secret_helper"), "{found}");
    let map = run(&base, state.path(), &["map"]);
    for name in ["itself", "empty", "above"] {
        assert!(!map.contains(&format!("repo {name} ")), "{map}");
    }
    assert!(map.contains("repo alpha files 1 "), "{map}");
}
