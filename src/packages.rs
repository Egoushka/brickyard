//! What the manifests of a repo say about its packages, and how a dependency is written into another one.

use crate::closure::{Package, Project, dir_of, join};
use anyhow::{Context, Result};
use std::path::Path;

/// `dir` and every directory above it, the repo root last.
fn ancestors(dir: &str) -> Vec<String> {
    let mut out = vec![dir.to_string()];
    let mut at = dir;
    while !at.is_empty() {
        at = dir_of(at);
        out.push(at.to_string());
    }
    out
}

fn table(p: &mut Project, path: &str) -> Option<toml::Table> {
    p.text(path)?.parse().ok()
}

fn normal(name: &str) -> String {
    name.to_lowercase().replace(['_', '.'], "-")
}

/// The version a lockfile with `[[package]]` tables holds for `name`; the newest when it holds several.
fn locked(p: &mut Project, dir: &str, file: &str, name: &str) -> Option<String> {
    for d in ancestors(dir) {
        let Some(lock) = table(p, &join(&d, file)) else {
            continue;
        };
        return lock
            .get("package")?
            .as_array()?
            .iter()
            .filter(|e| {
                e.get("name")
                    .and_then(|n| n.as_str())
                    .is_some_and(|n| normal(n) == normal(name))
            })
            .filter_map(|e| e.get("version")?.as_str())
            .max_by_key(|v| {
                v.split(['.', '-', '+'])
                    .map(|n| n.parse::<u64>().unwrap_or(0))
                    .collect::<Vec<_>>()
            })
            .map(str::to_string);
    }
    None
}

/// Cargo dependency tables of a manifest, the ones only tests use last.
fn cargo_tables(doc: &toml::Table) -> Vec<(&toml::Table, bool)> {
    let mut out = Vec::new();
    let sections = [("dependencies", false), ("dev-dependencies", true)];
    for (key, dev) in sections {
        out.extend(doc.get(key).and_then(|t| t.as_table()).map(|t| (t, dev)));
        for t in doc
            .get("target")
            .and_then(|t| t.as_table())
            .into_iter()
            .flat_map(|t| t.values())
        {
            out.extend(t.get(key).and_then(|t| t.as_table()).map(|t| (t, dev)));
        }
    }
    out.sort_by_key(|(_, dev)| *dev);
    out
}

/// The dependency of the crate at `pkg` that code calls `head`.
pub(crate) fn cargo_dependency(p: &mut Project, pkg: &str, head: &str) -> Option<Package> {
    let doc = table(p, &join(pkg, "Cargo.toml"))?;
    let (key, value, dev) = cargo_tables(&doc).into_iter().find_map(|(t, dev)| {
        t.iter()
            .find(|(k, _)| k.replace('-', "_") == head)
            .map(|(k, v)| (k.clone(), v.clone(), dev))
    })?;
    let mut value = value;
    if value.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
        let shared = ancestors(pkg).into_iter().find_map(|d| {
            table(p, &join(&d, "Cargo.toml"))?
                .get("workspace")?
                .get("dependencies")?
                .get(&key)
                .cloned()
        })?;
        value = merged(shared, &value);
    }
    let package = value
        .get("package")
        .and_then(|n| n.as_str())
        .unwrap_or(&key)
        .to_string();
    Some(Package {
        locked: locked(p, pkg, "Cargo.lock", &package),
        name: key,
        requirement: inline(&value),
        dev,
    })
}

/// A workspace dependency with what the member adds to it.
fn merged(shared: toml::Value, member: &toml::Value) -> toml::Value {
    let mut t = match shared {
        toml::Value::String(version) => {
            let mut t = toml::Table::new();
            t.insert("version".into(), version.into());
            t
        }
        toml::Value::Table(t) => t,
        other => return other,
    };
    for (k, v) in member.as_table().into_iter().flatten() {
        match k.as_str() {
            "workspace" => {}
            "features" => {
                let mut all: Vec<toml::Value> = t
                    .get("features")
                    .and_then(|f| f.as_array())
                    .cloned()
                    .unwrap_or_default();
                for f in v.as_array().into_iter().flatten() {
                    if !all.contains(f) {
                        all.push(f.clone());
                    }
                }
                t.insert("features".into(), all.into());
            }
            _ => {
                t.insert(k.clone(), v.clone());
            }
        }
    }
    if t.len() == 1
        && let Some(v) = t.get("version")
    {
        return v.clone();
    }
    toml::Value::Table(t)
}

