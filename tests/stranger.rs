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

    // A constant's line in a file outline, and a name in a style sheet.
    fs::write(dir.path().join("limits.py"), b"CAF\xc9 = 1\n").unwrap();
    fs::write(
        dir.path().join("style.css"),
        b".bouton-cr\xe9er { color: red; }\n",
    )
    .unwrap();
    let out = ask(&["show", "limits.py"]);
    assert!(out.contains("CAFÉ = 1"), "{out}");
    let out = ask(&["design", "find", "bouton"]);
    assert!(out.contains(".bouton-créer"), "{out}");
}

/// A style name with a letter outside ASCII is one name, in a UTF-8 file as in a Latin-1 one.
#[test]
fn a_style_name_is_not_cut_at_an_accented_letter() {
    let dir = repo(&[]);
    fs::write(
        dir.path().join("style.css"),
        ".bouton-créer { color: var(--côté); }\n.élan { --côté: red; }\n",
    )
    .unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("index.db");
    let db = db.to_str().unwrap();
    for name in ["bouton", "élan"] {
        let o = brickyard(
            dir.path(),
            state.path(),
            &["--db", db, "design", "find", name],
        )
        .output()
        .unwrap();
        assert!(o.status.success(), "{}", said(&o));
    }
    let index = rusqlite::Connection::open(db).unwrap();
    for name in [".bouton-créer", ".élan", "--côté"] {
        let n: i64 = index
            .query_row(
                "SELECT count(*) FROM design_parts WHERE name=?1",
                [name],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "{name}");
    }
}

/// An index written by an older build holds what that build read. The next refresh reads every file again, once,
/// although no file changed, and leaves the records beside the index as they were.
#[test]
fn an_older_builds_index_is_read_again_once_and_keeps_its_records() {
    let twin =
        "def {n}(text):\n    parts = text.split(\",\")\n    return [p.strip() for p in parts]\n";
    let dir = repo(&[
        ("a.py", twin.replace("{n}", "split_a")),
        ("b.py", twin.replace("{n}", "split_b")),
    ]);
    fs::write(
        dir.path().join("old.py"),
        b"def cr\xe9er():\n    return 1\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("style.css"),
        b".bouton-cr\xe9er { color: red; }\n",
    )
    .unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("index.db");
    let run = |args: &[&str]| {
        let all = [&["--db", db.to_str().unwrap()], args].concat();
        brickyard(dir.path(), state.path(), &all).output().unwrap()
    };
    let ask = |args: &[&str]| {
        let o = run(args);
        assert!(o.status.success(), "{args:?}: {}", said(&o));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    // `audit` ends with 1 while a finding is open.
    let findings = || -> Vec<serde_json::Value> {
        serde_json::from_slice(&run(&["audit", "--json"]).stdout).unwrap()
    };

    ask(&["index"]);
    // Style sheets are read by the design commands, not by `index`.
    ask(&["design", "find", "bouton"]);
    let finding = findings()
        .iter()
        .find(|f| f["rule"] == "reuse.duplicate-shape")
        .map(|f| f["id"].as_str().unwrap().to_string())
        .expect("the two twins are a finding");
    ask(&["waive", &finding, "--reason", "kept apart on purpose"]);
    ask(&[
        "claim",
        "split text",
        "--agent",
        "one",
        "--reason",
        "merge the twins",
    ]);
    ask(&["bug", "add", "spaces are lost"]);
    ask(&["group", "create", "one splitter", "--finding", &finding]);
    let records = || {
        [
            ask(&["claims"]),
            ask(&["bug", "list"]),
            ask(&["group", "list"]),
            ask(&["ledger"]),
        ]
    };
    let before = records();

    // What an older build leaves behind: a cut name, and nothing that says which version read the file.
    let index = rusqlite::Connection::open(&db).unwrap();
    for sql in [
        "UPDATE parts SET name='cr', qname='cr' WHERE name='créer'",
        "UPDATE design_parts SET name='.bouton-cr' WHERE name='.bouton-créer'",
    ] {
        assert_eq!(index.execute(sql, []).unwrap(), 1, "{sql}");
    }
    index.execute_batch("DROP TABLE parsed_by").unwrap();
    let count = |sql: &str| -> i64 { index.query_row(sql, [], |r| r.get(0)).unwrap() };

    let out = ask(&["index"]);
    assert!(out.contains("reparsed 3 "), "{out}");
    ask(&["design", "find", "bouton"]);
    assert_eq!(count("SELECT count(*) FROM parts WHERE name='créer'"), 1);
    assert_eq!(count("SELECT count(*) FROM parts WHERE name='cr'"), 0);
    assert_eq!(
        count("SELECT count(*) FROM design_parts WHERE name='.bouton-créer'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM design_parts WHERE name='.bouton-cr'"),
        0
    );

    // A second refresh reads nothing: not the code, and not the style sheet, whose mark it would overwrite.
    index
        .execute("UPDATE design_parts SET doc='left alone'", [])
        .unwrap();
    let out = ask(&["index"]);
    assert!(out.contains("reparsed 0 "), "{out}");
    ask(&["design", "find", "bouton"]);
    assert_eq!(
        count("SELECT count(*) FROM design_parts WHERE doc<>'left alone'"),
        0
    );

    assert_eq!(records(), before);
    let waived = findings();
    let waived = waived.iter().find(|f| f["id"] == finding.as_str()).unwrap();
    assert_eq!(waived["waived"], "kept apart on purpose", "{waived}");
}

#[test]
fn find_says_when_nothing_matches_well() {
    let dir = repo(&[
        (
            "dates.py",
            "def parse_date(text):\n    return text\n".into(),
        ),
        ("names.py", "def slugify(title):\n    return title\n".into()),
    ]);
    let state = tempfile::tempdir().unwrap();
    let ask = |words: &str| {
        let out = brickyard(dir.path(), state.path(), &["find", words])
            .output()
            .unwrap();
        said(&out)
    };
    let fits = ask("parse date");
    assert!(fits.contains("parse_date"), "{fits}");
    assert!(!fits.contains("nothing matches this well"), "{fits}");
    let weak = ask("parse the kubernetes ingress manifest");
    assert!(weak.starts_with("nothing matches this well"), "{weak}");
    assert!(weak.contains("parse_date"), "{weak}");
}
