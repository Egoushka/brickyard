//! Python: top-level statements as items, names resolved by Python's own scopes and the file's imports.

use super::{
    Binding, FileId, Item, ItemId, Kind, Project, Ref, Resolved, children, dir_of, join, text_of,
    tokens,
};
use crate::graph::is_test;
use std::collections::{BTreeSet, HashSet};
use tree_sitter::Node;

pub(crate) fn is_stdlib(root: &str) -> bool {
    crate::closure::rules::get()
        .python
        .stdlib
        .split_whitespace()
        .any(|w| w == root)
}

struct Walk<'t> {
    src: &'t str,
    item: Item,
    /// Names bound by each enclosing function, innermost last; a class body is one that nested functions skip.
    scopes: Vec<(BTreeSet<String>, bool)>,
}

impl Walk<'_> {
    fn text(&self, n: Node) -> String {
        text_of(n, self.src).to_string()
    }

    fn bound(&self, name: &str) -> bool {
        let inner = self.scopes.len().checked_sub(1);
        self.scopes
            .iter()
            .enumerate()
            .any(|(i, (names, class))| (!class || Some(i) == inner) && names.contains(name))
    }

    fn push(&mut self, path: Vec<String>, n: Node, soft: bool) {
        if path.is_empty() || self.bound(&path[0]) {
            return;
        }
        let r = Ref {
            line: n.start_position().row + 1,
            pos: n.start_byte(),
            path,
            soft,
        };
        self.item.refs.push(r);
    }

    /// `a.b.c` rooted in a plain name; None when the root is a call or a subscript.
    fn chain(&self, n: Node) -> Option<Vec<String>> {
        match n.kind() {
            "identifier" => Some(vec![self.text(n)]),
            "attribute" => {
                let mut p = self.chain(n.child_by_field_name("object")?)?;
                p.push(self.text(n.child_by_field_name("attribute")?));
                Some(p)
            }
            _ => None,
        }
    }

    fn walk(&mut self, n: Node) {
        match n.kind() {
            "comment" => {}
            "identifier" => {
                let t = self.text(n);
                self.push(vec![t], n, false);
            }
            "attribute" => match self.chain(n) {
                Some(p) => self.push(p, n, false),
                None => {
                    if let Some(o) = n.child_by_field_name("object") {
                        self.walk(o);
                    }
                }
            },
            "keyword_argument" => {
                if let Some(v) = n.child_by_field_name("value") {
                    self.walk(v);
                }
            }
            "import_statement" | "import_from_statement" | "future_import_statement" => {
                let found = bindings(n, self.src);
                for b in &found {
                    if !b.glob {
                        self.item.refs.push(Ref {
                            line: b.line,
                            pos: n.start_byte(),
                            path: vec![b.local.clone()],
                            soft: true,
                        });
                    }
                }
                self.item.uses.extend(found);
            }
            "global_statement" | "nonlocal_statement" => {
                for c in children(n) {
                    let t = self.text(c);
                    self.item.refs.push(Ref {
                        line: c.start_position().row + 1,
                        pos: c.start_byte(),
                        path: vec![t],
                        soft: true,
                    });
                }
            }
            "function_definition" => self.function(n),
            "lambda" => {
                let mut names = BTreeSet::new();
                if let Some(p) = n.child_by_field_name("parameters") {
                    for c in children(p) {
                        self.parameter(c, &mut names);
                    }
                }
                self.scopes.push((names, false));
                if let Some(b) = n.child_by_field_name("body") {
                    self.walk(b);
                }
                self.scopes.pop();
            }
            "class_definition" => {
                if let Some(s) = n.child_by_field_name("superclasses") {
                    self.walk(s);
                }
                if let Some(body) = n.child_by_field_name("body") {
                    let mut names = BTreeSet::new();
                    collect_bound(body, self.src, &mut names);
                    self.scopes.push((names, true));
                    self.walk(body);
                    self.scopes.pop();
                }
            }
            "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression" => {
                let mut names = BTreeSet::new();
                for c in children(n) {
                    if c.kind() == "for_in_clause"
                        && let Some(l) = c.child_by_field_name("left")
                    {
                        pattern(l, self.src, &mut names);
                    }
                }
                self.scopes.push((names, false));
                for c in children(n) {
                    self.walk(c);
                }
                self.scopes.pop();
            }
            "type" => {
                // A forward reference is a name inside quotes.
                if let Some(s) = n.named_child(0).filter(|c| c.kind() == "string") {
                    let t = self.text(s);
                    for word in t
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .filter(|w| !w.is_empty() && !w.starts_with(|c: char| c.is_ascii_digit()))
                    {
                        self.push(vec![word.to_string()], s, true);
                    }
                } else {
                    for c in children(n) {
                        self.walk(c);
                    }
                }
            }
            "string" => {
                for c in children(n) {
                    if c.kind() == "interpolation" {
                        self.walk(c);
                    }
                }
            }
            _ => {
                if n.kind() == "attribute" {
                    return;
                }
                for c in children(n) {
                    self.walk(c);
                }
            }
        }
    }

    fn parameter(&mut self, p: Node, names: &mut BTreeSet<String>) {
        match p.kind() {
            "identifier" => {
                names.insert(self.text(p));
            }
            "default_parameter" | "typed_default_parameter" | "typed_parameter" => {
                if let Some(v) = p.child_by_field_name("value") {
                    self.walk(v);
                }
                if let Some(t) = p.child_by_field_name("type") {
                    self.walk(t);
                }
                if let Some(n) = p.child_by_field_name("name").or_else(|| p.named_child(0)) {
                    pattern(n, self.src, names);
                }
            }
            _ => pattern(p, self.src, names),
        }
    }

    fn function(&mut self, n: Node) {
        let mut names = BTreeSet::new();
        if let Some(p) = n.child_by_field_name("parameters") {
            for c in children(p) {
                self.parameter(c, &mut names);
            }
        }
        if let Some(t) = n.child_by_field_name("return_type") {
            self.walk(t);
        }
        if let Some(body) = n.child_by_field_name("body") {
            collect_bound(body, self.src, &mut names);
            // A name declared global is the file's, however it is assigned.
            for g in globals(body, self.src) {
                names.remove(&g);
            }
            self.scopes.push((names, false));
            self.walk(body);
            self.scopes.pop();
        }
    }
}