/// A value as it is written after `name =`.
pub(crate) fn inline(v: &toml::Value) -> String {
    match v {
        toml::Value::Table(t) => {
            let parts: Vec<String> = t
                .iter()
                .map(|(k, v)| format!("{k} = {}", inline(v)))
                .collect();
            format!("{{ {} }}", parts.join(", "))
        }
        other => other.to_string(),
    }
}

/// The distribution name a requirement line starts with.
pub(crate) fn requirement_name(line: &str) -> &str {
    let end = line
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .unwrap_or(line.len());
    &line[..end]
}

/// The inline `# /// script` metadata of a file.
fn script_block(text: &str) -> Vec<String> {
    let mut body = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim_end() == "# /// script" {
            inside = true;
        } else if inside && line.trim_end() == "# ///" {
            break;
        } else if inside {
            body.push_str(line.strip_prefix('#').unwrap_or(line));
            body.push('\n');
        }
    }
    body.parse::<toml::Table>()
        .ok()
        .and_then(|t| t.get("dependencies")?.as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

fn strings(v: Option<&toml::Value>) -> Vec<(String, bool)> {
    v.and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(|s| (s.to_string(), false)))
        .collect()
}

/// Every requirement in force for the file at `from`, nearest first, with whether only development asks for it.
fn requirements(p: &mut Project, from: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = p
        .text(from)
        .map(|t| script_block(&t))
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r, false))
        .collect();
    for d in ancestors(dir_of(from)) {
        if let Some(doc) = table(p, &join(&d, "pyproject.toml")) {
            let project = doc.get("project");
            out.extend(strings(project.and_then(|p| p.get("dependencies"))));
            let groups = [
                project.and_then(|p| p.get("optional-dependencies")),
                doc.get("dependency-groups"),
            ];
            for g in groups.into_iter().flatten().filter_map(|g| g.as_table()) {
                for v in g.values() {
                    out.extend(strings(Some(v)).into_iter().map(|(s, _)| (s, true)));
                }
            }
            if let Some(t) = doc
                .get("tool")
                .and_then(|t| t.get("poetry"))
                .and_then(|t| t.get("dependencies"))
                .and_then(|t| t.as_table())
            {
                for (name, v) in t.iter().filter(|(n, _)| *n != "python") {
                    let version = v
                        .as_str()
                        .or_else(|| v.get("version").and_then(|v| v.as_str()))
                        .unwrap_or("*");
                    let req = match version.strip_prefix('^') {
                        Some(v) => format!("{name}>={v}"),
                        None if version == "*" => name.clone(),
                        None => format!("{name}=={version}"),
                    };
                    out.push((req, false));
                }
            }
        }
        for (file, dev) in [
            ("requirements.txt", false),
            ("requirements-dev.txt", true),
            ("requirements-test.txt", true),
        ] {
            if let Some(text) = p.text(&join(&d, file)) {
                out.extend(
                    text.lines()
                        .map(|l| l.split('#').next().unwrap_or("").trim())
                        .filter(|l| l.starts_with(|c: char| c.is_alphanumeric()))
                        .map(|l| (l.to_string(), dev)),
                );
            }
        }
    }
    out
}

/// The package a module comes in, where the two are not called the same.
fn distribution(module: &str) -> &str {
    crate::closure::rules::get()
        .python
        .import_names
        .get(module)
        .map_or(module, String::as_str)
}

/// A module no manifest declares that the lockfile still installs: it arrives through another package, and the
/// new place must declare it.
pub(crate) fn python_locked(p: &mut Project, from: &str, root: &str) -> Option<Package> {
    let dist = distribution(root);
    let dir = dir_of(from).to_string();
    let version =
        locked(p, &dir, "uv.lock", dist).or_else(|| locked(p, &dir, "poetry.lock", dist))?;
    Some(Package {
        name: dist.to_string(),
        requirement: format!("{dist}>={version}"),
        locked: Some(version),
        dev: false,
    })
}

