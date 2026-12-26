//! `check`: what one diff brought in. Each test builds a workspace of real git repos, indexes it, changes one and asks.

use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_brickyard");

const SLUG: &str = "def github_slug(url):
    found = PATTERN.match(url.strip())
    if found is None:
        return None
    return f\"{found[1]}/{found[2]}\"
";

const TOTAL: &str = "def invoice_total(lines, tax_rate):
    subtotal = sum(line.price * line.count for line in lines)
    return round(subtotal * (1 + tax_rate), 2)
";

fn write(p: &Path, text: &str) {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

struct Workspace {
    dir: tempfile::TempDir,
    state: tempfile::TempDir,
    /// The head of `app` as it was indexed.
    base: String,
}

impl Workspace {
    /// `app` and `lib` in the manifest, `emp` under work/, all indexed. `app` holds `files`, `lib` holds the slug
    /// function.
    fn new(files: &[(&str, &str)]) -> Workspace {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let top = dir.path();
        write(
            &top.join("repos.toml"),
            "[[repo]]\nname = \"app\"\npath = \"personal/app\"\nkind = \"personal\"\nstatus = \"active\"\n\
             [[repo]]\nname = \"lib\"\npath = \"personal/lib\"\nkind = \"personal\"\nstatus = \"active\"\n\
             [[repo]]\nname = \"emp\"\npath = \"work/emp\"\nkind = \"work\"\nstatus = \"active\"\n",
        );
        write(&top.join("personal/lib/git_url.py"), SLUG);
        write(&top.join("work/emp/secret.py"), TOTAL);
        for (path, text) in files {
            write(&top.join("personal/app").join(path), text);
        }
        let mut base = String::new();
        for repo in ["personal/app", "personal/lib", "work/emp"] {
            std::fs::create_dir_all(top.join(repo)).unwrap();
            git(&top.join(repo), &["init", "-q", "-b", "main"]);
            let head = commit(&top.join(repo), "base");
            if repo == "personal/app" {
                base = head;
            }
        }
        let ws = Workspace { dir, state, base };
        let out = ws.run(&["index"]);
        assert!(out.status.success(), "{}", err(&out));
        ws
    }

    fn app(&self) -> PathBuf {
        self.dir.path().join("personal/app")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        c.arg("--manifest")
            .arg(self.dir.path().join("repos.toml"))
            .args(args)
            .current_dir(self.dir.path())
            .env("XDG_STATE_HOME", self.state.path())
            // No checker unless a test names one.
            .env("BRICKYARD_AGENT_CHECKS", "/nonexistent/agent-checks");
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// `check --json` of `dir` from `base`, which must have run.
    fn check(&self, dir: &Path, base: &str, more: &[&str]) -> Value {
        let mut args = vec![
            "check",
            "--json",
            "--base",
            base,
            "--dir",
            dir.to_str().unwrap(),
        ];
        args.extend(more);
        let out = self.run(&args);
        assert_eq!(out.status.code(), Some(0), "{}{}", text(&out), err(&out));
        serde_json::from_str(&text(&out)).unwrap()
    }

    /// (id, state) of every finding row kept.
    fn rows(&self) -> Vec<(String, String)> {
        let db = rusqlite::Connection::open(self.dir.path().join(".brickyard/facts.db")).unwrap();
        let mut st = db
            .prepare("SELECT id, state FROM check_findings ORDER BY id")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn err(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn findings(answer: &Value) -> &Vec<Value> {
    answer["findings"].as_array().unwrap()
}

fn said(answer: &Value) -> Vec<String> {
    findings(answer)
        .iter()
        .map(|f| {
            format!(
                "{} {} {} <- {} {}",
                f["kind"].as_str().unwrap(),
                f["path"].as_str().unwrap(),
                f["name"].as_str().unwrap(),
                f["other"]["repo"].as_str().unwrap_or("-"),
                f["other"]["path"].as_str().unwrap_or("-"),
            )
        })
        .collect()
}

#[test]
fn a_diff_that_adds_a_copy_of_an_existing_function_names_both() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    write(&ws.app().join("urls.py"), SLUG);
    commit(&ws.app(), "add urls");

    let answer = ws.check(&ws.app(), &ws.base, &["--head", "HEAD", "--at", "ship"]);

    assert_eq!(
        said(&answer),
        ["copy urls.py github_slug <- lib git_url.py"]
    );
    let f = &findings(&answer)[0];
    assert_eq!(f["lines"], serde_json::json!([1, 5]));
    assert_eq!(f["state"], "shown");
    assert_eq!(f["rule"], "reuse.copy@v1");
    assert_eq!(answer["not_checked"], Value::Null);
    assert_eq!(answer["files"], 1);
    assert_eq!(answer["lines_added"], 5);
    assert!(answer["cpu_ms"].as_u64().is_some());
    assert_eq!(
        ws.rows(),
        [(f["id"].as_str().unwrap().to_string(), "shown".to_string())]
    );
}

#[test]
fn uncommitted_and_untracked_files_of_a_linked_worktree_are_read() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    let tree = ws.dir.path().join("personal/app/.claude/worktrees/w");
    git(
        &ws.app(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/w",
            tree.to_str().unwrap(),
        ],
    );
    write(&tree.join("urls.py"), SLUG);

    let answer = ws.check(&tree, "main", &["--at", "ship"]);

    assert_eq!(
        said(&answer),
        ["copy urls.py github_slug <- lib git_url.py"]
    );
    assert_eq!(answer["repo"], "app");
    assert_eq!(answer["head"], Value::Null);
}

#[test]
fn a_function_moved_or_left_as_it_was_is_no_finding() {
    let ws = Workspace::new(&[
        ("urls.py", SLUG),
        ("main.py", "def start():\n    return 1\n"),
    ]);
    std::fs::rename(ws.app().join("urls.py"), ws.app().join("links.py")).unwrap();
    write(
        &ws.app().join("main.py"),
        &format!("def start():\n    return 2\n\n\n{TOTAL}"),
    );
    commit(&ws.app(), "move");

    let answer = ws.check(&ws.app(), &ws.base, &["--head", "HEAD", "--at", "ship"]);

    // lib holds the same function as the moved one, which is no news.
    assert_eq!(said(&answer), Vec::<String>::new());
}

#[test]
fn a_copy_of_a_function_of_the_same_file_is_named() {
    let ws = Workspace::new(&[("money.py", TOTAL)]);
    let again = TOTAL.replace("invoice_total", "order_total");
    write(&ws.app().join("money.py"), &format!("{TOTAL}\n\n{again}"));

    let answer = ws.check(&ws.app(), &ws.base, &["--at", "ship"]);

    assert_eq!(
        said(&answer),
        ["renamed-copy money.py order_total <- app money.py"]
    );
}

#[test]
fn changing_one_copy_names_the_one_left_as_it_was() {
    let ws = Workspace::new(&[("money.py", TOTAL), ("other/money.py", TOTAL)]);
    write(
        &ws.app().join("money.py"),
        &TOTAL.replace(
            "round(subtotal * (1 + tax_rate), 2)",
            "round(subtotal + subtotal * tax_rate, 2)",
        ),
    );
    commit(&ws.app(), "fix one");

    let answer = ws.check(&ws.app(), &ws.base, &["--head", "HEAD", "--at", "ship"]);

    assert_eq!(
        said(&answer),
        ["untouched-copy money.py invoice_total <- app other/money.py"]
    );
}

#[test]
fn changing_every_copy_names_none() {
    let ws = Workspace::new(&[("money.py", TOTAL), ("other/money.py", TOTAL)]);
    let fixed = TOTAL.replace(
        "round(subtotal * (1 + tax_rate), 2)",
        "round(subtotal + subtotal * tax_rate, 2)",
    );
    write(&ws.app().join("money.py"), &fixed);
    write(&ws.app().join("other/money.py"), &fixed);
    commit(&ws.app(), "fix both");

    let answer = ws.check(&ws.app(), &ws.base, &["--head", "HEAD", "--at", "ship"]);

    assert_eq!(said(&answer), Vec::<String>::new());
}

#[test]
fn a_finding_still_there_at_the_merge_is_ignored_and_one_gone_is_fixed() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    git(&ws.app(), &["switch", "-q", "-c", "feat/a"]);
    write(&ws.app().join("urls.py"), SLUG);
    write(&ws.app().join("money.py"), TOTAL);
    write(&ws.app().join("again.py"), TOTAL);
    commit(&ws.app(), "first try");
    let first = ws.check(&ws.app(), "main", &["--head", "HEAD", "--at", "ship"]);
    assert_eq!(findings(&first).len(), 2, "{first}");

    std::fs::remove_file(ws.app().join("again.py")).unwrap();
    commit(&ws.app(), "one copy taken out");
    git(&ws.app(), &["switch", "-q", "main"]);
    git(&ws.app(), &["merge", "-q", "--squash", "feat/a"]);
    let merged = commit(&ws.app(), "landed");
    let at_merge = ws.check(
        &ws.app(),
        &ws.base,
        &["--head", &merged, "--at", "merge", "--branch", "feat/a"],
    );

    assert_eq!(
        at_merge["closed"],
        serde_json::json!({"fixed": 1, "ignored": 1})
    );
    assert_eq!(
        said(&at_merge),
        ["copy urls.py github_slug <- lib git_url.py"]
    );
    assert_eq!(findings(&at_merge)[0]["state"], "ignored");
    let mut states: Vec<String> = ws.rows().into_iter().map(|r| r.1).collect();
    states.sort();
    assert_eq!(states, ["fixed", "ignored"]);
}

#[test]
fn a_waived_finding_is_said_as_waived() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    write(&ws.app().join("urls.py"), SLUG);
    let first = ws.check(&ws.app(), &ws.base, &["--at", "ship"]);
    let id = findings(&first)[0]["id"].as_str().unwrap().to_string();

    let out = ws.run(&["waive", &id, "--reason", "a second home for now"]);
    assert!(out.status.success(), "{}", err(&out));
    let second = ws.check(&ws.app(), &ws.base, &["--at", "ship"]);

    assert_eq!(findings(&second)[0]["id"], id.as_str());
    assert_eq!(findings(&second)[0]["state"], "waived");
    assert_eq!(ws.rows(), [(id, "waived".to_string())]);
}

#[test]
fn no_record_writes_no_row() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    write(&ws.app().join("urls.py"), SLUG);

    let answer = ws.check(&ws.app(), &ws.base, &["--at", "ship", "--no-record"]);

    assert_eq!(findings(&answer).len(), 1);
    assert!(!ws.dir.path().join(".brickyard/facts.db").exists() || ws.rows().is_empty());
}

