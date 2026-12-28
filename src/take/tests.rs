//! A take stopped at every write and rename, by an error or by the process dying, then run again.

use super::write::fault;
use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

const MIT: &str = "Permission is hereby granted, free of charge, to any person obtaining a copy of this software and \
associated documentation files (the \"Software\"), to deal in the Software without restriction, including without \
limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the \
Software. THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND.\n";

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Every folder and file of the target with what it holds.
fn snapshot(top: &Path) -> BTreeMap<String, String> {
    fn walk(dir: &Path, top: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        out.insert(
            dir.strip_prefix(top).unwrap().display().to_string(),
            "/".into(),
        );
        for entry in read.map(Result::unwrap) {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, top, out);
            } else {
                let rel = path.strip_prefix(top).unwrap().display().to_string();
                out.insert(rel, std::fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(top, top, &mut out);
    out
}

#[test]
fn a_take_that_stops_anywhere_can_be_run_again() {
    let dir = tempfile::tempdir().unwrap();
    let kit = dir.path().join("kit");
    put(&kit.join("LICENSE"), MIT);
    put(
        &kit.join("Cargo.toml"),
        "[package]\nname = \"kit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    put(&kit.join("src/lib.rs"), "pub mod loud;\npub mod text;\n");
    put(
        &kit.join("src/text.rs"),
        "pub fn slugify(title: &str) -> String {\n    title.to_lowercase().replace(' ', \"-\")\n}\n",
    );
    put(
        &kit.join("src/loud.rs"),
        "pub fn shout(word: &str) -> String {\n    word.to_uppercase()\n}\n",
    );
    for args in [
        vec!["init", "-q"],
        vec!["add", "-A"],
        vec!["commit", "-qm", "one"],
    ] {
        let done = std::process::Command::new("git")
            .current_dir(&kit)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(&args)
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}");
    }
    let mut store = Store::open(&kit, Some(&dir.path().join("kit.db"))).unwrap();
    store.refresh().unwrap();
    let run = |part: &str, into: &Path| {
        let mut options = Options::into(into);
        options.own = Some(Own::Copy);
        take(Origin::Workspace(&store), &[part.to_string()], &options)
    };
    let app = |into: &Path| {
        put(
            &into.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        put(&into.join("src/lib.rs"), "pub fn app() {}\n");
    };
    // An empty target, a project that is there, and one that already holds an earlier take.
    for (start, part) in [
        ("empty", "slugify"),
        ("project", "slugify"),
        ("again", "shout"),
    ] {
        let set_up = |into: &Path| match start {
            "project" => app(into),
            "again" => {
                app(into);
                run("slugify", into).unwrap();
            }
            _ => {}
        };
        let clean = dir.path().join(start).join("clean/app");
        set_up(&clean);
        run(part, &clean).unwrap();
        let want = snapshot(&clean);
        for kill in [false, true] {
            for n in 0.. {
                let into = dir.path().join(start).join(format!("{kill}-{n}/app"));
                set_up(&into);
                let before = snapshot(&into);
                fault::arm(n, kill);
                let done = catch_unwind(AssertUnwindSafe(|| run(part, &into)));
                if fault::disarm() {
                    // Past the last step: the take ran through.
                    assert!(n > 4, "{start}: only {n} steps");
                    break;
                }
                match done {
                    Ok(Ok(_)) => panic!("{start} {n}: the fault was swallowed"),
                    Ok(Err(e)) => {
                        if format!("{e:#}").contains("nothing was written") {
                            assert_eq!(snapshot(&into), before, "{start} {n}");
                        }
                    }
                    Err(_) => assert!(kill, "{start} {n}"),
                }
                run(part, &into).unwrap_or_else(|e| panic!("{start} {n} {kill}: {e:#}"));
                assert_eq!(snapshot(&into), want, "{start} {n} {kill}");
            }
        }
    }
}