/// The requirement that provides the module `root`, as the manifests above `from` state it.
pub(crate) fn python_dependency(p: &mut Project, from: &str, root: &str) -> Option<Package> {
    let dist = distribution(root);
    let want = [
        normal(dist),
        normal(root),
        format!("python-{}", normal(root)),
    ];
    let (requirement, dev) = requirements(p, from)
        .into_iter()
        .find(|(r, _)| want.contains(&normal(requirement_name(r))))?;
    let name = requirement_name(&requirement).to_string();
    let dir = dir_of(from).to_string();
    let locked =
        locked(p, &dir, "uv.lock", &name).or_else(|| locked(p, &dir, "poetry.lock", &name));
    Some(Package {
        name,
        requirement,
        locked,
        dev,
    })
}

/// The package an import specifier belongs to: `@scope/name/deep` is `@scope/name`.
pub(crate) fn npm_name(spec: &str) -> String {
    let mut parts = spec.split('/');
    let first = parts.next().unwrap_or(spec);
    match parts.next() {
        Some(second) if first.starts_with('@') => format!("{first}/{second}"),
        _ => first.to_string(),
    }
}

pub(crate) fn npm_dependency(p: &mut Project, from: &str, spec: &str) -> Option<Package> {
    let name = npm_name(spec);
    for d in ancestors(dir_of(from)) {
        let Some(doc) = p
            .text(&join(&d, "package.json"))
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        else {
            continue;
        };
        // `@types/x` says `x` is typed, not that it is here.
        let found = [
            ("dependencies", false),
            ("peerDependencies", false),
            ("optionalDependencies", false),
            ("devDependencies", true),
        ]
        .into_iter()
        .find_map(|(key, dev)| doc[key][&name].as_str().map(|v| (v.to_string(), dev)));
        if let Some((requirement, dev)) = found {
            let locked = ancestors(&d).into_iter().find_map(|d| {
                let lock: serde_json::Value =
                    serde_json::from_str(&p.text(&join(&d, "package-lock.json"))?).ok()?;
                lock["packages"][format!("node_modules/{name}")]["version"]
                    .as_str()
                    .map(str::to_string)
            });
            return Some(Package {
                name,
                requirement,
                locked,
                dev,
            });
        }
    }
    None
}

/// What adding packages to a manifest did.
pub(crate) struct Added {
    /// The new text; None when nothing had to change.
    pub text: Option<String>,
    pub notes: Vec<String>,
}

/// `[dependencies]` entries added to a Cargo manifest, the rest of the file untouched.
pub(crate) fn add_cargo(manifest: &str, packages: &[Package]) -> Result<Added> {
    let doc: toml::Table = manifest.parse().context("parse the target's Cargo.toml")?;
    let mut lines: Vec<String> = manifest.lines().map(str::to_string).collect();
    let mut notes = Vec::new();
    let mut changed = false;
    let mut sorted: Vec<&Package> = packages.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    for p in sorted {
        let section = if p.dev {
            "dev-dependencies"
        } else {
            "dependencies"
        };
        let wanted: toml::Value = format!("x = {}", p.requirement)
            .parse::<toml::Table>()?
            .remove("x")
            .context("a requirement")?;
        let have = doc
            .get("dependencies")
            .and_then(|t| t.get(&p.name))
            .or_else(|| doc.get(section).and_then(|t| t.get(&p.name)));
        if let Some(have) = have {
            let package = |v: &toml::Value| {
                v.get("package")
                    .and_then(|x| x.as_str())
                    .unwrap_or(&p.name)
                    .to_string()
            };
            anyhow::ensure!(
                package(have) == package(&wanted),
                "name clash: the target's `{}` is the package `{}`, the piece needs `{}`",
                p.name,
                package(have),
                package(&wanted)
            );
            let features = |v: &toml::Value| -> Vec<String> {
                v.get("features")
                    .and_then(|f| f.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|f| f.as_str().map(str::to_string))
                    .collect()
            };
            let held = features(have);
            let missing: Vec<String> = features(&wanted)
                .into_iter()
                .filter(|f| !held.contains(f))
                .collect();
            if !missing.is_empty() {
                notes.push(format!(
                    "{} is already a dependency; add the features {} by hand",
                    p.name,
                    missing.join(", ")
                ));
            }
            continue;
        }
        let entry = format!("{} = {}", p.name, p.requirement);
        let head = format!("[{section}]");
        match lines.iter().position(|l| l.trim() == head) {
            Some(at) => lines.insert(at + 1, entry),
            None => {
                lines.push(String::new());
                lines.push(head);
                lines.push(entry);
            }
        }
        changed = true;
    }
    Ok(Added {
        text: changed.then(|| lines.join("\n") + "\n"),
        notes,
    })
}

