//! TypeScript and JavaScript placement: each source package becomes `taken/<slug>/` with the same tree. Every
//! specifier that names a file of the source repo is computed again from where both ends landed.

use super::{Bundle, Layout, Origins, Placed, Placement, free_slug};
use crate::closure::{Binding, FileId, ItemId, Kind, Package, Project, dir_of};
use crate::packages;
use crate::parse::Lang;
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};

const EXTENSIONS: [&str; 8] = [
    ".d.ts", ".tsx", ".ts", ".mts", ".cts", ".jsx", ".mjs", ".js",
];

pub(super) fn scaffold(layout: &Layout, wanted: &[Package]) -> String {
    let has = |name: &str| wanted.iter().any(|p| p.name == name);
    let test = if has("vitest") {
        "vitest run"
    } else if has("jest") {
        "jest"
    } else {
        "node --test"
    };
    format!(
        "{{\n  \"name\": \"{}\",\n  \"version\": \"0.1.0\",\n  \"private\": true,\n  \"type\": \"module\",\n  \"scripts\": {{\n    \"test\": \"{test}\"\n  }}\n}}\n",
        layout.crate_name
    )
}

const TSCONFIG: &str = r#"{
  "compilerOptions": {
    "target": "es2022",
    "module": "nodenext",
    "moduleResolution": "nodenext",
    "strict": true,
    "noEmit": true,
    "allowImportingTsExtensions": true,
    "skipLibCheck": true
  },
  "include": ["**/*.ts", "**/*.tsx"]
}
"#;

fn target(project: &Project, slug: &str, base: &str, file: &str, test: bool) -> String {
    let dir = project.package_dir(file, "npm");
    let rel = file
        .strip_prefix(&dir)
        .unwrap_or(file)
        .trim_start_matches('/');
    let rel = rel.strip_prefix("src/").unwrap_or(rel);
    if test {
        let rel = ["tests/", "test/", "__tests__/"]
            .iter()
            .find_map(|p| rel.strip_prefix(p))
            .unwrap_or(rel);
        format!("tests/taken/{slug}/{rel}")
    } else {
        format!("{base}taken/{slug}/{rel}")
    }
}

fn extension(path: &str) -> &str {
    EXTENSIONS
        .iter()
        .find(|e| path.ends_with(*e))
        .copied()
        .unwrap_or("")
}

/// The specifier that reaches `to` from `from`, both inside the target. An existing project keeps its way of
/// writing extensions; a new one names the real file, which is what runs without a build step.
fn specifier(from: &str, to: &str, written: &str, new_project: bool) -> String {
    let from: Vec<&str> = dir_of(from).split('/').filter(|s| !s.is_empty()).collect();
    let to_parts: Vec<&str> = to.split('/').collect();
    let shared = from
        .iter()
        .zip(&to_parts)
        .take_while(|(a, b)| a == b)
        .count()
        .min(to_parts.len() - 1);
    let mut out: Vec<&str> = vec![".."; from.len() - shared];
    if out.is_empty() {
        out.push(".");
    }
    out.extend(&to_parts[shared..]);
    let mut spec = out.join("/");
    if new_project {
        return spec;
    }
    let wanted = extension(written);
    let have = extension(&spec);
    spec.truncate(spec.len() - have.len());
    if wanted.is_empty() {
        if spec.ends_with("/index") && !written.ends_with("index") {
            spec.truncate(spec.len() - "/index".len());
        }
    } else {
        spec.push_str(wanted);
    }
    spec
}

/// One import or re-export for one binding.
fn statement(b: &Binding, spec: &str, types: bool) -> String {
    let as_name = |name: &str| {
        if name == b.local {
            String::new()
        } else {
            format!(" as {}", b.local)
        }
    };
    let export = b.vis.starts_with("export");
    let word = if export { "export" } else { "import" };
    let type_word = if b.type_only { " type" } else { "" };
    let type_name = if types && !b.type_only { "type " } else { "" };
    if export && b.glob {
        return format!("export{type_word} * from \"{spec}\";");
    }
    match b.name.as_deref() {
        None if b.local.is_empty() => format!("import \"{spec}\";"),
        None => format!("{word}{type_word} * as {} from \"{spec}\";", b.local),
        Some("default") if !export => format!("import{type_word} {} from \"{spec}\";", b.local),
        Some(name) if spec.is_empty() => {
            format!(
                "export{type_word} {{ {type_name}{name}{} }};",
                as_name(name)
            )
        }
        Some(name) => format!(
            "{word}{type_word} {{ {type_name}{name}{} }} from \"{spec}\";",
            as_name(name)
        ),
    }
}

/// Whether a name taken from a file is only a type there: run without a build step, such an import must say so.
fn only_type(project: &Project, file: &str, name: &str) -> bool {
    let Some(&Some(f)) = project.by_path.get(file) else {
        return false;
    };
    let mut found = project.sources[f]
        .items
        .iter()
        .filter(|&&i| project.items[i].names.iter().any(|n| n == name))
        .peekable();
    found.peek().is_some() && found.all(|&i| project.items[i].kind == Kind::Trait)
}