fn pattern(n: Node, src: &str, out: &mut BTreeSet<String>) {
    match n.kind() {
        "identifier" => {
            out.insert(text_of(n, src).to_string());
        }
        "attribute" | "subscript" => {}
        _ => {
            for c in children(n) {
                pattern(c, src, out);
            }
        }
    }
}

fn globals(n: Node, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        if n.kind() == "global_statement" {
            out.extend(children(n).into_iter().map(|c| text_of(c, src).to_string()));
        }
        stack.extend(children(n));
    }
    out
}

/// Names this scope binds, nested functions and classes by their name only.
fn collect_bound(n: Node, src: &str, out: &mut BTreeSet<String>) {
    match n.kind() {
        "function_definition" | "class_definition" => {
            if let Some(name) = n.child_by_field_name("name") {
                out.insert(text_of(name, src).to_string());
            }
            return;
        }
        "lambda"
        | "list_comprehension"
        | "set_comprehension"
        | "dictionary_comprehension"
        | "generator_expression" => return,
        "assignment" | "augmented_assignment" | "for_statement" => {
            if let Some(l) = n.child_by_field_name("left") {
                pattern(l, src, out);
            }
        }
        "named_expression" => {
            if let Some(name) = n.child_by_field_name("name") {
                pattern(name, src, out);
            }
        }
        "as_pattern_target" => pattern(n, src, out),
        "import_statement" | "import_from_statement" => {
            out.extend(bindings(n, src).into_iter().map(|b| b.local));
        }
        "case_pattern" => {
            if n.named_child_count() == 1
                && let Some(d) = n.named_child(0).filter(|d| d.kind() == "dotted_name")
                && d.named_child_count() == 1
            {
                out.insert(text_of(d, src).to_string());
            }
        }
        _ => {}
    }
    for c in children(n) {
        collect_bound(c, src, out);
    }
}

