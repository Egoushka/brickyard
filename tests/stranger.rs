//! What someone who has only the program meets: a missing setting, a folder it may not read, a filter that can
//! never match, an answer too long to read.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn brickyard(repo: &Path, state: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_brickyard"));
    c.args(args)
        .current_dir(repo)
        .env("XDG_STATE_HOME", state)
        .env_remove("BRICKYARD_MANIFEST");
    c
}

fn said(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn repo(files: &[(&str, String)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

fn one_function() -> tempfile::TempDir {
    repo(&[("app.py", "def parse_date(text):\n    return text\n".into())])
}

#[test]
fn with_no_home_it_says_so_and_writes_nothing_into_the_repo() {
    let dir = one_function();
    let mut c = brickyard(dir.path(), Path::new(""), &["index"]);
    let o = c.env_remove("HOME").output().unwrap();
    assert!(!o.status.success(), "{}", said(&o));
    assert!(said(&o).contains("HOME and XDG_STATE_HOME"), "{}", said(&o));
    let held: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(held, ["app.py"]);
}

fn holds_only_the_app(dir: &Path) {
    let held: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(held, ["app.py"]);
}

/// `references` keeps its clones next to the default stores, so --db does not give it a place.
#[test]
fn with_no_home_references_refuses_even_with_a_database_file() {
    let dir = one_function();
    let other = one_function();
    let elsewhere = tempfile::tempdir().unwrap();
    let db = elsewhere.path().join("index.db");
    let args = [
        "--db",
        db.to_str().unwrap(),
        "references",
        "add",
        other.path().to_str().unwrap(),
    ];
    let mut c = brickyard(dir.path(), Path::new(""), &args);
    let o = c
        .env_remove("HOME")
        .env_remove("BRICKYARD_REFERENCES")
        .output()
        .unwrap();
    assert!(!o.status.success(), "{}", said(&o));
    assert!(said(&o).contains("HOME and XDG_STATE_HOME"), "{}", said(&o));
    holds_only_the_app(dir.path());
}

#[test]
fn with_no_home_doctor_says_so_and_makes_no_folder() {
    let dir = one_function();
    let mut c = brickyard(dir.path(), Path::new(""), &["doctor"]);
    let o = c.env_remove("HOME").output().unwrap();
    assert!(said(&o).contains("HOME and XDG_STATE_HOME"), "{}", said(&o));
    holds_only_the_app(dir.path());
}

/// A hook asks `context` before a write and reads 3 as "not checked".
#[test]
fn with_no_home_context_for_a_task_is_not_checked() {
    let dir = one_function();
    let mut c = brickyard(
        dir.path(),
        Path::new(""),
        &["context", "--task", "parse a date"],
    );
    let o = c.env_remove("HOME").output().unwrap();
    assert_eq!(o.status.code(), Some(3), "{}", said(&o));
    assert!(said(&o).contains("HOME and XDG_STATE_HOME"), "{}", said(&o));
    holds_only_the_app(dir.path());
}

#[test]
fn index_names_a_folder_it_may_not_read() {
    let dir = repo(&[
        ("app.py", "def a():\n    pass\n".into()),
        ("locked/b.py", "def b():\n    pass\n".into()),
    ]);
    let locked = dir.path().join("locked");
    let mode = |m| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if std::fs::read_dir(&locked).is_ok() {
        mode(0o755);
        return; // root reads everything
    }
    let state = tempfile::tempdir().unwrap();
    let o = brickyard(dir.path(), state.path(), &["index"])
        .output()
        .unwrap();
    mode(0o755);
    assert!(
        said(&o).contains("could not be read: locked"),
        "{}",
        said(&o)
    );
}

#[test]
fn an_index_folder_that_cannot_be_made_is_named() {
    let dir = one_function();
    let state = tempfile::tempdir().unwrap();
    let file = state.path().join("taken");
    std::fs::write(&file, "").unwrap();
    let o = brickyard(dir.path(), &file, &["index"]).output().unwrap();
    assert!(!o.status.success());
    assert!(said(&o).contains("taken/brickyard"), "{}", said(&o));
}

#[test]
fn a_filter_nothing_can_match_says_what_is_there() {
    let dir = one_function();
    let state = tempfile::tempdir().unwrap();
    for (flag, wanted, there) in [("--lang", "cobol", "python"), ("--kind", "nope", "fn")] {
        let o = brickyard(dir.path(), state.path(), &["find", "parse", flag, wanted])
            .output()
            .unwrap();
        let said = said(&o);
        assert!(
            said.contains(wanted) && said.contains(&format!("there are: {there}")),
            "{said}"
        );
    }
}

/// Equal scores are kept whole, so a large repo answered with every part up to the square root of its size.
#[test]
fn a_long_find_answer_stops_at_one_page_unless_a_number_is_asked_for() {
    let files: Vec<(String, String)> = (0..100)
        .map(|f| {
            let body = (0..100)
                .map(|i| format!("def load_settings_from_the_configuration_folder_{f:03}_{i:03}(path_of_the_folder, strict):\n    return path_of_the_folder\n"))
                .collect();
            (format!("settings/loader_{f:03}.py"), body)
        })
        .collect();
    let files: Vec<(&str, String)> = files.iter().map(|(p, t)| (p.as_str(), t.clone())).collect();
    let dir = repo(&files);
    let state = tempfile::tempdir().unwrap();
    let ask = |more: &[&str]| {
        let mut args = vec!["find", "load settings"];
        args.extend(more);
        said(&brickyard(dir.path(), state.path(), &args).output().unwrap())
    };
    let short = ask(&[]);
    assert!(short.len() <= 8_200, "{} bytes", short.len());
    assert!(short.contains("more: pass --limit"), "{short}");
    let asked = ask(&["--limit", "90"]);
    assert!(asked.len() > 8_200, "{} bytes", asked.len());
}

#[test]
fn help_leaves_out_the_setting_only_one_command_family_reads() {
    let help = |args: &[&str]| {
        said(
            &Command::new(env!("CARGO_BIN_EXE_brickyard"))
                .args(args)
                .output()
                .unwrap(),
        )
    };
    assert!(!help(&["find", "--help"]).contains("--ledger"));
    assert!(help(&["dups", "--help"]).contains("Print every group"));
}

#[test]
fn a_reader_that_stops_early_ends_the_answer_quietly() {
    let dir = one_function();
    let state = tempfile::tempdir().unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let o = brickyard(dir.path(), state.path(), &["find", "parse date"])
        .stdout(writer)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", said(&o));
    assert!(!said(&o).contains("panicked"), "{}", said(&o));
}

#[test]
fn a_latin_1_name_is_read_whole() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    // "café" and "crème" as Latin-1 bytes, before and inside the part that is shown by its offsets.
    fs::write(
        dir.path().join("old.py"),
        b"def caf\xe9():\n    return 1\n\n\ndef second(cr\xe8me):\n    return caf\xe9()\n",
    )
    .unwrap();
    let ask = |args: &[&str]| {
        let o = brickyard(dir.path(), state.path(), args).output().unwrap();
        assert!(o.status.success(), "{args:?}: {}", said(&o));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let out = ask(&["show", "old.py"]);
    assert!(out.contains("café()"), "{out}");
    let out = ask(&["show", "second"]);
    assert!(
        out.contains("def second(crème):\n    return café()"),
        "{out}"
    );
    let out = ask(&["show", "old.py:6"]);
    assert!(out.contains("return café()"), "{out}");
    let out = ask(&["callers", "café"]);
    assert!(out.contains("second"), "{out}");
    let out = ask(&["text", "crème"]);
    assert!(out.contains("def second(crème):"), "{out}");
}