#[test]
fn a_folder_that_is_not_indexed_or_is_the_employers_is_not_read() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    let stray = ws.dir.path().join("personal/stray");
    std::fs::create_dir_all(&stray).unwrap();
    git(&stray, &["init", "-q", "-b", "main"]);
    write(&stray.join("a.py"), SLUG);
    commit(&stray, "base");
    let employer = ws.dir.path().join("work/emp");
    write(&employer.join("new.py"), SLUG);
    // git must not be asked anything there: a broken repo would answer with a failure.
    std::fs::write(employer.join(".git/HEAD"), "broken").unwrap();

    for (dir, why) in [(employer, "employer"), (stray, "not indexed")] {
        let out = ws.run(&[
            "check",
            "--json",
            "--at",
            "ship",
            "--base",
            "HEAD",
            "--dir",
            dir.to_str().unwrap(),
        ]);
        assert_eq!(out.status.code(), Some(3), "{}{}", text(&out), err(&out));
        let answer: Value = serde_json::from_str(&text(&out)).unwrap();
        let reason = answer["not_checked"].as_str().unwrap();
        assert!(reason.contains(why), "{reason}");
        assert_eq!(findings(&answer).len(), 0);
    }
}

#[test]
fn an_unknown_revision_is_not_checked() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);

    let out = ws.run(&[
        "check",
        "--json",
        "--at",
        "ship",
        "--base",
        "nothing",
        "--dir",
        ws.app().to_str().unwrap(),
    ]);

    assert_eq!(out.status.code(), Some(3), "{}{}", text(&out), err(&out));
}

