//! Rust placement: each source package becomes a module under `src/taken/` with the same tree of files, so
//! `self`, `super` and private names keep their meaning; only paths that start at a crate are rewritten.

use super::{Bundle, Layout, Origins, Placed, Placement, free_slug, splice};
use crate::closure::{Binding, FileId, ItemId, Kind};
use crate::packages;
use crate::parse::Lang;
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn scaffold(layout: &Layout, bundles: &[Bundle]) -> String {
    let edition = bundles.iter().filter_map(edition).max();
    format!(
        "[package]\nname = \"{}\"\nversion = \"0.1.0\"\nedition = \"{}\"\n\n[dependencies]\n\n[workspace]\n",
        layout.crate_name,
        edition.unwrap_or_else(|| "2021".into())
    )
}

/// The edition of the first part's package, inherited from its workspace when it says so.
fn edition(bundle: &Bundle) -> Option<String> {
    let dir = bundle
        .project
        .package_dir(bundle.path(*bundle.roots.first()?), "cargo");
    let read = |dir: &str| -> Option<toml::Table> {
        std::fs::read_to_string(bundle.root_dir.join(dir).join("Cargo.toml"))
            .ok()?
            .parse()
            .ok()
    };
    let own = read(&dir)?;
    match own.get("package")?.get("edition") {
        Some(toml::Value::String(e)) => Some(e.clone()),
        Some(_) => read("")?
            .get("workspace")?
            .get("package")?
            .get("edition")?
            .as_str()
            .map(str::to_string),
        None => None,
    }
}

/// Where one source package goes.
struct Crate {
    slug: String,
    /// Both `lib.rs` and `main.rs` give items, so the second needs a module of its own.
    has_lib: bool,
}

struct Target {
    path: String,
    /// Module segments below `taken/<slug>`; None for an integration test, which is its own crate.
    module: Option<Vec<String>>,
}

fn target(krate: &Crate, rel: &str) -> Target {
    let slug = &krate.slug;
    let stem = rel.strip_suffix(".rs").unwrap_or(rel);
    if let Some(test) = stem.strip_prefix("tests/") {
        let mut segments: Vec<&str> = test.split('/').collect();
        let path = if segments.first() == Some(&"common") {
            segments.remove(0);
            let rest = segments.join("/");
            if rest.is_empty() || rest == "mod" {
                format!("tests/{slug}_common/mod.rs")
            } else {
                format!("tests/{slug}_common/{rest}.rs")
            }
        } else {
            format!("tests/{slug}_{}.rs", segments.join("/"))
        };
        return Target { path, module: None };
    }
    let inner = stem.strip_prefix("src/").unwrap_or(stem);
    let mut segments: Vec<String> = inner.split('/').map(module_name).collect();
    let was_mod = segments.last().is_some_and(|s| s == "mod");
    if was_mod {
        segments.pop();
    }
    if segments == ["lib"] || (segments == ["main"] && !krate.has_lib) {
        segments.clear();
    } else if segments == ["main"] {
        segments = vec!["main_rs".into()];
    }
    let path = if segments.is_empty() {
        format!("src/taken/{slug}/mod.rs")
    } else if was_mod {
        format!("src/taken/{slug}/{}/mod.rs", segments.join("/"))
    } else {
        format!("src/taken/{slug}/{}.rs", segments.join("/"))
    };
    Target {
        path,
        module: Some(segments),
    }
}

/// A module file being written.
#[derive(Default)]
struct Out {
    from: String,
    repo: String,
    uses: BTreeSet<String>,
    /// `macro_rules!` come first: they are visible only below their definition.
    macros: String,
    items: String,
    tests: String,
}

/// How paths inside one source file are rewritten.
struct Rewrite<'a> {
    /// `crate` as written in the source, when it must change; None inside an integration test.
    own: Option<String>,
    /// Other crates of the source repo, and the source crate itself by name, to their new path.
    siblings: &'a BTreeMap<String, String>,
}

