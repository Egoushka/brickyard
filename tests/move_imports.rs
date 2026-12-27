//! `move` in TypeScript: the imports follow the part, or nothing is written.

use brickyard::change::{Request, run};
use brickyard::store::Store;
use std::path::Path;

fn tree(files: &[(&str, &str)]) -> (tempfile::TempDir, Store) {
    let t = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let abs = t.path().join("r").join(path);
        std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
        std::fs::write(abs, text).unwrap();
    }
    let mut store = Store::open(&t.path().join("r"), Some(&t.path().join("b.db"))).unwrap();
    store.refresh().unwrap();
    (t, store)
}

fn mv(store: &mut Store, at: &str, to: &str) -> (bool, String) {
    let req: Request =
        serde_json::from_value(serde_json::json!({"op": "move", "at": at, "path": to})).unwrap();
    let out = run(store, &req).unwrap();
    (out.ok, out.text)
}

fn read(t: &tempfile::TempDir, path: &str) -> String {
    std::fs::read_to_string(t.path().join("r").join(path)).unwrap()
}

fn untouched(t: &tempfile::TempDir, files: &[(&str, &str)]) {
    for (path, text) in files {
        assert_eq!(&read(t, path), text, "{path} was written");
    }
}

#[test]
fn importers_and_the_source_follow_a_moved_function() {
    let (t, mut s) = tree(&[
        (
            "src/a.ts",
            "import { join } from \"node:path\";\nimport { base } from \"./base.ts\";\n\n// Where it lives.\nexport function home(x: string): string {\n  return join(base, x);\n}\n\nexport const twice = (x: string) => home(home(x));\n",
        ),
        ("src/base.ts", "export const base = \"/b\";\n"),
        (
            "src/use.ts",
            "import { home, twice } from \"./a.ts\";\n\nexport const out = home(twice(\"x\"));\n",
        ),
        ("src/lib/keep.ts", "export {};\n"),
    ]);
    let (ok, text) = mv(&mut s, "src/a.ts:home", "src/lib/home.ts");
    assert!(ok, "{text}");
    let home = read(&t, "src/lib/home.ts");
    assert!(home.contains("from \"node:path\""), "{home}");
    assert!(
        home.contains("import { base } from \"../base.ts\""),
        "{home}"
    );
    assert!(
        home.contains("// Where it lives.\nexport function home"),
        "{home}"
    );
    let a = read(&t, "src/a.ts");
    assert!(a.contains("import { home } from \"./lib/home.ts\""), "{a}");
    assert!(!a.contains("node:path") && !a.contains("base"), "{a}");
    let used = read(&t, "src/use.ts");
    assert!(used.contains("import { twice } from \"./a.ts\""), "{used}");
    assert!(
        used.contains("import { home } from \"./lib/home.ts\""),
        "{used}"
    );
}

#[test]
fn a_constant_moves_and_private_helpers_only_it_uses_go_along() {
    let (t, mut s) = tree(&[
        (
            "a.ts",
            "const PAD = 2;\nconst SHARED = 3;\nexport const WIDTH = PAD * 4;\n\nexport const other = SHARED;\n",
        ),
        (
            "b.ts",
            "import { WIDTH } from \"./a.ts\";\nexport const w = WIDTH;\n",
        ),
    ]);
    let (ok, text) = mv(&mut s, "a.ts:WIDTH", "size.ts");
    assert!(ok, "{text}");
    assert!(text.contains("PAD goes with it"), "{text}");
    let size = read(&t, "size.ts");
    assert!(
        size.contains("const PAD = 2;") && size.contains("export const WIDTH"),
        "{size}"
    );
    assert!(!size.contains("export const PAD"), "{size}");
    let a = read(&t, "a.ts");
    assert!(!a.contains("PAD") && a.contains("const SHARED = 3;"), "{a}");
    assert!(read(&t, "b.ts").contains("from \"./size.ts\""));
}