#[test]
fn check_reads_the_index_and_does_not_refresh_it() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    // Written after the index: only a refresh would find it.
    write(&ws.dir.path().join("personal/lib/money.py"), TOTAL);
    write(&ws.app().join("money.py"), TOTAL);

    let answer = ws.check(&ws.app(), &ws.base, &["--at", "ship"]);

    assert_eq!(said(&answer), Vec::<String>::new());
}

#[test]
fn weak_tests_are_what_the_checker_says_about_added_lines() {
    let ws = Workspace::new(&[(
        "tests/test_a.py",
        "import time\n\n\ndef test_old():\n    time.sleep(1)\n",
    )]);
    write(
        &ws.app().join("tests/test_a.py"),
        "import time\n\n\ndef test_old():\n    time.sleep(1)\n\n\ndef test_new():\n    time.sleep(2)\n",
    );
    // It names an old line and a new one: only the new one is the diff's.
    let checker = ws.dir.path().join("agent-checks");
    write(
        &checker,
        "#!/bin/sh\ncat <<'END'\n{\"findings\":[],\"warnings\":[\
         {\"rule\":\"sleep-in-test\",\"path\":\"tests/test_a.py\",\"line\":5,\"text\":\"time.sleep(1)\",\"message\":\"old\"},\
         {\"rule\":\"sleep-in-test\",\"path\":\"tests/test_a.py\",\"line\":9,\"text\":\"time.sleep(2)\",\"message\":\"A fixed sleep.\"}]}\nEND\n",
    );
    std::fs::set_permissions(&checker, std::fs::Permissions::from_mode(0o755)).unwrap();

    let out = ws
        .command(&[
            "check",
            "--json",
            "--at",
            "ship",
            "--base",
            &ws.base,
            "--dir",
            ws.app().to_str().unwrap(),
        ])
        .env("BRICKYARD_AGENT_CHECKS", &checker)
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(0), "{}{}", text(&out), err(&out));
    let answer: Value = serde_json::from_str(&text(&out)).unwrap();
    assert_eq!(
        said(&answer),
        ["weak-test tests/test_a.py time.sleep(2) <- - -"]
    );
    assert_eq!(findings(&answer)[0]["rule"], "test.sleep-in-test@v1");
    assert_eq!(findings(&answer)[0]["message"], "A fixed sleep.");
}