fn bindings(n: Node, src: &str) -> Vec<Binding> {
    let base = Binding {
        line: n.start_position().row + 1,
        span: (n.start_byte(), n.end_byte()),
        ..Default::default()
    };
    let text = |x: Node| text_of(x, src).to_string();
    let named = |x: Node| {
        if x.kind() == "aliased_import" {
            (
                x.child_by_field_name("name").map(text).unwrap_or_default(),
                x.child_by_field_name("alias").map(text),
            )
        } else {
            (text(x), None)
        }
    };
    let mut out = Vec::new();
    let mut c = n.walk();
    let names: Vec<Node> = n.children_by_field_name("name", &mut c).collect();
    if n.kind() == "import_statement" {
        for x in names {
            let (module, alias) = named(x);
            let local = alias
                .clone()
                .unwrap_or_else(|| module.split('.').next().unwrap_or("").to_string());
            out.push(Binding {
                local,
                module,
                // `import a.b as c` binds the module itself; `name` records that it was renamed.
                name: None,
                type_only: alias.is_some(),
                ..base.clone()
            });
        }
        return out;
    }
    let module = if n.kind() == "future_import_statement" {
        "__future__".to_string()
    } else {
        n.child_by_field_name("module_name")
            .map(text)
            .unwrap_or_default()
    };
    if tokens(n).iter().any(|t| t.kind() == "wildcard_import") {
        out.push(Binding {
            module,
            glob: true,
            ..base
        });
        return out;
    }
    for x in names {
        let (name, alias) = named(x);
        out.push(Binding {
            local: alias.unwrap_or_else(|| name.clone()),
            module: module.clone(),
            name: Some(name),
            ..base.clone()
        });
    }
    out
}

pub(super) fn read(p: &mut Project, file: FileId, root: Node) {
    let src = p.sources[file].text.clone();
    let path = p.sources[file].path.clone();
    let mut lead: Option<Node> = None;
    for n in children(root) {
        match n.kind() {
            "comment" => {
                let adjacent =
                    lead.is_some_and(|l: Node| n.start_position().row == l.end_position().row + 1);
                if !adjacent || lead.is_none() {
                    lead = Some(n);
                }
                continue;
            }
            "import_statement" | "import_from_statement" => {
                let found = bindings(n, &src);
                p.sources[file].bindings.extend(found);
                lead = None;
                continue;
            }
            "future_import_statement" => {
                lead = None;
                continue;
            }
            _ => {}
        }
        // Comments right above belong to the item.
        let start = lead
            .filter(|l| {
                src[l.start_byte()..n.start_byte()]
                    .split('\n')
                    .all(|line| !line.trim().is_empty() || !line.contains('\r'))
                    && !src[l.start_byte()..n.start_byte()].contains("\n\n")
                    && !src[l.start_byte()..].starts_with("#!")
            })
            .map_or(n.start_byte(), |l| l.start_byte());
        lead = None;
        let inner = if n.kind() == "decorated_definition" {
            n.child_by_field_name("definition").unwrap_or(n)
        } else {
            n
        };
        let name = inner
            .child_by_field_name("name")
            .map(|x| text_of(x, &src).to_string());
        let (kind, names): (Kind, Vec<String>) = match inner.kind() {
            "function_definition" => (Kind::Fn, name.into_iter().collect()),
            "class_definition" => (Kind::Type, name.into_iter().collect()),
            "expression_statement" => {
                let mut names = BTreeSet::new();
                for c in children(inner) {
                    if c.kind() == "assignment"
                        && let Some(l) = c.child_by_field_name("left")
                    {
                        pattern(l, &src, &mut names);
                        // `a = b = 1`
                        let mut right = c.child_by_field_name("right");
                        while let Some(r) = right.filter(|r| r.kind() == "assignment") {
                            if let Some(l) = r.child_by_field_name("left") {
                                pattern(l, &src, &mut names);
                            }
                            right = r.child_by_field_name("right");
                        }
                    }
                }
                let kind = if names.is_empty() {
                    Kind::Statement
                } else {
                    Kind::Value
                };
                (kind, names.into_iter().collect())
            }
            "if_statement" if text_of(inner, &src).contains("__name__") => {
                (Kind::Statement, Vec::new())
            }
            "if_statement" | "try_statement" | "with_statement" => {
                let mut names = BTreeSet::new();
                collect_bound(inner, &src, &mut names);
                (Kind::Statement, names.into_iter().collect())
            }
            _ => (Kind::Statement, Vec::new()),
        };
        let mut item = Item::new(file, kind);
        item.start = start;
        item.end = n.end_byte();
        item.line = src[..start].matches('\n').count() + 1;
        item.end_line = n.end_position().row + 1;
        item.private = names.first().is_some_and(|x| x.starts_with('_'));
        item.test = is_test(&path, names.first().map_or("", String::as_str), "");
        let test_fn = item.test && kind == Kind::Fn;
        item.names = names;
        let mut w = Walk {
            src: &src,
            item,
            scopes: Vec::new(),
        };
        match n.kind() {
            "if_statement" | "try_statement" | "with_statement" => {
                w.walk(n);
            }
            _ => w.walk_item(n),
        }
        // A test asks for its fixtures by the names of its parameters.
        if test_fn && let Some(params) = inner.child_by_field_name("parameters") {
            for c in children(params) {
                let mut names = BTreeSet::new();
                pattern(c, &src, &mut names);
                for name in names {
                    if !crate::closure::rules::get()
                        .python
                        .fixtures
                        .split_whitespace()
                        .any(|f| f == name)
                    {
                        w.item.refs.push(Ref {
                            line: c.start_position().row + 1,
                            pos: c.start_byte(),
                            path: vec![name],
                            soft: true,
                        });
                    }
                }
            }
        }
        let text = &src[w.item.start..w.item.end];
        if text.contains("__file__") {
            w.item
                .ties
                .insert("reads files next to its source (`__file__`)".into());
        }
        p.add_item(w.item);
    }
}