#[test]
fn a_class_with_methods_moves_whole_and_types_stay_type_imports() {
    let (t, mut s) = tree(&[
        (
            "a.ts",
            "export class Fail extends Error {\n  constructor(m: string) {\n    super(m);\n  }\n  code(): number {\n    return 1;\n  }\n}\nexport interface Row { id: string }\nexport const n = 1;\n",
        ),
        (
            "b.ts",
            "import { Fail, type Row } from \"./a.ts\";\nexport const f = (r: Row) => new Fail(r.id);\n",
        ),
    ]);
    let (ok, text) = mv(&mut s, "a.ts:Fail", "fail.ts");
    assert!(ok, "{text}");
    assert!(read(&t, "fail.ts").contains("code(): number"));
    let (ok, text) = mv(&mut s, "a.ts:Row", "row.ts");
    assert!(ok, "{text}");
    let b = read(&t, "b.ts");
    assert!(b.contains("import { Fail } from \"./fail.ts\""), "{b}");
    assert!(
        b.contains("type") && b.contains("Row") && b.contains("\"./row.ts\""),
        "{b}"
    );
    assert!(!b.contains("\"./a.ts\""), "{b}");
}

#[test]
fn a_barrel_keeps_its_name() {
    let (t, mut s) = tree(&[
        (
            "a.ts",
            "export const one = () => 1;\nexport const two = () => 2;\n",
        ),
        ("index.ts", "export * from \"./a.ts\";\n"),
        ("named.ts", "export { one, two } from \"./a.ts\";\n"),
    ]);
    let (ok, text) = mv(&mut s, "a.ts:one", "one.ts");
    assert!(ok, "{text}");
    let index = read(&t, "index.ts");
    assert!(
        index.contains("export * from \"./a.ts\"")
            && index.contains("export { one } from \"./one.ts\""),
        "{index}"
    );
    let named = read(&t, "named.ts");
    assert!(
        named.contains("export { two } from \"./a.ts\"")
            && named.contains("export { one } from \"./one.ts\""),
        "{named}"
    );
}

fn refused(files: &[(&str, &str)], at: &str, to: &str, why: &str) {
    let (t, mut s) = tree(files);
    let (ok, text) = mv(&mut s, at, to);
    assert!(!ok && text.contains(why), "{text}");
    untouched(&t, files);
    assert!(
        files.iter().any(|(p, _)| *p == to) || !Path::new(&t.path().join("r").join(to)).exists()
    );
}

#[test]
fn an_unsafe_move_writes_nothing() {
    refused(
        &[(
            "a.ts",
            "const K = 1;\nexport const f = () => K;\nexport const g = () => K;\n",
        )],
        "a.ts:f",
        "f.ts",
        "it uses K",
    );
    refused(
        &[(
            "a.ts",
            "export const k = () => 1;\nexport const f = () => k();\nexport const g = () => f();\n",
        )],
        "a.ts:f",
        "f.ts",
        "import each other",
    );
    refused(
        &[
            (
                "a.ts",
                "export const k = () => 1;\nexport const f = () => k();\n",
            ),
            (
                "b.ts",
                "export const x = async () => (await import(\"./a.ts\")).f();\n",
            ),
        ],
        "a.ts:f",
        "f.ts",
        "import each other",
    );
    refused(
        &[
            ("a.ts", "export const f = () => 1;\n"),
            ("f.ts", "const f = 2;\nexport const y = f;\n"),
        ],
        "a.ts:f",
        "f.ts",
        "already",
    );
}

#[test]
fn a_dynamic_import_that_never_names_the_part_does_not_stop_it() {
    let (t, mut s) = tree(&[
        (
            "a.ts",
            "export const f = () => 1;\nexport const g = () => 2;\n",
        ),
        (
            "b.ts",
            "export const x = async () => (await import(\"./a.ts\")).g();\n",
        ),
    ]);
    let (ok, text) = mv(&mut s, "a.ts:f", "f.ts");
    assert!(ok, "{text}");
    assert!(!read(&t, "a.ts").contains("const f "));
}

#[test]
fn whoever_takes_the_whole_module_still_finds_the_name() {
    for user in [
        "export const x = async () => (await import(\"./a.ts\")).f();\n",
        "import * as a from \"./a.ts\";\nexport const x = a.f();\n",
    ] {
        let (t, mut s) = tree(&[
            (
                "a.ts",
                "export const f = () => 1;\nexport const g = () => 2;\n",
            ),
            ("b.ts", user),
        ]);
        let (ok, text) = mv(&mut s, "a.ts:f", "f.ts");
        assert!(ok && text.contains("b.ts takes the whole module"), "{text}");
        let a = read(&t, "a.ts");
        assert!(a.contains("export { f } from \"./f.ts\";"), "{a}");
        assert_eq!(read(&t, "b.ts"), user);
    }
}