impl Rewrite<'_> {
    fn binding(&self, b: &Binding) -> String {
        let mut path: Vec<String> = b
            .module
            .split("::")
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        path.extend(b.name.clone());
        let head = path.first().cloned().unwrap_or_default();
        let new = match head.as_str() {
            "crate" => self.own.as_deref(),
            _ => self.siblings.get(&head).map(String::as_str),
        };
        if let Some(new) = new {
            path.splice(0..1, new.split("::").map(str::to_string));
        }
        let mut out = String::new();
        if !b.attrs.is_empty() {
            out.push_str(b.attrs.trim_end());
            out.push('\n');
        }
        out.push_str(&b.vis);
        out.push_str("use ");
        out.push_str(&path.join("::"));
        if b.glob {
            out.push_str("::*");
        } else if path.last() != Some(&b.local) {
            out.push_str(" as ");
            out.push_str(&b.local);
        }
        out.push(';');
        out
    }
}

/// The declaration with `pub`: a root is called from outside the module it sits in.
fn public(text: &str) -> String {
    let Some(tree) = crate::parse::syntax_tree(Lang::Rust, text.as_bytes()) else {
        return text.to_string();
    };
    let root = tree.root_node();
    let mut cursor = root.walk();
    let declaration = root.named_children(&mut cursor).find(|c| {
        matches!(
            c.kind(),
            "function_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "type_item"
                | "trait_item"
                | "const_item"
                | "static_item"
                | "mod_item"
                | "function_signature_item"
        )
    });
    let Some(declaration) = declaration else {
        return text.to_string();
    };
    let mut cursor = declaration.walk();
    let visibility = declaration
        .children(&mut cursor)
        .find(|c| c.kind() == "visibility_modifier");
    let (from, to) = visibility.map_or((declaration.start_byte(), declaration.start_byte()), |v| {
        (v.start_byte(), v.end_byte())
    });
    let space = if from == to { " " } else { "" };
    format!("{}pub{space}{}", &text[..from], &text[to..])
}

fn ident_at(text: &str, at: usize, name: &str) -> bool {
    text[at..]
        .strip_prefix(name)
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// The text of one item with its crate paths rewritten.
fn item_text(
    bundle: &Bundle,
    item: ItemId,
    rewrite: &Rewrite,
    siblings_at: &[(usize, &String)],
) -> String {
    let it = &bundle.project.items[item];
    let text = &bundle.project.sources[it.file].text;
    let mut edits = Vec::new();
    if let Some(own) = &rewrite.own {
        edits.extend(it.crate_tokens.iter().map(|&at| (at, 5, own.clone())));
    }
    let mut sibling = |at: usize, name: &str| {
        if let Some(new) = rewrite.siblings.get(name)
            && ident_at(text, at, name)
        {
            // `::name::x` loses its leading `::` with the name.
            let lead = if text[..at].ends_with("::")
                && !text[..at - 2].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '>')
            {
                2
            } else {
                0
            };
            edits.push((at - lead, name.len() + lead, new.clone()));
        }
    };
    for &(at, name) in siblings_at {
        sibling(at, name);
    }
    for b in &it.uses {
        let head = b
            .module
            .split("::")
            .find(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| b.name.clone())
            .unwrap_or_default();
        if rewrite.siblings.contains_key(&head)
            && let Some(found) = text.get(b.span.0..b.span.1).and_then(|s| s.find(&head))
        {
            sibling(b.span.0 + found, &head);
        }
    }
    splice(text, it.start, it.end, &edits)
}

