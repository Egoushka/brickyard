//! `take`: a planted part lands in a second project with its helpers, tests and licence, and builds there.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MIT: &str = "MIT License\n\nCopyright (c) 2000 Example\n\n\
Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated \
documentation files (the \"Software\"), to deal in the Software without restriction, including without limitation \
the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and \
to permit persons to whom the Software is furnished to do so, subject to the following conditions:\n\n\
The above copyright notice and this permission notice shall be included in all copies or substantial portions of \
the Software.\n\nTHE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND.\n";

const GPL: &str = "                    GNU GENERAL PUBLIC LICENSE\n                       Version 3, 29 June 2007\n";

const RUST: &str = r#"const DASH: char = '-';

fn keep(c: char) -> char {
    if c.is_alphanumeric() {
        c.to_ascii_lowercase()
    } else {
        DASH
    }
}

/// Words joined by dashes.
pub fn slugify(title: &str) -> String {
    let mapped: String = title.chars().map(keep).collect();
    let words: Vec<&str> = mapped.split(DASH).filter(|w| !w.is_empty()).collect();
    words.join("-")
}

pub fn unrelated() -> u32 {
    7
}

pub fn greet(name: &str) -> String {
    missing_helper(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_drops_punctuation() {
        assert_eq!(slugify("Hello, World!"), "hello-world");
    }
}
"#;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let done = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
}

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    /// A source repo `kit` holding `files`, committed.
    fn new(files: &[(&str, &str)]) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let kit = dir.path().join("kit");
        for (path, text) in files {
            write(&kit.join(path), text);
        }
        git(&kit, &["init", "-q"]);
        git(&kit, &["add", "-A"]);
        git(&kit, &["commit", "-qm", "one"]);
        Fixture { dir }
    }

    fn rust(licence: Option<&str>) -> Fixture {
        let mut files = vec![
            (
                "Cargo.toml",
                "[package]\nname = \"kit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("src/lib.rs", "pub mod text;\n"),
            ("src/text.rs", RUST),
        ];
        if let Some(text) = licence {
            files.push(("LICENSE", text));
        }
        Fixture::new(&files)
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn take(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .current_dir(self.dir.path())
            .env("XDG_STATE_HOME", self.path("state"))
            .env_remove("BRICKYARD_MANIFEST")
            .arg("--root")
            .arg(self.path("kit"))
            .arg("--db")
            .arg(self.path("kit.db"))
            .arg("take")
            .args(args)
            .arg("--into")
            .arg(self.path("app"))
            .output()
            .unwrap()
    }

    /// The report of a take that must succeed.
    fn taken(&self, args: &[&str]) -> String {
        let done = self.take(args);
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        String::from_utf8(done.stdout).unwrap()
    }

    /// What a take that must fail says.
    fn refused(&self, args: &[&str]) -> String {
        let done = self.take(args);
        assert!(
            !done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stdout)
        );
        String::from_utf8(done.stderr).unwrap()
    }

    /// Every file of the target, relative to it.
    fn app_files(&self) -> Vec<String> {
        fn walk(dir: &Path, top: &Path, out: &mut Vec<String>) {
            let Ok(read) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in read.map(Result::unwrap) {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, top, out);
                } else {
                    let rel = path.strip_prefix(top).unwrap();
                    out.push(rel.to_string_lossy().into_owned());
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.path("app"), &self.path("app"), &mut out);
        out.sort();
        out
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path("app").join(rel)).unwrap()
    }

    fn rust_target(&self) {
        write(
            &self.path("app/Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
        );
        write(&self.path("app/src/lib.rs"), "pub fn app() {}\n");
    }
}