#[test]
fn a_missing_checker_is_said_and_the_rest_is_checked() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    write(&ws.app().join("urls.py"), SLUG);

    let answer = ws.check(&ws.app(), &ws.base, &["--at", "ship"]);

    assert_eq!(findings(&answer).len(), 1);
    let unchecked = answer["unchecked"].to_string();
    assert!(unchecked.contains("weak tests"), "{unchecked}");
}

#[test]
fn two_refreshes_and_a_reader_at_once_all_answer() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    for i in 0..60 {
        write(
            &ws.app().join(format!("m{i}.py")),
            &format!("def step_{i}(x):\n    return x + {i}\n"),
        );
    }
    write(&ws.app().join("urls.py"), SLUG);
    let dir = ws.app();
    let check = [
        "check",
        "--json",
        "--at",
        "ship",
        "--base",
        &ws.base,
        "--dir",
        dir.to_str().unwrap(),
    ];
    let running: Vec<_> = [&["index"][..], &["index"][..], &check[..]]
        .into_iter()
        .map(|args| {
            ws.command(args)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();

    for child in running {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}{}", text(&out), err(&out));
    }
}

/// `check --json` of `app` at ship, as it came out.
fn ship(ws: &Workspace) -> Command {
    ws.command(&[
        "check",
        "--json",
        "--at",
        "ship",
        "--base",
        &ws.base,
        "--dir",
        ws.app().to_str().unwrap(),
    ])
}

/// What a run that could not look at the change says: exit 3, JSON, a reason.
fn not_checked(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(3), "{}{}", text(out), err(out));
    let answer: Value = serde_json::from_str(&text(out)).unwrap();
    answer["not_checked"].as_str().unwrap().to_string()
}

fn script(ws: &Workspace, body: &str) -> PathBuf {
    let path = ws.dir.path().join("agent-checks");
    write(&path, body);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn a_manifest_that_cannot_be_read_is_not_checked_and_not_an_error() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    write(&ws.dir.path().join("repos.toml"), "[[repo]\n");

    let why = not_checked(&ship(&ws).output().unwrap());

    assert!(why.contains("repos.toml"), "{why}");
}

#[test]
fn git_failing_part_way_is_not_checked_and_not_an_error() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    write(&ws.app().join("main.py"), "def start():\n    return 2\n");
    // The base is still a commit, but what it held is gone: the diff cannot be made.
    let tree = git(&ws.app(), &["rev-parse", &format!("{}^{{tree}}", ws.base)]);
    let (dir, file) = tree.split_at(2);
    std::fs::remove_file(ws.app().join(".git/objects").join(dir).join(file)).unwrap();

    let why = not_checked(&ship(&ws).output().unwrap());

    assert!(why.contains("git"), "{why}");
}