pub(super) fn place(
    layout: &Layout,
    bundles: &mut [Bundle],
    origins: &Origins,
) -> Result<Placement> {
    let mut out = Placement::default();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut files: BTreeMap<String, Out> = BTreeMap::new();
    // Module path below `taken` of each file, and whether it holds macros.
    let mut modules: BTreeMap<Vec<String>, (String, bool)> = BTreeMap::new();
    let has_library =
        layout.into.join("src/lib.rs").is_file() || !layout.into.join("src/main.rs").is_file();
    let mut features = BTreeSet::new();

    for bundle in bundles.iter_mut() {
        let sources = bundle.source_files();
        let mut crates: BTreeMap<String, Crate> = BTreeMap::new();
        for file in &sources {
            let dir = bundle.project.package_dir(file, "cargo");
            if crates.contains_key(&dir) {
                continue;
            }
            let name = packages::crate_name(&bundle.root_dir.join(&dir)).unwrap_or_default();
            let mut slug = free_slug(origins, &bundle.repo, &name);
            if used.contains(&slug) {
                slug = packages::identifier(&format!("{}_{slug}", bundle.repo));
            }
            used.insert(slug.clone());
            out.slug(&bundle.repo, &slug);
            let has_lib = sources.contains(&join(&dir, "src/lib.rs"));
            crates.insert(dir, Crate { slug, has_lib });
        }
        let named: Vec<(String, String)> = bundle
            .project
            .modules
            .iter()
            .filter(|(dir, _, kind)| kind == "cargo" && crates.contains_key(dir))
            .map(|(dir, name, _)| (name.replace('-', "_"), crates[dir].slug.clone()))
            .collect();

        let mut ids: BTreeSet<FileId> = bundle
            .all
            .items
            .iter()
            .map(|&i| bundle.project.items[i].file)
            .collect();
        ids.extend(bundle.all.imports.iter().map(|&(f, _)| f));
        for id in ids {
            let source = &bundle.project.sources[id];
            let real = source.real_path().to_string();
            let dir = bundle.project.package_dir(&real, "cargo");
            let krate = &crates[&dir];
            let rel = real
                .strip_prefix(&dir)
                .unwrap_or(&real)
                .trim_start_matches('/');
            let place = target(krate, rel);
            if place.module.is_none() && !has_library {
                out.notes.push(format!(
                    "{real}: the target has no library, so an integration test cannot reach the code; left behind"
                ));
                continue;
            }
            // From an integration test the crate is reached by name, as `crate` there is the test itself.
            let prefix = if place.module.is_some() {
                "crate".to_string()
            } else {
                layout.crate_name.clone()
            };
            let siblings: BTreeMap<String, String> = named
                .iter()
                .map(|(name, slug)| (name.clone(), format!("{prefix}::taken::{slug}")))
                .collect();
            let rewrite = Rewrite {
                own: place
                    .module
                    .is_some()
                    .then(|| format!("crate::taken::{}", krate.slug)),
                siblings: &siblings,
            };
            let at: Vec<(usize, &String)> = bundle
                .all
                .siblings
                .iter()
                .filter(|((f, _), _)| *f == id)
                .map(|((_, at), name)| (*at, name))
                .collect();

            let mut uses = BTreeSet::new();
            for &(f, b) in &bundle.all.imports {
                if f == id {
                    uses.insert(rewrite.binding(&source.bindings[b]));
                }
            }
            if source.parent.is_some() {
                // A test module sees its file through `use super::*`, which no single name asks for.
                for b in source
                    .bindings
                    .iter()
                    .filter(|b| b.glob && b.module == "super")
                {
                    uses.insert(rewrite.binding(b));
                }
            }

            let mut items: Vec<ItemId> = bundle
                .all
                .items
                .iter()
                .copied()
                .filter(|&i| bundle.project.items[i].file == id)
                .collect();
            items.sort_by_key(|&i| bundle.project.items[i].start);
            let owners: BTreeSet<&str> = bundle
                .roots
                .iter()
                .filter_map(|&r| bundle.project.items[r].owner.as_deref())
                .collect();
            let (mut macros, mut body) = (String::new(), String::new());
            let mut blocks: BTreeSet<usize> = BTreeSet::new();
            for &i in &items {
                let it = &bundle.project.items[i];
                let wanted = |i: ItemId| {
                    let it = &bundle.project.items[i];
                    bundle.roots.contains(&i)
                        || (it.kind == Kind::Type
                            && it.names.iter().any(|n| owners.contains(n.as_str())))
                };
                let text_of = |i: ItemId| {
                    let text = item_text(bundle, i, &rewrite, &at);
                    if wanted(i) { public(&text) } else { text }
                };
                if let Some((_, rest)) = source.text[it.start..it.end].split_once("feature = \"")
                    && let Some((feature, _)) = rest.split_once('"')
                {
                    features.insert(feature.to_string());
                }
                if it.kind == Kind::Member
                    && let Some(block) = it.block
                {
                    if !blocks.insert(block) {
                        continue;
                    }
                    let header = source.blocks[block].header;
                    let mut header = source.text[header.0..header.1].to_string();
                    if let Some(own) = &rewrite.own {
                        header = header.replace("crate::", &format!("{own}::"));
                    }
                    body.push_str(&header);
                    for &j in &items {
                        if bundle.project.items[j].block == Some(block)
                            && bundle.project.items[j].kind == Kind::Member
                        {
                            body.push_str("\n    ");
                            body.push_str(&text_of(j));
                            body.push('\n');
                        }
                    }
                    body.push_str("}\n\n");
                    continue;
                }
                let text = text_of(i);
                let into = if source.text[it.start..it.end].contains("macro_rules!") {
                    &mut macros
                } else {
                    &mut body
                };
                into.push_str(&text);
                into.push_str("\n\n");
            }

            let entry = files.entry(place.path.clone()).or_default();
            entry.from = real.clone();
            entry.repo = bundle.repo.clone();
            if source.parent.is_some() {
                entry.tests.push_str(source.module_head.trim_start());
                entry.tests.push('\n');
                for u in &uses {
                    entry.tests.push_str("    ");
                    entry.tests.push_str(u);
                    entry.tests.push('\n');
                }
                entry.tests.push('\n');
                entry.tests.push_str(&macros);
                entry.tests.push_str(&body);
                entry.tests.push_str("}\n");
            } else {
                entry.uses.extend(uses);
                if place.module.is_none() {
                    for name in &source.mods {
                        let path = if name == "common" {
                            format!("#[path = \"{}_common/mod.rs\"]\n", krate.slug)
                        } else {
                            String::new()
                        };
                        entry.uses.insert(format!("{path}mod {name};"));
                    }
                }
                entry.macros.push_str(&macros);
                entry.items.push_str(&body);
            }
            if let Some(mut segments) = place.module {
                segments.insert(0, krate.slug.clone());
                let has_macros = !entry.macros.is_empty();
                let found = modules
                    .entry(segments)
                    .or_insert((place.path.clone(), false));
                found.1 |= has_macros;
            }
        }

        for &root in &bundle.roots {
            let it = &bundle.project.items[root];
            let real = bundle.path(root).to_string();
            let dir = bundle.project.package_dir(&real, "cargo");
            let krate = &crates[&dir];
            let rel = real
                .strip_prefix(&dir)
                .unwrap_or(&real)
                .trim_start_matches('/');
            let place = target(krate, rel);
            let Some(segments) = place.module else {
                continue;
            };
            let mut module = format!("crate::taken::{}", krate.slug);
            for s in &segments {
                module.push_str("::");
                module.push_str(s);
            }
            out.placed
                .entry(bundle.repo.clone())
                .or_default()
                .push(Placed {
                    name: it.label(),
                    source: real.clone(),
                    module,
                    file: place.path,
                    kind: it.kind.name().to_string(),
                });
        }
    }

    declare(layout, origins, &used, &mut modules, &mut files);

    let owner = files
        .values()
        .map(|f| f.repo.clone())
        .find(|r| !r.is_empty())
        .unwrap_or_default();
    for (path, file) in files {
        let mut text = String::new();
        if path == "src/taken/mod.rs" {
            text.push_str(
                "//! Code taken by brickyard. Where each file came from is in brickyard-origins.toml.\n\
                 #![allow(dead_code, unused_imports)]\n\n",
            );
        }
        // `mod` lines lead, so the macros of a child module are in scope below them.
        let (mods, uses): (Vec<&String>, Vec<&String>) = file.uses.iter().partition(|u| is_mod(u));
        for m in mods.iter().filter(|m| m.starts_with("#[macro_use]")) {
            text.push_str(m);
            text.push('\n');
        }
        for m in mods.iter().filter(|m| !m.starts_with("#[macro_use]")) {
            text.push_str(m);
            text.push('\n');
        }
        for u in uses {
            text.push_str(u);
            text.push('\n');
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&file.macros);
        text.push_str(&file.items);
        text.push_str(&file.tests);
        let text = format!("{}\n", text.trim_end());
        let repo = if file.repo.is_empty() {
            &owner
        } else {
            &file.repo
        };
        out.add(repo, path, &file.from, text);
    }
    if !features.is_empty() {
        out.notes.push(format!(
            "some taken code is behind cargo features ({}); without them in the target's [features] it is compiled out",
            features.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    attach(layout, &mut out)?;
    Ok(out)
}

fn is_mod(line: &str) -> bool {
    let line = line.lines().last().unwrap_or("");
    line.starts_with("mod ") || line.starts_with("pub mod ")
}

fn join(dir: &str, rel: &str) -> String {
    crate::closure::join(dir, rel)
}

/// Adds the `pub mod` lines that make every written file part of the crate, creating the files between.
fn declare(
    layout: &Layout,
    origins: &Origins,
    used: &BTreeSet<String>,
    modules: &mut BTreeMap<Vec<String>, (String, bool)>,
    files: &mut BTreeMap<String, Out>,
) {
    let all: Vec<(Vec<String>, bool)> = modules.iter().map(|(k, v)| (k.clone(), v.1)).collect();
    let mut children: BTreeMap<Vec<String>, BTreeMap<String, bool>> = BTreeMap::new();
    for (segments, macros) in all {
        for n in 0..segments.len() {
            let found = children
                .entry(segments[..n].to_vec())
                .or_default()
                .entry(segments[n].clone())
                .or_default();
            *found |= macros;
        }
    }
    // Modules of earlier takes stay declared.
    let top = children.entry(Vec::new()).or_default();
    for slug in origins.piece.iter().flat_map(|r| &r.slugs).chain(used) {
        let kept = layout
            .into
            .join(format!("src/taken/{slug}/mod.rs"))
            .is_file();
        if kept || used.contains(slug) {
            top.entry(slug.clone()).or_default();
        }
    }
    for (parent, names) in children {
        let path = match modules.get(&parent) {
            Some((path, _)) => path.clone(),
            None if parent.is_empty() => "src/taken/mod.rs".to_string(),
            None => format!("src/taken/{}/mod.rs", parent.join("/")),
        };
        let file = files.entry(path).or_default();
        for (name, macros) in names {
            let attr = if macros { "#[macro_use]\n" } else { "" };
            file.uses.insert(format!("{attr}pub mod {name};"));
        }
    }
}

/// Makes `taken` part of the target's crate.
fn attach(layout: &Layout, out: &mut Placement) -> Result<()> {
    for (file, line) in [
        ("src/lib.rs", "pub mod taken;"),
        ("src/main.rs", "mod taken;"),
    ] {
        let Ok(text) = std::fs::read_to_string(layout.into.join(file)) else {
            continue;
        };
        if !text.lines().any(|l| l.trim().ends_with("mod taken;")) {
            let end = if text.is_empty() || text.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            out.edits
                .insert(file.to_string(), format!("{text}{end}{line}\n"));
        }
        return Ok(());
    }
    out.edits
        .insert("src/lib.rs".into(), "pub mod taken;\n".into());
    Ok(())
}

/// A file's name as its module: kept when Rust can write it.
fn module_name(stem: &str) -> String {
    if stem.chars().all(|c| c.is_alphanumeric() || c == '_') {
        stem.to_string()
    } else {
        packages::identifier(stem)
    }
}