#[test]
fn a_rust_part_lands_with_what_it_needs_and_its_test_passes() {
    let f = Fixture::rust(Some(MIT));
    f.rust_target();

    // The part can be depended on, so a copy has to be asked for.
    let why = f.refused(&["slugify"]);
    assert!(why.contains("--depend or --copy"), "{why}");

    let before = f.app_files();
    let plan = f.taken(&["slugify", "--copy", "--dry-run"]);
    assert!(plan.contains("second copy"), "{plan}");
    assert!(plan.contains("licence MIT"), "{plan}");
    assert!(plan.contains("nothing was written"), "{plan}");
    assert_eq!(f.app_files(), before);

    let done = f.taken(&["slugify", "--copy"]);
    assert!(done.contains("written into"), "{done}");
    assert_eq!(f.read("licences/kit/LICENSE"), MIT);
    let record = f.read("brickyard-origins.toml");
    assert!(record.contains("licence = \"MIT\""), "{record}");
    assert!(record.contains("src/text.rs"), "{record}");

    let built = Command::new(env!("CARGO"))
        .current_dir(f.path("app"))
        .env("CARGO_TARGET_DIR", f.path("target"))
        .args(["test", "--offline"])
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&built.stdout);
    assert!(
        built.status.success(),
        "{out}\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    assert!(out.contains("slug_drops_punctuation ... ok"), "{out}");

    // Taking it again changes nothing.
    let files = f.app_files();
    f.taken(&["slugify", "--copy"]);
    let again: Vec<String> = f
        .app_files()
        .into_iter()
        .filter(|p| p != "Cargo.lock")
        .collect();
    let files: Vec<String> = files.into_iter().filter(|p| p != "Cargo.lock").collect();
    assert_eq!(again, files);
}

#[test]
fn a_name_that_cannot_be_resolved_stops_the_take_unless_allowed() {
    let f = Fixture::rust(Some(MIT));
    let plan = f.taken(&["greet", "--copy", "--dry-run", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&plan).unwrap();
    let unresolved = report["unresolved"].to_string();
    assert!(unresolved.contains("missing_helper"), "{plan}");
    assert!(
        report["refused"].to_string().contains("missing_helper"),
        "{plan}"
    );
    assert_eq!(report["written"], false);
    assert_eq!(report["pieces"][0]["proof"], "not_run");
    assert!(!f.path("app").exists());

    let why = f.refused(&["greet", "--copy"]);
    assert!(why.contains("missing_helper"), "{why}");
    assert!(why.contains("--allow-unresolved"), "{why}");
    assert!(!f.path("app").exists());

    let done = f.taken(&["greet", "--copy", "--allow-unresolved"]);
    assert!(done.contains("unresolved: missing_helper"), "{done}");
    assert!(done.contains("written into"), "{done}");
}

#[test]
fn no_licence_means_no_copy() {
    let f = Fixture::rust(None);
    let why = f.refused(&["slugify", "--copy"]);
    assert!(why.contains("without a licence"), "{why}");
    assert!(!f.path("app").exists());
}

#[test]
fn copyleft_needs_the_flag_and_is_stated() {
    let f = Fixture::rust(Some(GPL));
    let why = f.refused(&["slugify", "--copy"]);
    assert!(why.contains("--allow-copyleft"), "{why}");
    assert!(!f.path("app").exists());
    let done = f.taken(&["slugify", "--copy", "--allow-copyleft"]);
    assert!(done.contains("COPYLEFT"), "{done}");
}

#[test]
fn a_file_take_did_not_write_is_not_overwritten() {
    let f = Fixture::rust(Some(MIT));
    f.rust_target();
    let plan = f.taken(&["slugify", "--copy", "--dry-run", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&plan).unwrap();
    let to = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file[1] == "src/text.rs")
        .and_then(|file| file[0].as_str())
        .unwrap()
        .to_string();
    write(&f.path("app").join(&to), "// mine\n");
    let before = f.app_files();

    let why = f.refused(&["slugify", "--copy"]);
    assert!(why.contains("name clash"), "{why}");
    assert!(why.contains(&to), "{why}");
    assert_eq!(f.read(&to), "// mine\n");
    assert_eq!(f.app_files(), before);
}

#[test]
fn a_python_part_and_its_test_run_in_an_empty_folder() {
    let f = Fixture::new(&[
        ("LICENSE", MIT),
        ("kit/__init__.py", ""),
        (
            "kit/text.py",
            "DASH = \"-\"\n\n\ndef _words(title):\n    return title.lower().split()\n\n\n\
             def slugify(title):\n    return DASH.join(_words(title))\n",
        ),
        (
            "tests/test_text.py",
            "from kit.text import slugify\n\n\ndef test_slugify():\n    assert slugify(\"A  B\") == \"a-b\"\n",
        ),
    ]);
    let done = f.taken(&["slugify"]);
    assert!(done.contains("test: tests/test_text.py"), "{done}");

    // The brought tests, run without a test runner.
    let script = "import pathlib, runpy\n\
                  cases = sorted(pathlib.Path('tests').glob('taken_*/test_*.py'))\n\
                  assert cases\n\
                  for case in cases:\n\
                  \x20   runpy.run_path(str(case.parent / 'conftest.py'))\n\
                  \x20   names = runpy.run_path(str(case))\n\
                  \x20   ran = [f() for n, f in names.items() if n.startswith('test_')]\n\
                  \x20   assert ran\n";
    let run = Command::new("python3")
        .current_dir(f.path("app"))
        .args(["-B", "-c", script])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn a_typescript_part_and_its_test_run_in_an_empty_folder() {
    let f = Fixture::new(&[
        ("LICENSE", MIT),
        (
            "package.json",
            "{\"name\": \"kit\", \"type\": \"module\"}\n",
        ),
        (
            "src/text.ts",
            "const DASH = \"-\";\n\nfunction words(title: string): string[] {\n  \
             return title.toLowerCase().split(\" \");\n}\n\n\
             export function slugify(title: string): string {\n  return words(title).join(DASH);\n}\n",
        ),
        (
            "src/text.test.ts",
            "import { test } from \"node:test\";\nimport assert from \"node:assert\";\n\
             import { slugify } from \"./text.ts\";\n\n\
             test(\"slug\", () => {\n  assert.equal(slugify(\"A B\"), \"a-b\");\n});\n",
        ),
    ]);
    let done = f.taken(&["slugify", "--copy"]);
    assert!(done.contains("test: src/text.test.ts"), "{done}");

    // Node runs TypeScript itself from version 23; older ones only place it.
    let version = Command::new("node").arg("--version").output();
    let major = version.ok().and_then(|v| {
        let text = String::from_utf8(v.stdout).ok()?;
        text.trim_start_matches('v')
            .split('.')
            .next()?
            .parse::<u32>()
            .ok()
    });
    if major.is_none_or(|m| m < 23) {
        return;
    }
    let cases: Vec<String> = f
        .app_files()
        .into_iter()
        .filter(|p| p.ends_with(".test.ts"))
        .collect();
    assert!(!cases.is_empty());
    let run = Command::new("node")
        .current_dir(f.path("app"))
        .arg("--test")
        .args(&cases)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stdout)
    );
}