#[test]
fn names_from_one_file_arrive_in_one_import() {
    let (t, mut s) = tree(&[
        (
            "a.ts",
            "import type { P, Q } from \"./p.ts\";\n\nexport interface Row { p: P; q: Q }\nexport const n = 1;\n",
        ),
        ("p.ts", "export type P = 1;\nexport type Q = 2;\n"),
    ]);
    let (ok, text) = mv(&mut s, "a.ts:Row", "row.ts");
    assert!(ok, "{text}");
    let row = read(&t, "row.ts");
    assert!(
        row.starts_with("import type { P, Q } from \"./p.ts\";\n\nexport interface Row"),
        "{row}"
    );
}

/// One move, and what the files must and must not say after it.
fn moved(files: &[(&str, &str)], at: &str, to: &str, says: &[(&str, &str)], not: &[(&str, &str)]) {
    let (t, mut s) = tree(files);
    let (ok, text) = mv(&mut s, at, to);
    assert!(ok, "{at} -> {to}: {text}");
    for (path, want) in says {
        let now = read(&t, path);
        assert!(now.contains(want), "{path} lacks {want:?}:\n{now}");
    }
    for (path, bad) in not {
        let now = read(&t, path);
        assert!(!now.contains(bad), "{path} has {bad:?}:\n{now}");
    }
}

const HOME: &str = "export function home() { return 1; }\n";

#[test]
fn an_importer_it_cannot_follow_stops_it() {
    for (path, user, why) in [
        (
            "use.ts",
            "import { home } from \"@/a\";\nexport const x = home();\n",
            "a.ts",
        ),
        (
            "use.ts",
            "import { home } from \"a\";\nexport const x = home();\n",
            "a.ts",
        ),
        (
            "use.ts",
            "import { home } from \"#lib\";\nexport const x = home();\n",
            "a.ts",
        ),
        (
            "u.vue",
            "<script>\nimport { home } from \"./a\";\n</script>\n",
            "u.vue may import it",
        ),
    ] {
        refused(&[("a.ts", HOME), (path, user)], "a.ts:home", "b.ts", why);
    }
}

#[test]
fn a_name_the_move_would_lose_stops_it() {
    refused(
        &[
            (
                "index.ts",
                "export { y } from \"./y\";\nexport * from \"./z\";\n",
            ),
            ("y.ts", "export const y = 1;\n"),
            ("z.ts", "export const z = 1;\n"),
            (
                "a.ts",
                "import { y, z } from \"./index\";\nexport function home() { return y + z; }\n",
            ),
        ],
        "a.ts:home",
        "index.ts",
        "passes y on",
    );
    for source in [
        "import fs = require(\"fs\");\nexport function home() { return fs.readFileSync(\"x\"); }\n",
        "namespace NS { export const v = 1; }\nexport function home() { return NS.v; }\n",
    ] {
        refused(&[("a.ts", source)], "a.ts:home", "b.ts", "does not follow");
    }
    refused(
        &[(
            "a.ts",
            "import data from \"./d.json\" with { type: \"json\" };\nexport const home = () => data;\n",
        )],
        "a.ts:home",
        "b.ts",
        "attributes",
    );
}

#[test]
fn an_assigned_name_stays_with_its_writers() {
    refused(
        &[(
            "a.ts",
            "let cache = 0;\nexport function home() { return cache; }\nexport function reset(o: any) { ({ cache } = o); }\n",
        )],
        "a.ts:home",
        "b.ts",
        "it uses cache",
    );
    let count = "export let count = 0;\nexport function bump() { count++; }\n";
    refused(
        &[("a.ts", count)],
        "a.ts:bump",
        "b.ts",
        "cannot be assigned",
    );
    refused(
        &[("a.ts", count)],
        "a.ts:count",
        "b.ts",
        "cannot be assigned",
    );
}