impl Walk<'_> {
    /// A top-level statement: the names it assigns are its own, not references.
    fn walk_item(&mut self, n: Node) {
        match n.kind() {
            "decorated_definition" => {
                for c in children(n) {
                    if c.kind() == "decorator" {
                        for d in children(c) {
                            self.walk(d);
                        }
                    } else {
                        self.walk_item(c);
                    }
                }
            }
            "expression_statement" => {
                for c in children(n) {
                    if c.kind() == "assignment" {
                        let mut cur = Some(c);
                        while let Some(a) = cur {
                            if let Some(t) = a.child_by_field_name("type") {
                                self.walk(t);
                            }
                            if let Some(l) = a
                                .child_by_field_name("left")
                                .filter(|l| matches!(l.kind(), "attribute" | "subscript"))
                            {
                                self.walk(l);
                            }
                            cur = a.child_by_field_name("right");
                            if let Some(r) = cur.filter(|r| r.kind() != "assignment") {
                                self.walk(r);
                                cur = None;
                            }
                        }
                    } else {
                        self.walk(c);
                    }
                }
            }
            _ => self.walk(n),
        }
    }
}

/// The files a module spec written in `from` names, by the same rules `map` follows.
pub(crate) fn targets(p: &Project, from: &str, module: &str) -> Vec<String> {
    let mut found = p
        .imports
        .get(&(from.to_string(), format!("py:{module}")))
        .cloned()
        .unwrap_or_default();
    if found.is_empty() {
        let dots = module.chars().take_while(|c| *c == '.').count();
        let rel = module[dots..].replace('.', "/");
        let mut base = dir_of(from).to_string();
        for _ in 1..dots {
            base = dir_of(&base).to_string();
        }
        let mut tries = vec![join(&base, &rel)];
        if dots == 0 {
            tries.push(rel.clone());
            tries.push(join("src", &rel));
        }
        found = tries
            .iter()
            .flat_map(|t| [format!("{t}.py"), join(t, "__init__.py")])
            .filter(|c| p.files.contains(c) && c != from)
            .take(1)
            .collect();
    }
    found
}

/// A submodule of the package a spec names: `from a import b` where `a/b.py` is a file.
fn submodule(p: &Project, from: &str, module: &str, name: &str) -> Option<String> {
    let spec = if module.ends_with('.') {
        format!("{module}{name}")
    } else {
        format!("{module}.{name}")
    };
    targets(p, from, &spec).into_iter().next()
}