#[test]
fn a_file_that_does_not_parse_is_not_taken_as_complete() {
    let f = Fixture::new(&[
        ("LICENSE", MIT),
        (
            "Cargo.toml",
            "[package]\nname = \"kit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", "pub mod text;\n"),
        (
            "src/text.rs",
            "pub fn slugify(title: &str) -> String {\n    title.to_string()\n}\n\nfn half( {\n",
        ),
    ]);
    let why = f.refused(&["slugify", "--copy"]);
    assert!(why.contains("does not parse"), "{why}");
    assert!(!f.path("app").exists());
}

#[test]
fn a_permissive_header_does_not_lift_a_copyleft_folder() {
    let source = "// SPDX-License-Identifier: MIT\npub fn seven() -> u32 {\n    7\n}\n";
    let f = Fixture::new(&[("LICENSE", GPL), ("src/seven.rs", source)]);
    let why = f.refused(&["seven", "--copy"]);
    assert!(why.contains("MIT by file header, folder GPL-3.0"), "{why}");
    assert!(why.contains("--allow-copyleft"), "{why}");
    assert!(!f.path("app").exists());
    let done = f.taken(&["seven", "--copy", "--allow-copyleft"]);
    assert!(done.contains("COPYLEFT"), "{done}");
}

#[test]
fn the_answer_names_the_lines_added_to_files_of_the_target() {
    let f = Fixture::rust(Some(MIT));
    f.rust_target();
    let done = f.taken(&["slugify", "--copy", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&done).unwrap();
    assert_eq!(report["edited"][0]["path"], "src/lib.rs", "{done}");
    assert_eq!(
        report["edited"][0]["added"],
        serde_json::json!(["pub mod taken;"]),
        "{done}"
    );
    assert_eq!(
        report["edited"][0]["removed"],
        serde_json::json!([]),
        "{done}"
    );
}

#[test]
fn a_target_file_that_does_not_parse_is_not_edited() {
    let f = Fixture::rust(Some(MIT));
    f.rust_target();
    let before = f.app_files();
    write(&f.path("app/src/lib.rs"), "pub fn app( {\n");
    let why = f.refused(&["slugify", "--copy"]);
    assert!(why.contains("src/lib.rs does not parse"), "{why}");
    assert_eq!(f.app_files(), before);

    write(&f.path("app/src/lib.rs"), "pub fn app() {}\n");
    write(&f.path("app/Cargo.toml"), "[package\n");
    let why = f.refused(&["slugify", "--copy"]);
    assert!(why.contains("Cargo.toml does not parse"), "{why}");
    assert_eq!(f.app_files(), before);
    assert_eq!(f.read("Cargo.toml"), "[package\n");
}

#[cfg(unix)]
#[test]
fn a_linked_folder_in_the_target_is_not_written_through() {
    let f = Fixture::rust(Some(MIT));
    f.rust_target();
    std::fs::create_dir_all(f.path("outside")).unwrap();
    std::os::unix::fs::symlink(f.path("outside"), f.path("app/src/taken")).unwrap();
    let why = f.refused(&["slugify", "--copy"]);
    assert!(why.contains("is a link"), "{why}");
    assert_eq!(std::fs::read_dir(f.path("outside")).unwrap().count(), 0);
    assert!(!f.path("app/brickyard-origins.toml").exists());
    assert!(!f.path("app/licences").exists());
}

/// Index the fixture, then turn one of its files into a link to a file that holds `secret`.
#[cfg(unix)]
fn link_after_indexing(f: &Fixture, file: &str, to: &str) {
    f.taken(&["slugify", "--copy", "--dry-run"]);
    write(
        &f.path("kit").join(to),
        "pub fn token() -> &'static str {\n    \"planted-9f3a\"\n}\n",
    );
    std::fs::remove_file(f.path("kit").join(file)).unwrap();
    std::os::unix::fs::symlink(f.path("kit").join(to), f.path("kit").join(file)).unwrap();
}

/// A link to a secret file, or to a copy of one, is refused before it is read: as a part and as a manifest.
#[cfg(unix)]
#[test]
fn a_link_to_a_secret_is_not_a_source() {
    for (file, to) in [
        ("src/text.rs", ".env"),
        ("src/text.rs", "secrets.json.bak"),
        ("Cargo.toml", ".env"),
    ] {
        let f = Fixture::rust(Some(MIT));
        link_after_indexing(&f, file, to);
        let why = f.refused(&["--no-refresh", "slugify", "--copy"]);
        assert!(why.contains("holding secrets"), "{file} -> {to}: {why}");
        assert!(why.contains(file), "{file} -> {to}: {why}");
        assert!(!why.contains("planted-9f3a"), "{why}");
        assert!(!f.path("app").exists(), "{file} -> {to}");
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_a_secret_is_not_a_target() {
    for file in [
        "src/lib.rs",
        "Cargo.toml",
        "brickyard-origins.toml",
        "src/taken/mod.rs",
    ] {
        let f = Fixture::rust(Some(MIT));
        f.rust_target();
        write(&f.path("app/.env"), "planted-9f3a\n");
        let _ = std::fs::remove_file(f.path("app").join(file));
        std::fs::create_dir_all(f.path("app").join(file).parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(f.path("app/.env"), f.path("app").join(file)).unwrap();
        let before = f.app_files();
        let why = f.refused(&["slugify", "--copy"]);
        assert!(why.contains("holding secrets"), "{file}: {why}");
        assert!(!why.contains("planted-9f3a"), "{why}");
        assert_eq!(f.read(".env"), "planted-9f3a\n", "{file}");
        assert_eq!(f.app_files(), before, "{file}");
    }
}