#[test]
fn findings_are_kept_when_their_rows_cannot_be_written() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    write(&ws.app().join("urls.py"), SLUG);
    let facts = ws.dir.path().join(".brickyard");
    let _ = std::fs::remove_dir_all(&facts);
    write(&facts, "a file where the folder should be");

    let answer = ws.check(&ws.app(), &ws.base, &["--at", "ship"]);

    assert_eq!(findings(&answer).len(), 1);
    let unchecked = answer["unchecked"].to_string();
    assert!(unchecked.contains("no row was kept"), "{unchecked}");
}

#[test]
fn a_checker_that_never_answers_is_killed_and_said() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    write(&ws.app().join("urls.py"), SLUG);
    let pid = ws.dir.path().join("child.pid");
    // It starts a program of its own, which holds the output open too.
    let checker = script(
        &ws,
        &format!(
            "#!/bin/sh\nsleep 60 &\necho $! > '{}'\nwait\n",
            pid.display()
        ),
    );

    let out = ship(&ws)
        .env("BRICKYARD_AGENT_CHECKS", &checker)
        .env("BRICKYARD_AGENT_CHECKS_SECONDS", "5")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let answer: Value = serde_json::from_str(&text(&out)).unwrap();
    assert_eq!(findings(&answer).len(), 1);
    let unchecked = answer["unchecked"].to_string();
    assert!(unchecked.contains("did not answer"), "{unchecked}");
    let child = std::fs::read_to_string(&pid).unwrap();
    let stat = Path::new("/proc").join(child.trim()).join("stat");
    let asked = std::time::Instant::now();
    // Gone, or dead and not yet collected.
    while std::fs::read_to_string(&stat).is_ok_and(|s| !s.contains(") Z ")) {
        assert!(asked.elapsed().as_secs() < 10, "{child} still runs");
        std::thread::yield_now();
    }
}

#[test]
fn a_candidate_that_cannot_be_read_is_said_and_closes_no_row() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    write(&ws.app().join("urls.py"), SLUG);
    let shown = ws.check(&ws.app(), &ws.base, &["--at", "ship"]);
    assert_eq!(findings(&shown).len(), 1);
    let original = ws.dir.path().join("personal/lib/git_url.py");
    std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o000)).unwrap();

    let answer = ws.check(&ws.app(), &ws.base, &["--at", "ship"]);

    let unchecked = answer["unchecked"].to_string();
    assert!(unchecked.contains("urls.py"), "{unchecked}");
    assert!(unchecked.contains("lib:git_url.py"), "{unchecked}");
    assert_eq!(answer["closed"]["fixed"], 0);
    assert_eq!(ws.rows()[0].1, "shown");
}

#[test]
fn a_source_that_is_not_utf8_is_said() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    let wide = |marked: bool| {
        let mut bytes: Vec<u8> = if marked { vec![0xff, 0xfe] } else { Vec::new() };
        bytes.extend(SLUG.encode_utf16().flat_map(u16::to_le_bytes));
        bytes
    };
    std::fs::write(ws.app().join("marked.py"), wide(true)).unwrap();
    std::fs::write(ws.app().join("bare.py"), wide(false)).unwrap();
    std::fs::write(ws.app().join("latin.py"), b"NAME = \"caf\xe9\"\n").unwrap();

    let answer = ws.check(&ws.app(), &ws.base, &["--at", "ship"]);

    let unchecked = answer["unchecked"].to_string();
    for name in ["marked.py", "bare.py", "latin.py"] {
        assert!(unchecked.contains(name), "{name}: {unchecked}");
    }
}

#[test]
fn a_root_named_inside_the_employer_folder_is_never_read() {
    let ws = Workspace::new(&[("main.py", "def start():\n    return 1\n")]);
    let employer = ws.dir.path().join("work/emp");
    let dir = employer.to_str().unwrap();
    let by_root = |args: &[&str]| {
        Command::new(BIN)
            .args(["--root", dir])
            .args(args)
            .current_dir(ws.dir.path())
            .env("XDG_STATE_HOME", ws.state.path())
            .env_remove("BRICKYARD_MANIFEST")
            .output()
            .unwrap()
    };

    let indexed = by_root(&["index"]);
    assert!(!indexed.status.success(), "{}", text(&indexed));
    assert!(
        err(&indexed).contains("employer folder"),
        "{}",
        err(&indexed)
    );
    let why = not_checked(&by_root(&[
        "check", "--json", "--at", "ship", "--base", "HEAD", "--dir", dir,
    ]));
    assert!(why.contains("employer folder"), "{why}");
}