#[test]
fn a_module_that_is_handed_on_keeps_the_name() {
    for user in [
        "export * as ns from \"./a\";\n",
        "import * as a from \"./a\";\nconst { home } = a;\nexport const x = home();\n",
        "import * as a from \"./a\";\nexport const x = a?.home();\n",
        "import * as a from \"./a\";\nexport const x = a[\"home\"]();\n",
        "import * as a from \"./a\";\nexport const x = Object.values(a);\n",
        "const { home } = require(\"./a\");\nhome();\n",
        "const n = \"a\";\nexport const x = import(`./${n}`);\n",
    ] {
        moved(
            &[("a.ts", HOME), ("u.ts", user)],
            "a.ts:home",
            "b.ts",
            &[("a.ts", "export { home } from \"./b"), ("u.ts", user)],
            &[],
        );
    }
    refused(
        &[(
            "a.js",
            "function home() { return 1; }\nfunction keep() { return home(); }\nmodule.exports = { home, keep };\n",
        )],
        "a.js:home",
        "b.js",
        "module.exports",
    );
}

#[test]
fn a_path_inside_the_part_does_not_go_stale() {
    for body in [
        "export const home = () => require(\"./c\");\n",
        "export const home = (n: string) => import(`./pages/${n}`);\n",
        "export function home(x: import(\"./t\").T) { return x; }\n",
    ] {
        refused(
            &[("lib/a.ts", body)],
            "lib/a.ts:home",
            "b.ts",
            "relative path",
        );
    }
    refused(
        &[(
            "lib/a.ts",
            "const data = require(\"./data.json\");\nexport const home = () => data;\n",
        )],
        "lib/a.ts:home",
        "b.ts",
        "it uses data",
    );
    refused(
        &[(
            "lib/a.ts",
            "export const home = () => new URL(\"./x\", import.meta.url);\n",
        )],
        "lib/a.ts:home",
        "b.ts",
        "place of its own file",
    );
}

#[test]
fn what_runs_while_loading_finds_the_part_above_it() {
    let (t, mut s) = tree(&[
        ("a.ts", "export class Base {}\n"),
        (
            "b.ts",
            "import { Base } from \"./a\";\n\n// A child.\nexport class Child extends Base {}\n",
        ),
    ]);
    let (ok, text) = mv(&mut s, "a.ts:Base", "b.ts");
    assert!(ok, "{text}");
    let b = read(&t, "b.ts");
    assert!(
        b.find("class Base").unwrap() < b.find("// A child.").unwrap(),
        "{b}"
    );
    moved(
        &[
            ("a.ts", "export const SIZE = 1;\n"),
            (
                "b.ts",
                "import { SIZE } from \"./a\";\nfunction twice() { return SIZE * 2; }\nexport const T = twice();\n",
            ),
        ],
        "a.ts:SIZE",
        "b.ts",
        &[("b.ts", "export const SIZE = 1;\n\nfunction twice")],
        &[],
    );
    refused(
        &[
            (
                "a.js",
                "export const z = 1;\nexport function home() {}\nhome();\n",
            ),
            (
                "b.js",
                "import { z } from \"./a.js\";\nexport const w = z + 1;\n",
            ),
        ],
        "a.js:home",
        "b.js",
        "would import each other",
    );
    // The way round may lead through other files.
    refused(
        &[
            (
                "a.ts",
                "export const z = 1;\nexport function home() {}\nhome();\n",
            ),
            (
                "b.ts",
                "import { m } from \"./m.ts\";\nexport const w = m;\n",
            ),
            (
                "m.ts",
                "import { z } from \"./a.ts\";\nexport const m = z;\n",
            ),
        ],
        "a.ts:home",
        "b.ts",
        "would import each other",
    );
}

#[test]
fn a_name_the_destination_has_already_stops_it() {
    let other = ("o.ts", "export const home = 2;\n");
    for dest in [
        "import { home } from \"./o\";\nexport const x = home;\n",
        "export { home } from \"./o\";\n",
    ] {
        refused(
            &[("a.ts", HOME), other, ("b.ts", dest)],
            "a.ts:home",
            "b.ts",
            "another home",
        );
    }
    refused(
        &[
            ("a.ts", "export const load = () => fetch(\"/x\");\n"),
            ("b.ts", "function fetch() {}\nexport const y = fetch;\n"),
        ],
        "a.ts:load",
        "b.ts",
        "global fetch",
    );
    refused(
        &[
            ("a.ts", "export const fetch = () => 1;\n"),
            ("b.ts", "export const y = () => fetch(\"/x\");\n"),
        ],
        "a.ts:fetch",
        "b.ts",
        "global fetch",
    );
}