/// Dependencies added to a `package.json`, its key order kept.
pub(crate) fn add_npm(manifest: &str, packages: &[Package]) -> Result<Added> {
    let doc: serde_json::Value =
        serde_json::from_str(manifest).context("parse the target's package.json")?;
    let mut text = manifest.to_string();
    let mut notes = Vec::new();
    let mut changed = false;
    for p in packages {
        let have = ["dependencies", "devDependencies"]
            .iter()
            .find_map(|k| doc[k][&p.name].as_str());
        if let Some(have) = have {
            if have != p.requirement {
                notes.push(format!(
                    "{} is already a dependency at {have}; the piece was written against {}",
                    p.name, p.requirement
                ));
            }
            continue;
        }
        let section = if p.dev {
            "devDependencies"
        } else {
            "dependencies"
        };
        let entry = format!(
            "{}: {}",
            serde_json::to_string(&p.name)?,
            serde_json::to_string(&p.requirement)?
        );
        let key = format!("\"{section}\"");
        match text
            .find(&key)
            .and_then(|at| text[at..].find('{').map(|o| at + o + 1))
        {
            Some(open) => {
                let empty = text[open..].trim_start().starts_with('}');
                let sep = if empty { "\n  " } else { "," };
                text.insert_str(open, &format!("\n    {entry}{sep}"));
            }
            None => {
                let open = text.find('{').context("package.json is not an object")? + 1;
                let sep = if text[open..].trim_start().starts_with('}') {
                    "\n"
                } else {
                    ","
                };
                text.insert_str(open, &format!("\n  {key}: {{\n    {entry}\n  }}{sep}"));
            }
        }
        changed = true;
    }
    serde_json::from_str::<serde_json::Value>(&text).context("edit package.json")?;
    Ok(Added {
        text: changed.then_some(text),
        notes,
    })
}

/// Requirements added to `[project] dependencies` of a `pyproject.toml`.
pub(crate) fn add_python(manifest: &str, packages: &[Package]) -> Result<Added> {
    let doc: toml::Table = manifest
        .parse()
        .context("parse the target's pyproject.toml")?;
    let project = doc.get("project");
    let have: Vec<String> = strings(project.and_then(|p| p.get("dependencies")))
        .iter()
        .map(|(s, _)| normal(requirement_name(s)))
        .collect();
    let new: Vec<&Package> = packages
        .iter()
        .filter(|p| !have.contains(&normal(&p.name)))
        .collect();
    if new.is_empty() {
        return Ok(Added {
            text: None,
            notes: Vec::new(),
        });
    }
    let entries: String = new
        .iter()
        .map(|p| format!("\n    {},", toml::Value::from(p.requirement.clone())))
        .collect();
    let mut text = manifest.to_string();
    let listed = project.is_some_and(|p| p.get("dependencies").is_some());
    if listed {
        let at = text
            .find("\ndependencies")
            .and_then(|at| text[at..].find('[').map(|o| at + o + 1))
            .context(
                "the target's dependencies list is written in a way that cannot be added to",
            )?;
        text.insert_str(at, &entries);
    } else {
        let block = format!("dependencies = [{entries}\n]\n");
        match text.find("[project]\n") {
            Some(at) => text.insert_str(at + "[project]\n".len(), &block),
            None => text.push_str(&format!(
                "\n[project]\nname = \"app\"\nversion = \"0.1.0\"\n{block}"
            )),
        }
    }
    text.parse::<toml::Table>().context("edit pyproject.toml")?;
    Ok(Added {
        text: Some(text),
        notes: Vec::new(),
    })
}

/// A name usable as a module in all three languages.
pub(crate) fn identifier(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if out.starts_with(|c: char| c.is_ascii_digit()) || out.is_empty() {
        out.insert(0, '_');
    }
    out.to_lowercase()
}

/// The `[package]` name of the crate at `dir` on disk.
pub(crate) fn crate_name(dir: &Path) -> Option<String> {
    let doc: toml::Table = std::fs::read_to_string(dir.join("Cargo.toml"))
        .ok()?
        .parse()
        .ok()?;
    Some(doc.get("package")?.get("name")?.as_str()?.to_string())
}