/// The item's text with `export` added: a root is called from outside its file.
fn exported(path: &str, text: &str) -> String {
    let lang = Lang::from_path(path).unwrap_or(Lang::TypeScript);
    let Some(tree) = crate::parse::syntax_tree(lang, text.as_bytes()) else {
        return text.to_string();
    };
    let root = tree.root_node();
    let mut cursor = root.walk();
    let Some(declaration) = root
        .named_children(&mut cursor)
        .find(|c| !matches!(c.kind(), "comment" | "decorator"))
    else {
        return text.to_string();
    };
    if declaration.kind() == "export_statement" {
        return text.to_string();
    }
    let at = declaration.start_byte();
    format!("{}export {}", &text[..at], &text[at..])
}

pub(super) fn place(
    layout: &Layout,
    bundles: &mut [Bundle],
    origins: &Origins,
) -> Result<Placement> {
    let mut out = Placement::default();
    let base = if layout.new_project || layout.into.join("src").is_dir() {
        "src/"
    } else {
        ""
    };
    let mut used = BTreeSet::new();
    for bundle in bundles.iter_mut() {
        let sources = bundle.source_files();
        let first = bundle.path(bundle.roots[0]).to_string();
        let dir = bundle.project.package_dir(&first, "npm");
        let name = std::fs::read_to_string(bundle.root_dir.join(&dir).join("package.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|t| t["name"].as_str().map(str::to_string))
            .unwrap_or_else(|| dir.rsplit('/').next().unwrap_or("").to_string());
        let name = name.rsplit('/').next().unwrap_or("");
        let mut slug = free_slug(origins, &bundle.repo, name);
        if !used.insert(slug.clone()) {
            slug = packages::identifier(&format!("{}_{slug}", bundle.repo));
            used.insert(slug.clone());
        }
        out.slug(&bundle.repo, &slug);

        let mut files: BTreeMap<String, String> = BTreeMap::new();
        for file in &sources {
            let taken: Vec<ItemId> = bundle
                .all
                .items
                .iter()
                .copied()
                .filter(|&i| bundle.path(i) == file.as_str())
                .collect();
            let test = crate::graph::is_test(file, "", "")
                || (!taken.is_empty() && taken.iter().all(|&i| bundle.project.items[i].test));
            files.insert(
                file.clone(),
                target(&bundle.project, &slug, base, file, test),
            );
        }

        let ids: BTreeSet<FileId> = bundle
            .all
            .items
            .iter()
            .map(|&i| bundle.project.items[i].file)
            .chain(bundle.all.imports.iter().map(|&(f, _)| f))
            .collect();
        for id in ids {
            let real = bundle.project.sources[id].real_path().to_string();
            let to = files[&real].clone();
            let bindings: Vec<Binding> = bundle
                .all
                .imports
                .iter()
                .filter(|&&(f, _)| f == id)
                .map(|&(_, b)| bundle.project.sources[id].bindings[b].clone())
                .collect();
            let mut imports: Vec<String> = Vec::new();
            for b in &bindings {
                let mut spec = b.module.clone();
                let mut types = false;
                if !spec.is_empty()
                    && let Some(found) =
                        crate::closure::ts::target(&mut bundle.project, &real, &spec)
                {
                    let landed = files
                        .get(&found)
                        .cloned()
                        .unwrap_or_else(|| target(&bundle.project, &slug, base, &found, false));
                    spec = specifier(&to, &landed, &b.module, layout.new_project);
                    types = b
                        .name
                        .as_deref()
                        .is_some_and(|n| only_type(&bundle.project, &found, n));
                }
                let line = statement(b, &spec, types);
                if !imports.contains(&line) {
                    imports.push(line);
                }
            }

            let source = &bundle.project.sources[id];
            let mut items: Vec<ItemId> = bundle
                .all
                .items
                .iter()
                .copied()
                .filter(|&i| bundle.project.items[i].file == id)
                .collect();
            items.sort_by_key(|&i| bundle.project.items[i].start);
            let body: Vec<String> = items
                .iter()
                .map(|&i| {
                    let it = &bundle.project.items[i];
                    let text = &source.text[it.start..it.end];
                    // An `export { name }` clause that came along already exports it.
                    let clause = bindings.iter().any(|b| {
                        b.module.is_empty() && b.name.as_ref().is_some_and(|n| it.names.contains(n))
                    });
                    if bundle.roots.contains(&i) && it.private && !clause {
                        exported(&real, text)
                    } else {
                        text.to_string()
                    }
                })
                .collect();
            let mut text = String::new();
            if !imports.is_empty() {
                text.push_str(&imports.join("\n"));
                text.push_str("\n\n");
            }
            text.push_str(&body.join("\n\n"));
            out.add(&bundle.repo, to, &real, format!("{}\n", text.trim_end()));
        }

        for &root in &bundle.roots {
            let it = &bundle.project.items[root];
            let Some(file) = files.get(bundle.path(root)) else {
                continue;
            };
            out.placed
                .entry(bundle.repo.clone())
                .or_default()
                .push(Placed {
                    name: it.label(),
                    source: bundle.path(root).to_string(),
                    module: file.clone(),
                    file: file.clone(),
                    kind: it.kind.name().to_string(),
                });
        }
    }
    let free = !layout.into.join("tsconfig.json").is_file() || origins.wrote("tsconfig.json");
    if layout.new_project && free {
        let repo = out.owner.values().next().cloned().unwrap_or_default();
        out.add(&repo, "tsconfig.json".into(), "", TSCONFIG.to_string());
    }
    Ok(out)
}