fn named(p: &Project, file: FileId, name: &str) -> Vec<ItemId> {
    p.sources[file]
        .items
        .iter()
        .copied()
        .filter(|&i| p.items[i].names.iter().any(|n| n == name))
        .collect()
}

/// What `rest` names inside the module at `path`; an empty rest is the module itself, so all of it.
fn inside(
    p: &mut Project,
    path: &str,
    rest: &[String],
    seen: &mut HashSet<(String, String)>,
) -> Resolved {
    let Some(file) = p.file(path) else {
        return Resolved {
            unresolved: Some(format!("{path} could not be read")),
            ..Default::default()
        };
    };
    let Some(head) = rest.first() else {
        return Resolved {
            items: p.sources[file]
                .items
                .iter()
                .copied()
                .filter(|&i| !p.items[i].names.is_empty())
                .collect(),
            ..Default::default()
        };
    };
    if !seen.insert((path.to_string(), head.clone())) {
        return Resolved {
            unresolved: Some("an import loop".into()),
            ..Default::default()
        };
    }
    let items = named(p, file, head);
    if !items.is_empty() {
        return Resolved {
            items,
            ..Default::default()
        };
    }
    let through = p.sources[file]
        .bindings
        .iter()
        .position(|b| !b.glob && b.local == *head);
    if let Some(j) = through {
        let b = p.sources[file].bindings[j].clone();
        let mut r = bound(p, file, &b, rest, seen);
        r.imports.push((file, j));
        return r;
    }
    let dir = dir_of(path);
    if path.ends_with("__init__.py") {
        let child = [
            join(dir, &format!("{head}.py")),
            join(dir, &format!("{head}/__init__.py")),
        ]
        .into_iter()
        .find(|c| p.files.contains(c));
        if let Some(child) = child {
            return inside(p, &child, &rest[1..], seen);
        }
    }
    let globs: Vec<(usize, Binding)> = p.sources[file]
        .bindings
        .iter()
        .enumerate()
        .filter(|(_, b)| b.glob)
        .map(|(j, b)| (j, b.clone()))
        .collect();
    for (j, b) in globs {
        for t in targets(p, path, &b.module) {
            let mut r = inside(p, &t, rest, seen);
            if r.unresolved.is_none() {
                r.imports.push((file, j));
                return r;
            }
        }
    }
    Resolved {
        unresolved: Some(format!("no `{head}` in {path}")),
        ..Default::default()
    }
}

/// What `path` (whose head the binding binds) names.
fn bound(
    p: &mut Project,
    file: FileId,
    b: &Binding,
    path: &[String],
    seen: &mut HashSet<(String, String)>,
) -> Resolved {
    let from = p.sources[file].path.clone();
    let root = b.module.split('.').next().unwrap_or("").to_string();
    let found = targets(p, &from, &b.module);
    let relative = b.module.starts_with('.');
    // A file of the repo found only by its name may shadow nothing: the standard library wins for absolute imports.
    let own = !found.is_empty() && (relative || !is_stdlib(&root) || near(&from, &found[0]));
    match &b.name {
        Some(name) => {
            if own {
                let target = found[0].clone();
                let mut rest = vec![name.clone()];
                rest.extend_from_slice(&path[1..]);
                let direct = p.file(&target).map(|f| {
                    !named(p, f, name).is_empty()
                        || p.sources[f]
                            .bindings
                            .iter()
                            .any(|x| x.local == *name || x.glob)
                });
                if direct != Some(true)
                    && let Some(sub) = submodule(p, &from, &b.module, name)
                {
                    return inside(p, &sub, &path[1..], seen);
                }
                return inside(p, &target, &rest, seen);
            }
            if let Some(sub) = submodule(p, &from, &b.module, name) {
                return inside(p, &sub, &path[1..], seen);
            }
        }
        None => {
            // `import a.b` binds `a`; `import a.b as c` binds the module.
            let renamed = b.type_only;
            let segs: Vec<&str> = b.module.split('.').collect();
            let skip = if renamed {
                1
            } else if path.len() >= segs.len() && path.iter().zip(&segs).all(|(a, b)| a == b) {
                segs.len()
            } else {
                1
            };
            if own {
                return inside(p, &found[0], &path[skip..], seen);
            }
        }
    }
    if relative {
        return Resolved {
            unresolved: Some(format!("`{}` names no file of the repo", b.module)),
            ..Default::default()
        };
    }
    if is_stdlib(&root) {
        return Resolved::default();
    }
    match crate::packages::python_dependency(p, &from, &root) {
        Some(found) => Resolved {
            package: Some(found),
            ..Default::default()
        },
        None => match crate::packages::python_locked(p, &from, &root) {
            Some(found) => Resolved {
                assumed: Some(format!(
                    "`{root}` is imported but no manifest declares it; version from the lockfile"
                )),
                package: Some(found),
                ..Default::default()
            },
            None => Resolved {
                unresolved: Some(format!(
                    "`import {root}` has no package in the repo's manifests"
                )),
                ..Default::default()
            },
        },
    }
}