#[test]
fn new_specifiers_follow_code_and_not_data() {
    moved(
        &[
            (
                "a.js",
                "import data from \"./data.json\";\nimport { y } from \"./y.js\";\nexport function home() { return y; }\nexport const k = () => home() + data;\n",
            ),
            ("y.js", "export const y = 1;\n"),
        ],
        "a.js:home",
        "b.js",
        &[("a.js", "from \"./b.js\""), ("b.js", "from \"./y.js\"")],
        &[],
    );
    moved(
        &[
            ("package.json", "{\"type\": \"module\"}\n"),
            (
                "a.js",
                "export function home() { return 1; }\nexport const k = () => home();\n",
            ),
        ],
        "a.js:home",
        "b.js",
        &[("a.js", "from \"./b.js\"")],
        &[],
    );
}

#[test]
fn the_code_around_it_reads_as_before() {
    refused(
        &[(
            "a.ts",
            "const q = log\nexport function home() {}\n[1, 2].forEach(log)\n",
        )],
        "a.ts:home",
        "b.ts",
        "read as one",
    );
    let part = "import { y } from \"./y\";\nexport const home = () => y;\n";
    let y = ("y.ts", "export const y = 1;\n");
    let client = format!("\"use client\";\n{part}");
    moved(
        &[("a.ts", &client), y, ("b.ts", "\"use client\";\n")],
        "a.ts:home",
        "b.ts",
        &[("b.ts", "\"use client\";\nimport { y }")],
        &[],
    );
    moved(
        &[("a.ts", &client), y],
        "a.ts:home",
        "b.ts",
        &[("b.ts", "\"use client\";\nimport { y }")],
        &[],
    );
    refused(
        &[("a.ts", part), y, ("b.ts", "\"use client\";\n")],
        "a.ts:home",
        "b.ts",
        "directives",
    );
    moved(
        &[("a.ts", part), y, ("b.ts", "#!/usr/bin/env node\n")],
        "a.ts:home",
        "b.ts",
        &[("b.ts", "#!/usr/bin/env node\nimport { y }")],
        &[],
    );
    refused(
        &[(
            "a.ts",
            "const started = register(\"plugin\");\nexport const home = () => started;\n",
        )],
        "a.ts:home",
        "b.ts",
        "it uses started",
    );
    moved(
        &[(
            "a.ts",
            "const server = listen(80);\nexport function home(server: string) { return server; }\n",
        )],
        "a.ts:home",
        "b.ts",
        &[("a.ts", "const server = listen(80);")],
        &[("b.ts", "listen")],
    );
}

#[test]
fn comments_stay_with_what_they_speak_about() {
    moved(
        &[(
            "a.ts",
            "export const keep = 1; // about keep\nexport function home() { return 1; } // about home\nexport const keep2 = 2;\n",
        )],
        "a.ts:home",
        "b.ts",
        &[
            (
                "a.ts",
                "export const keep = 1; // about keep\nexport const keep2 = 2;\n",
            ),
            ("b.ts", "return 1; } // about home\n"),
        ],
        &[("a.ts", "about home")],
    );
    moved(
        &[(
            "a.ts",
            "// @ts-nocheck\nexport const home = 1; // the home\nexport const k = 2;\n",
        )],
        "a.ts:home",
        "b.ts",
        &[("a.ts", "// @ts-nocheck\n"), ("b.ts", "// the home")],
        &[("a.ts", "the home")],
    );
    refused(
        &[
            ("a.ts", "export const home = 1;\nexport const k = 2;\n"),
            (
                "u.ts",
                "import {\n  home, // why home\n  k,\n} from \"./a\";\nexport const x = home + k;\n",
            ),
        ],
        "a.ts:home",
        "b.ts",
        "a comment stands inside",
    );
}

