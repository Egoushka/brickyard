//! Python placement: each source package becomes `taken/<slug>/` with the same tree. Relative imports keep their
//! meaning; an absolute import of the source's own module is renamed to where that module's file landed.

use super::{Bundle, Layout, Origins, Placed, Placement, free_slug, splice};
use crate::closure::{Binding, FileId, ItemId, Project};
use crate::packages;
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn scaffold(layout: &Layout) -> String {
    format!(
        "[project]\nname = \"{}\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\ndependencies = []\n",
        layout.crate_name
    )
}

/// Where one source file lands.
#[derive(Clone)]
struct Target {
    path: String,
    /// The name an import statement gives it.
    dotted: String,
    test: bool,
}

fn target(project: &Project, slug: &str, base: &str, file: &str, test: bool) -> Target {
    let dir = project.package_dir(file, "python");
    let rel = file
        .strip_prefix(&dir)
        .unwrap_or(file)
        .trim_start_matches('/');
    let stem = rel.strip_suffix(".py").unwrap_or(rel);
    if test {
        let flat = stem
            .strip_prefix("tests/")
            .or_else(|| stem.strip_prefix("test/"))
            .unwrap_or(stem)
            .replace('/', "_");
        return Target {
            path: format!("tests/taken_{slug}/{flat}.py"),
            dotted: flat,
            test,
        };
    }
    let inner = stem.strip_prefix("src/").unwrap_or(stem);
    let module = inner.strip_suffix("/__init__").unwrap_or(inner);
    let dotted = if module == "__init__" {
        format!("taken.{slug}")
    } else {
        format!("taken.{slug}.{}", module.replace('/', "."))
    };
    Target {
        path: format!("{base}taken/{slug}/{inner}.py"),
        dotted,
        test,
    }
}

fn parent(dotted: &str) -> &str {
    dotted.rsplit_once('.').map_or("", |(p, _)| p)
}

/// The renaming of one repo's own modules.
struct Names {
    /// Source file to where it lands.
    files: BTreeMap<String, Target>,
    slug: String,
    base: String,
    /// Source module name, as imports wrote it, to its new name: for the strings tests patch.
    renamed: BTreeMap<String, String>,
}

impl Names {
    fn find(&mut self, project: &Project, from: &str, module: &str) -> Option<Target> {
        let file = crate::closure::python::targets(project, from, module)
            .into_iter()
            .find(|c| project.files.contains(c))?;
        Some(match self.files.get(&file) {
            Some(t) => t.clone(),
            None => target(project, &self.slug, &self.base, &file, false),
        })
    }

    /// The import statement for one binding, with the source's own modules renamed.
    fn statement(&mut self, project: &Project, from: &str, b: &Binding) -> String {
        let as_name = |name: &str| {
            if name == b.local {
                String::new()
            } else {
                format!(" as {}", b.local)
            }
        };
        let own = !b.module.starts_with('.');
        if b.glob {
            let module = own
                .then(|| self.find(project, from, &b.module))
                .flatten()
                .map_or_else(|| b.module.clone(), |t| t.dotted);
            return format!("from {module} import *");
        }
        match &b.name {
            Some(name) => {
                let mut module = b.module.clone();
                if own {
                    if let Some(t) = self.find(project, from, &b.module) {
                        self.renamed.insert(b.module.clone(), t.dotted.clone());
                        module = t.dotted;
                    } else if let Some(t) =
                        self.find(project, from, &format!("{}.{name}", b.module))
                    {
                        module = parent(&t.dotted).to_string();
                    }
                }
                format!("from {module} import {name}{}", as_name(name))
            }
            None => {
                let found = own.then(|| self.find(project, from, &b.module)).flatten();
                let Some(t) = found else {
                    // `import a.b` binds `a`; only an alias is written out.
                    return if b.type_only {
                        format!("import {} as {}", b.module, b.local)
                    } else {
                        format!("import {}", b.module)
                    };
                };
                self.renamed.insert(b.module.clone(), t.dotted.clone());
                if b.type_only {
                    return format!("import {} as {}", t.dotted, b.local);
                }
                // The code goes on writing `a.b.c`, so `a` has to be bound to what it was.
                let below = b.module.split('.').count() - 1;
                let mut head = t.dotted.as_str();
                for _ in 0..below {
                    head = parent(head);
                }
                let holder = parent(head);
                if holder.is_empty() {
                    return format!("import {}", t.dotted);
                }
                let bind = format!("from {holder} import {}", b.local);
                if below == 0 {
                    bind
                } else {
                    format!("import {}; {bind}", t.dotted)
                }
            }
        }
    }
}