fn near(from: &str, to: &str) -> bool {
    to.starts_with(dir_of(from))
}

pub(super) fn resolve(p: &mut Project, item: ItemId, r: &Ref) -> Resolved {
    let file = p.items[item].file;
    let head = r.path[0].clone();
    let mut seen = HashSet::new();
    if let Some(b) = p.items[item].uses.iter().find(|b| b.local == head).cloned() {
        return bound(p, file, &b, &r.path, &mut seen);
    }
    let local = named(p, file, &head);
    if !local.is_empty() {
        return Resolved {
            items: local,
            ..Default::default()
        };
    }
    let imported = p.sources[file]
        .bindings
        .iter()
        .position(|b| !b.glob && b.local == head);
    if let Some(j) = imported {
        // Several `import a.x` statements bind `a`: the longest one that the path follows is meant.
        let j = p.sources[file]
            .bindings
            .iter()
            .enumerate()
            .filter(|(_, b)| !b.glob && b.local == head && b.name.is_none() && !b.type_only)
            .filter(|(_, b)| {
                let segs: Vec<&str> = b.module.split('.').collect();
                r.path.len() >= segs.len() && r.path.iter().zip(&segs).all(|(a, b)| a == b)
            })
            .max_by_key(|(_, b)| b.module.len())
            .map_or(j, |(k, _)| k);
        let b = p.sources[file].bindings[j].clone();
        let mut found = bound(p, file, &b, &r.path, &mut seen);
        found.imports.push((file, j));
        return found;
    }
    if crate::closure::rules::get()
        .python
        .builtins
        .split_whitespace()
        .any(|b| b == head)
    {
        return Resolved::default();
    }
    let from = p.sources[file].path.clone();
    if r.soft {
        // A fixture declared in a conftest above the test.
        let mut dir = dir_of(&from).to_string();
        loop {
            let conftest = join(&dir, "conftest.py");
            if let Some(f) = p.file(&conftest) {
                let items = named(p, f, &head);
                if !items.is_empty() {
                    return Resolved {
                        items,
                        ..Default::default()
                    };
                }
            }
            if dir.is_empty() {
                return Resolved::default();
            }
            dir = dir_of(&dir).to_string();
        }
    }
    let globs: Vec<(usize, Binding)> = p.sources[file]
        .bindings
        .iter()
        .enumerate()
        .filter(|(_, b)| b.glob)
        .map(|(j, b)| (j, b.clone()))
        .collect();
    let mut outside = None;
    for (j, b) in globs {
        let found = targets(p, &from, &b.module);
        match found.first() {
            Some(t) => {
                let mut r2 = inside(p, &t.clone(), &r.path, &mut seen);
                if r2.unresolved.is_none() {
                    r2.imports.push((file, j));
                    return r2;
                }
            }
            None => outside = Some((j, b)),
        }
    }
    if let Some((j, b)) = outside {
        let root = b.module.split('.').next().unwrap_or("").to_string();
        let package = if is_stdlib(&root) {
            None
        } else {
            crate::packages::python_dependency(p, &from, &root)
        };
        return Resolved {
            imports: vec![(file, j)],
            package,
            assumed: Some(format!("`{head}` from `from {} import *`", b.module)),
            ..Default::default()
        };
    }
    Resolved {
        unresolved: Some("not declared, imported or a builtin".into()),
        ..Default::default()
    }
}