#[test]
fn a_default_import_beside_names_is_rewritten() {
    moved(
        &[
            (
                "a.ts",
                "import React, { useState } from \"./react\";\nexport const home = () => useState();\nexport const k = () => React;\n",
            ),
            (
                "react.ts",
                "export default 1;\nexport const useState = () => 1;\n",
            ),
            (
                "u.ts",
                "import { home, k } from \"./a\";\nexport const x = [home, k];\n",
            ),
        ],
        "a.ts:home",
        "b.ts",
        &[
            ("a.ts", "import React from \"./react\";"),
            ("b.ts", "import { useState } from \"./react\";"),
        ],
        &[],
    );
    moved(
        &[
            ("a.ts", "export default 1;\nexport const home = 1;\n"),
            (
                "u.ts",
                "import d, { home } from \"./a\";\nexport const x = d + home;\n",
            ),
        ],
        "a.ts:home",
        "b.ts",
        &[(
            "u.ts",
            "import d from \"./a\";\nimport { home } from \"./b\";",
        )],
        &[],
    );
    moved(
        &[(
            "a.ts",
            "export const home = 1;\nclass C { home() {} }\nexport const c = new C();\n",
        )],
        "a.ts:home",
        "b.ts",
        &[
            ("b.ts", "export const home = 1;"),
            ("a.ts", "class C { home() {} }"),
        ],
        &[],
    );
}

#[test]
fn line_ends_stay_as_each_file_has_them() {
    let (t, mut s) = tree(&[
        (
            "a.ts",
            "export const home = 1;\r\nexport const k = () => home;\r\n",
        ),
        ("b.ts", "export const z = 1;\n"),
    ]);
    let (ok, text) = mv(&mut s, "a.ts:home", "b.ts");
    assert!(ok, "{text}");
    let a = read(&t, "a.ts");
    assert_eq!(a.matches("\r\n").count(), a.matches('\n').count(), "{a:?}");
    assert!(!read(&t, "b.ts").contains('\r'));
}

#[cfg(unix)]
#[test]
fn a_failed_write_puts_every_file_back() {
    use std::os::unix::fs::PermissionsExt;
    let files = [
        ("a.ts", HOME),
        ("b.ts", "export const z = 1;\n"),
        (
            "u.ts",
            "import { home } from \"./a\";\nexport const x = home();\n",
        ),
    ];
    let (t, mut s) = tree(&files);
    let locked = t.path().join("r/u.ts");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o444)).unwrap();
    // Root writes anywhere, so there is nothing to see.
    if std::fs::OpenOptions::new()
        .write(true)
        .open(&locked)
        .is_ok()
    {
        return;
    }
    let req: Request = serde_json::from_value(
        serde_json::json!({"op": "move", "at": "a.ts:home", "path": "b.ts"}),
    )
    .unwrap();
    let said = match run(&mut s, &req) {
        Ok(out) => {
            assert!(!out.ok, "{}", out.text);
            out.text
        }
        Err(e) => e.to_string(),
    };
    assert!(
        said.contains("u.ts") && said.contains("nothing was changed"),
        "{said}"
    );
    untouched(&t, &files);
}

#[test]
fn names_inside_jsx_braces_are_uses() {
    let util = (
        "util.ts",
        "export const title = \"Hi\";\nexport function save() {}\nexport const fmt = (x: string) => x;\n",
    );
    moved(
        &[
            util,
            (
                "a.tsx",
                "import { title, save } from \"./util\";\n\nexport function Card() {\n  return <button onClick={save}>{title}</button>;\n}\n",
            ),
        ],
        "a.tsx:Card",
        "b.tsx",
        &[("b.tsx", "import { save, title } from \"./util\";")],
        &[],
    );
    moved(
        &[
            util,
            (
                "a.tsx",
                "import { title, fmt } from \"./util\";\nexport const Header = () => <h1>{title}</h1>;\nexport function greet() { return fmt(title); }\n",
            ),
        ],
        "a.tsx:greet",
        "b.ts",
        &[("a.tsx", "import { title } from \"./util\";")],
        &[],
    );
    moved(
        &[(
            "a.tsx",
            "export function save() {}\nexport const B = () => <button onClick={save} />;\n",
        )],
        "a.tsx:save",
        "b.ts",
        &[("a.tsx", "import { save } from \"./b\";")],
        &[],
    );
    moved(
        &[(
            "a.tsx",
            "export {};\nconst columns = [\"a\"];\nexport const T = () => <table data-c={columns} />;\n",
        )],
        "a.tsx:T",
        "b.tsx",
        &[("b.tsx", "const columns = [\"a\"];")],
        &[],
    );
    moved(
        &[
            ("a.ts", HOME),
            (
                "v.tsx",
                "import * as api from \"./a\";\nexport const V = () => <List api={api} />;\n",
            ),
        ],
        "a.ts:home",
        "b.ts",
        &[("a.ts", "export { home } from \"./b\";")],
        &[],
    );
    // An element of that name is not the function.
    moved(
        &[(
            "a.tsx",
            "export function label() {}\nexport const B = () => <label />;\n",
        )],
        "a.tsx:B",
        "b.tsx",
        &[],
        &[("b.tsx", "import")],
    );
}