fn item_text(project: &Project, from: &str, item: ItemId, names: &mut Names) -> String {
    let it = &project.items[item];
    let text = &project.sources[it.file].text;
    let mut statements: BTreeMap<(usize, usize), Vec<String>> = BTreeMap::new();
    for b in &it.uses {
        statements
            .entry(b.span)
            .or_default()
            .push(names.statement(project, from, b));
    }
    let edits: Vec<(usize, usize, String)> = statements
        .into_iter()
        .map(|((from, to), lines)| (from, to - from, lines.join("; ")))
        .collect();
    let mut out = splice(text, it.start, it.end, &edits);
    if it.test {
        // `monkeypatch.setattr("pkg.mod.name", ..)` names a module in a string.
        for (old, new) in &names.renamed {
            for quote in ['"', '\''] {
                out = out.replace(&format!("{quote}{old}."), &format!("{quote}{new}."));
            }
        }
    }
    out
}

pub(super) fn place(
    layout: &Layout,
    bundles: &mut [Bundle],
    origins: &Origins,
) -> Result<Placement> {
    let mut out = Placement::default();
    let base = if !layout.new_project && layout.into.join("src").is_dir() {
        "src/"
    } else {
        ""
    };
    let mut used = BTreeSet::new();
    for bundle in bundles.iter_mut() {
        let sources = bundle.source_files();
        let first = bundle.path(bundle.roots[0]).to_string();
        let dir = bundle.project.package_dir(&first, "python");
        let name = std::fs::read_to_string(bundle.root_dir.join(&dir).join("pyproject.toml"))
            .ok()
            .and_then(|t| t.parse::<toml::Table>().ok())
            .and_then(|t| Some(t.get("project")?.get("name")?.as_str()?.to_string()))
            .unwrap_or_else(|| dir.rsplit('/').next().unwrap_or("").to_string());
        let mut slug = free_slug(origins, &bundle.repo, &name);
        if !used.insert(slug.clone()) {
            slug = packages::identifier(&format!("{}_{slug}", bundle.repo));
            used.insert(slug.clone());
        }
        out.slug(&bundle.repo, &slug);

        // A file is a test when its path says so, or everything taken from it is one.
        let tests: BTreeSet<&String> = sources
            .iter()
            .filter(|file| {
                let taken: Vec<ItemId> = bundle
                    .all
                    .items
                    .iter()
                    .copied()
                    .filter(|&i| bundle.path(i) == file.as_str())
                    .collect();
                crate::graph::is_test(file, "", "")
                    || (!taken.is_empty() && taken.iter().all(|&i| bundle.project.items[i].test))
            })
            .collect();
        let mut names = Names {
            files: sources
                .iter()
                .map(|f| {
                    let t = target(&bundle.project, &slug, base, f, tests.contains(f));
                    (f.clone(), t)
                })
                .collect(),
            slug: slug.clone(),
            base: base.to_string(),
            renamed: BTreeMap::new(),
        };

        let mut ids: BTreeSet<FileId> = bundle
            .all
            .items
            .iter()
            .map(|&i| bundle.project.items[i].file)
            .collect();
        ids.extend(bundle.all.imports.iter().map(|&(f, _)| f));
        let mut files: Vec<(String, FileId)> = ids
            .into_iter()
            .map(|id| (bundle.project.sources[id].real_path().to_string(), id))
            .collect();
        // Code goes before the tests, so the names tests patch are known when their strings are rewritten.
        files.sort_by_key(|(path, _)| (tests.contains(path), path.clone()));

        let mut conftest: Vec<String> = Vec::new();
        for (real, id) in &files {
            let place = names.files[real].clone();
            let source = &bundle.project.sources[*id];
            let mut imports = Vec::new();
            for &(f, b) in &bundle.all.imports {
                if f == *id {
                    let line = names.statement(&bundle.project, real, &source.bindings[b]);
                    if !imports.contains(&line) {
                        imports.push(line);
                    }
                }
            }
            let mut items: Vec<ItemId> = bundle
                .all
                .items
                .iter()
                .copied()
                .filter(|&i| bundle.project.items[i].file == *id)
                .collect();
            items.sort_by_key(|&i| bundle.project.items[i].start);
            let mut text = String::new();
            if let Some(future) = source
                .text
                .lines()
                .find(|l| l.starts_with("from __future__ import"))
            {
                text.push_str(future);
                text.push_str("\n\n");
            }
            if !imports.is_empty() {
                text.push_str(&imports.join("\n"));
                text.push_str("\n\n\n");
            }
            let body: Vec<String> = items
                .iter()
                .map(|&i| item_text(&bundle.project, real, i, &mut names))
                .collect();
            text.push_str(&body.join("\n\n\n"));
            let text = format!("{}\n", text.trim_end());
            if place.test && real.ends_with("conftest.py") {
                conftest.push(text);
            } else {
                out.add(&bundle.repo, place.path, real, text);
            }
        }

        if names.files.values().any(|t| t.test) && !bundle.tests.is_empty() {
            let mut text = String::new();
            let future = "from __future__ import annotations\n";
            if conftest.iter().any(|c| c.contains(future.trim_end())) {
                text.push_str(future);
                conftest = conftest.iter().map(|c| c.replace(future, "")).collect();
            }
            text.push_str(&format!(
                "import sys\nfrom pathlib import Path\n\n_ROOT = Path(__file__).resolve().parents[2]\nfor _path in (_ROOT / \"{}\", Path(__file__).resolve().parent):\n    sys.path.insert(0, str(_path))\n",
                base.trim_end_matches('/')
            ));
            for c in &conftest {
                text.push('\n');
                text.push_str(c);
            }
            out.add(
                &bundle.repo,
                format!("tests/taken_{slug}/conftest.py"),
                "",
                text,
            );
        }

        for &root in &bundle.roots {
            let it = &bundle.project.items[root];
            let Some(place) = names.files.get(bundle.path(root)) else {
                continue;
            };
            if place.test {
                continue;
            }
            out.placed
                .entry(bundle.repo.clone())
                .or_default()
                .push(Placed {
                    name: it.label(),
                    source: bundle.path(root).to_string(),
                    module: place.dotted.clone(),
                    file: place.path.clone(),
                    kind: it.kind.name().to_string(),
                });
        }
    }

    // Every folder down to a module is a package.
    let mut packages_needed: BTreeMap<String, String> = BTreeMap::new();
    for (path, repo) in &out.owner {
        let Some(below) = path.strip_prefix(base).filter(|p| p.starts_with("taken/")) else {
            continue;
        };
        let parts: Vec<&str> = below.split('/').collect();
        for n in 1..parts.len() {
            let init = format!("{base}{}/__init__.py", parts[..n].join("/"));
            packages_needed.entry(init).or_insert_with(|| repo.clone());
        }
    }
    for (init, repo) in packages_needed {
        let free = !layout.into.join(&init).is_file() || origins.wrote(&init);
        if !out.files.contains_key(&init) && free {
            out.add(&repo, init, "", String::new());
        }
    }
    Ok(out)
}