#[test]
fn a_dynamic_import_handed_on_keeps_the_name() {
    let a = (
        "a.ts",
        "export const f = () => 1;\nexport const g = () => 2;\n",
    );
    for user in [
        "const m = await import(\"./a.ts\");\nconsole.log(Object.values(m));\n",
        "export const x = () => import(\"./a.ts\");\n",
        "import(\"./a.ts\").then((m) => start(m));\n",
    ] {
        moved(
            &[a, ("u.ts", user)],
            "a.ts:f",
            "f.ts",
            &[("a.ts", "export { f } from")],
            &[],
        );
    }
    for user in [
        "const m = await import(\"./a.ts\");\nconsole.log(m.g());\n",
        "const { g } = await import(\"./a.ts\");\ng();\n",
        "import(\"./a.ts\").then((m) => m.g());\n",
        "export const P = lazy(() => import(\"./a.ts\"));\n",
    ] {
        moved(
            &[a, ("u.ts", user)],
            "a.ts:f",
            "f.ts",
            &[],
            &[("a.ts", "f.ts")],
        );
    }
}

#[test]
fn a_script_gets_no_module_syntax() {
    for (path, to, text) in [
        (
            "a.js",
            "b.js",
            "const fs = require(\"node:fs\");\nfunction home() { return 1; }\nconsole.log(home(), typeof fs);\n",
        ),
        (
            "a.cjs",
            "b.cjs",
            "function home() { return 1; }\nconsole.log(home());\n",
        ),
    ] {
        refused(&[(path, text)], &format!("{path}:home"), to, "is a script");
    }
}

#[test]
fn an_alias_counts_unless_it_names_a_package_or_another_file() {
    refused(
        &[
            ("helpers.ts", HOME),
            ("use.ts", "import { home } from \"@utils\";\nhome();\n"),
        ],
        "helpers.ts:home",
        "b.ts",
        "an alias",
    );
    moved(
        &[
            ("package.json", "{\"dependencies\": {\"@x/kit\": \"1\"}}\n"),
            ("a.ts", HOME),
            ("lib/date.ts", "export const home = 2;\n"),
            (
                "u.ts",
                "import { home } from \"@/lib/date\";\nexport const x = home;\n",
            ),
            (
                "v.ts",
                "import { home } from \"@x/kit\";\nexport const x = home;\n",
            ),
        ],
        "a.ts:home",
        "b.ts",
        &[("b.ts", "function home")],
        &[],
    );
}

#[test]
fn a_comment_keeps_its_line() {
    moved(
        &[
            ("a.ts", "export class Base {}\n"),
            (
                "b.ts",
                "import { Base } from \"./a\";\n\n// @ts-expect-error old signature\nlegacy(\"x\");\n\nexport class Child extends Base {}\n",
            ),
        ],
        "a.ts:Base",
        "b.ts",
        &[(
            "b.ts",
            "class Base {}\n\n// @ts-expect-error old signature\nlegacy(\"x\");",
        )],
        &[],
    );
    for end in ["; // eslint-disable-line", " // why"] {
        let user =
            format!("import {{ home, k }} from \"./a\"{end}\nexport const x = home() + k;\n");
        moved(
            &[
                (
                    "a.ts",
                    "export function home() { return 1; }\nexport const k = 2;\n",
                ),
                ("u.ts", &user),
            ],
            "a.ts:home",
            "b.ts",
            &[(
                "u.ts",
                &format!("import {{ k }} from \"./a\"{end}\nimport {{ home }} from \"./b\""),
            )],
            &[],
        );
    }
}

#[test]
fn a_default_and_a_name_from_the_destination_part_ways() {
    moved(
        &[
            (
                "a.ts",
                "import d, { x } from \"./b\";\nexport function home() { return x; }\nexport const keep = () => d + home();\n",
            ),
            ("b.ts", "export default 1;\nexport const x = 2;\n"),
        ],
        "a.ts:home",
        "b.ts",
        &[(
            "a.ts",
            "import d from \"./b\";\nimport { home } from \"./b\";",
        )],
        &[],
    );
}
