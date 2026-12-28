//! TypeScript and JavaScript: top-level statements as items, names resolved through imports and exports.

use super::{
    Binding, FileId, Item, ItemId, Kind, Project, Ref, Resolved, children, dir_of, join, normalize,
    text_of, tokens,
};
use crate::graph::is_test;
use std::collections::HashSet;
use tree_sitter::Node;

fn listed(list: &str, name: &str) -> bool {
    list.split_whitespace().any(|w| w == name)
}

pub(crate) fn is_builtin(spec: &str) -> bool {
    spec.starts_with("node:")
        || spec.starts_with("bun:")
        || listed(
            &crate::closure::rules::get().typescript.node_builtins,
            spec.split('/').next().unwrap_or(spec),
        )
}

struct Walk<'t> {
    src: &'t str,
    item: Item,
}

impl Walk<'_> {
    fn text(&self, n: Node) -> String {
        text_of(n, self.src).to_string()
    }

    fn push(&mut self, path: Vec<String>, n: Node) {
        if path.is_empty() {
            return;
        }
        let r = Ref {
            line: n.start_position().row + 1,
            pos: n.start_byte(),
            path,
            soft: false,
        };
        self.item.refs.push(r);
    }

    fn chain(&self, n: Node) -> Option<Vec<String>> {
        match n.kind() {
            "identifier" | "type_identifier" => Some(vec![self.text(n)]),
            "member_expression" => {
                let mut p = self.chain(n.child_by_field_name("object")?)?;
                p.push(self.text(n.child_by_field_name("property")?));
                Some(p)
            }
            "nested_identifier" | "nested_type_identifier" => Some(
                self.text(n)
                    .split('.')
                    .map(|s| s.trim().to_string())
                    .collect(),
            ),
            _ => None,
        }
    }

    fn bind(&mut self, n: Node) {
        match n.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                self.item.locals.insert(self.text(n));
            }
            "pair_pattern" => {
                if let Some(v) = n.child_by_field_name("value") {
                    self.bind(v);
                }
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(l) = n.child_by_field_name("left") {
                    self.bind(l);
                }
                if let Some(r) = n.child_by_field_name("right") {
                    self.walk(r);
                }
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                for c in children(n) {
                    self.bind(c);
                }
            }
            "this" => {}
            _ => self.walk(n),
        }
    }

    fn walk(&mut self, n: Node) {
        match n.kind() {
            "comment"
            | "property_identifier"
            | "private_property_identifier"
            | "string"
            | "statement_identifier"
            | "regex"
            | "predefined_type" => {}
            "identifier" | "type_identifier" | "shorthand_property_identifier" => {
                let t = self.text(n);
                self.push(vec![t], n);
            }
            "member_expression" | "nested_identifier" | "nested_type_identifier" => {
                match self.chain(n) {
                    Some(p) => self.push(p, n),
                    None => {
                        if let Some(o) = n.child_by_field_name("object") {
                            self.walk(o);
                        }
                    }
                }
            }
            "jsx_opening_element" | "jsx_self_closing_element" | "jsx_closing_element" => {
                for c in children(n) {
                    if c.kind() == "identifier" {
                        // `<div>` is HTML; only a capitalised element is a part.
                        let t = self.text(c);
                        if t.starts_with(|c: char| c.is_ascii_uppercase()) {
                            self.push(vec![t], c);
                        }
                    } else {
                        self.walk(c);
                    }
                }
            }
            "variable_declarator" => {
                if let Some(name) = n.child_by_field_name("name") {
                    self.bind(name);
                }
                for f in ["type", "value"] {
                    if let Some(c) = n.child_by_field_name(f) {
                        self.walk(c);
                    }
                }
            }
            "required_parameter" | "optional_parameter" => {
                let pattern = n.child_by_field_name("pattern");
                if let Some(p) = pattern {
                    self.bind(p);
                }
                for c in children(n) {
                    if Some(c.id()) != pattern.map(|p| p.id()) {
                        self.walk(c);
                    }
                }
            }
            "arrow_function" => {
                if let Some(p) = n.child_by_field_name("parameter") {
                    self.bind(p);
                }
                for c in children(n) {
                    if Some(c.id()) != n.child_by_field_name("parameter").map(|p| p.id()) {
                        self.walk(c);
                    }
                }
            }
            "formal_parameters" => {
                for c in children(n) {
                    self.bind(c);
                }
            }
            "catch_clause" => {
                if let Some(p) = n.child_by_field_name("parameter") {
                    self.bind(p);
                }
                if let Some(b) = n.child_by_field_name("body") {
                    self.walk(b);
                }
            }
            "for_in_statement" => {
                if let Some(l) = n.child_by_field_name("left") {
                    self.bind(l);
                }
                for f in ["right", "body"] {
                    if let Some(c) = n.child_by_field_name(f) {
                        self.walk(c);
                    }
                }
            }
            "function_declaration"
            | "class_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "class"
            | "abstract_class_declaration"
            | "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration" => {
                let name = n.child_by_field_name("name");
                if let Some(name) = name {
                    self.item.locals.insert(self.text(name));
                }
                for c in children(n) {
                    if Some(c.id()) != name.map(|x| x.id()) {
                        self.walk(c);
                    }
                }
            }
            // `[k: string]: V`: the key's name binds nothing anyone reads.
            "index_signature" => {
                let name = n.child_by_field_name("name");
                for c in children(n) {
                    if Some(c.id()) != name.map(|x| x.id()) {
                        self.walk(c);
                    }
                }
            }
            "type_parameter" | "mapped_type_clause" => {
                let name = n.child_by_field_name("name");
                if let Some(name) = name {
                    self.item.locals.insert(self.text(name));
                }
                for c in children(n) {
                    if Some(c.id()) != name.map(|x| x.id()) {
                        self.walk(c);
                    }
                }
            }
            "infer_type" => {
                for c in children(n) {
                    self.item.locals.insert(self.text(c));
                }
            }
            "as_expression" => {
                // `x as const` names no type.
                for c in children(n) {
                    if !(c.kind() == "type_identifier" && self.text(c) == "const") {
                        self.walk(c);
                    }
                }
            }
            "call_expression" => {
                let f = n.child_by_field_name("function");
                if f.is_some_and(|f| f.kind() == "import") {
                    let t = self.text(n);
                    self.item
                        .ties
                        .insert(format!("loads a module at run time: {t}"));
                }
                for c in children(n) {
                    self.walk(c);
                }
            }
            "meta_property" => {
                self.item.ties.insert("reads `import.meta`".into());
            }
            _ => {
                for c in children(n) {
                    self.walk(c);
                }
            }
        }
    }
}

fn unquote(s: &str) -> String {
    s.trim_matches(['"', '\'', '`']).to_string()
}

fn imports(n: Node, src: &str) -> Vec<Binding> {
    let text = |x: Node| text_of(x, src).to_string();
    let Some(module) = n.child_by_field_name("source").map(|s| unquote(&text(s))) else {
        return Vec::new();
    };
    let type_only = tokens(n).iter().any(|t| t.kind() == "type");
    let base = Binding {
        module,
        type_only,
        line: n.start_position().row + 1,
        span: (n.start_byte(), n.end_byte()),
        ..Default::default()
    };
    let mut out = Vec::new();
    let Some(clause) = children(n)
        .into_iter()
        .find(|c| c.kind() == "import_clause")
    else {
        // `import './x'` runs it.
        out.push(Binding { ..base });
        return out;
    };
    for c in children(clause) {
        match c.kind() {
            "identifier" => out.push(Binding {
                local: text(c),
                name: Some("default".into()),
                ..base.clone()
            }),
            "namespace_import" => {
                if let Some(id) = c.named_child(0) {
                    out.push(Binding {
                        local: text(id),
                        ..base.clone()
                    });
                }
            }
            "named_imports" => {
                for s in children(c)
                    .into_iter()
                    .filter(|s| s.kind() == "import_specifier")
                {
                    let Some(name) = s.child_by_field_name("name").map(text) else {
                        continue;
                    };
                    let name = unquote(&name);
                    let local = s
                        .child_by_field_name("alias")
                        .map(text)
                        .unwrap_or_else(|| name.clone());
                    out.push(Binding {
                        local,
                        name: Some(name),
                        type_only: type_only || tokens(s).iter().any(|t| t.kind() == "type"),
                        ..base.clone()
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// `export { a, b as c } [from 'x']`, `export * from 'x'`.
fn reexports(n: Node, src: &str) -> Vec<Binding> {
    let text = |x: Node| text_of(x, src).to_string();
    let module = n
        .child_by_field_name("source")
        .map(|s| unquote(&text(s)))
        .unwrap_or_default();
    let base = Binding {
        module,
        vis: "export ".into(),
        type_only: tokens(n).iter().any(|t| t.kind() == "type"),
        line: n.start_position().row + 1,
        span: (n.start_byte(), n.end_byte()),
        ..Default::default()
    };
    let mut out = Vec::new();
    let mut clause = false;
    for c in children(n) {
        if c.kind() == "export_clause" {
            clause = true;
            for s in children(c) {
                let Some(name) = s.child_by_field_name("name").map(text) else {
                    continue;
                };
                let local = s
                    .child_by_field_name("alias")
                    .map(text)
                    .unwrap_or_else(|| name.clone());
                out.push(Binding {
                    local,
                    name: Some(name),
                    ..base.clone()
                });
            }
        }
        if c.kind() == "namespace_export" {
            clause = true;
            if let Some(id) = c.named_child(0) {
                out.push(Binding {
                    local: text(id),
                    ..base.clone()
                });
            }
        }
    }
    if !clause && !base.module.is_empty() {
        out.push(Binding { glob: true, ..base });
    }
    out
}

fn declared(n: Node, src: &str) -> Vec<String> {
    let text = |x: Node| text_of(x, src).to_string();
    match n.kind() {
        "lexical_declaration" | "variable_declaration" => {
            let mut out = Vec::new();
            for d in children(n) {
                if let Some(name) = d.child_by_field_name("name") {
                    let mut stack = vec![name];
                    while let Some(x) = stack.pop() {
                        match x.kind() {
                            "identifier" | "shorthand_property_identifier_pattern" => {
                                out.push(text(x));
                            }
                            "pair_pattern" => stack.extend(x.child_by_field_name("value")),
                            "assignment_pattern" | "object_assignment_pattern" => {
                                stack.extend(x.child_by_field_name("left"));
                            }
                            _ => stack.extend(children(x)),
                        }
                    }
                }
            }
            out
        }
        "ambient_declaration" => children(n)
            .into_iter()
            .flat_map(|c| declared(c, src))
            .collect(),
        _ => n
            .child_by_field_name("name")
            .map(text)
            .into_iter()
            .collect(),
    }
}

pub(super) fn read(p: &mut Project, file: FileId, root: Node) {
    let src = p.sources[file].text.clone();
    let path = p.sources[file].path.clone();
    let mut lead: Option<(usize, usize)> = None;
    for n in children(root) {
        match n.kind() {
            "comment" => {
                lead = match lead {
                    Some((start, row)) if n.start_position().row <= row + 1 => {
                        Some((start, n.end_position().row))
                    }
                    _ => Some((n.start_byte(), n.end_position().row)),
                };
                continue;
            }
            "import_statement" => {
                let found = imports(n, &src);
                p.sources[file].bindings.extend(found);
                lead = None;
                continue;
            }
            "hash_bang_line" => continue,
            _ => {}
        }
        let start = lead
            .filter(|&(_, row)| n.start_position().row <= row + 1)
            .map_or(n.start_byte(), |(s, _)| s);
        lead = None;
        let mut decl = n;
        let mut names = Vec::new();
        let mut exported = false;
        if n.kind() == "export_statement" {
            exported = true;
            let default = tokens(n).iter().any(|t| t.kind() == "default");
            match n.child_by_field_name("declaration") {
                Some(d) => {
                    decl = d;
                    names = declared(d, &src);
                    if default {
                        names.push("default".into());
                    }
                }
                None => match n.child_by_field_name("value") {
                    Some(v) if default => {
                        decl = v;
                        names.push("default".into());
                    }
                    _ => {
                        let found = reexports(n, &src);
                        p.sources[file].bindings.extend(found);
                        continue;
                    }
                },
            }
        } else {
            names = match n.kind() {
                "expression_statement" => {
                    // `namespace a {}` parses as a statement holding it.
                    n.named_child(0)
                        .filter(|c| c.kind() == "internal_module")
                        .map(|c| declared(c, &src))
                        .unwrap_or_default()
                }
                "if_statement" | "for_statement" | "try_statement" | "empty_statement" => {
                    Vec::new()
                }
                _ => declared(n, &src),
            };
        }
        let kind = match decl.kind() {
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "arrow_function" => Kind::Fn,
            "class_declaration" | "abstract_class_declaration" | "class" | "enum_declaration" => {
                Kind::Type
            }
            "interface_declaration" | "type_alias_declaration" => Kind::Trait,
            _ if names.is_empty() => Kind::Statement,
            _ => Kind::Value,
        };
        let mut item = Item::new(file, kind);
        item.start = start;
        item.end = n.end_byte();
        item.line = src[..start].matches('\n').count() + 1;
        item.end_line = n.end_position().row + 1;
        item.private = !exported;
        item.test = is_test(&path, names.first().map_or("", String::as_str), "");
        item.names = names.clone();
        let mut w = Walk { src: &src, item };
        w.walk(decl);
        // The names the item declares are not uses, and not locals that hide the file's own.
        for name in &names {
            w.item.locals.remove(name);
        }
        w.item
            .refs
            .retain(|r| !(r.path.len() == 1 && names.contains(&r.path[0])));
        let locals = w.item.locals.clone();
        w.item.refs.retain(|r| !locals.contains(&r.path[0]));
        p.add_item(w.item);
    }
}

fn named(p: &Project, file: FileId, name: &str) -> Vec<ItemId> {
    p.sources[file]
        .items
        .iter()
        .copied()
        .filter(|&i| p.items[i].names.iter().any(|n| n == name))
        .collect()
}

/// The repo file a specifier written in `from` names: relative paths as `map` resolves them, and the path
/// aliases of the nearest `tsconfig.json`.
pub(crate) fn target(p: &mut Project, from: &str, spec: &str) -> Option<String> {
    if let Some(found) = p.imports.get(&(from.to_string(), format!("ts:{spec}"))) {
        return found.first().cloned();
    }
    let candidates = |base: String| -> Vec<String> {
        let stem = [".js", ".jsx", ".mjs", ".ts", ".tsx"]
            .iter()
            .find_map(|e| base.strip_suffix(e))
            .unwrap_or(&base)
            .to_string();
        let mut c = vec![base.clone()];
        for e in ["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"] {
            c.push(format!("{stem}.{e}"));
        }
        for e in ["ts", "tsx", "js", "jsx"] {
            c.push(join(&base, &format!("index.{e}")));
        }
        c
    };
    let bases: Vec<String> = if spec.starts_with('.') {
        normalize(&join(dir_of(from), spec)).into_iter().collect()
    } else {
        let mut dir = dir_of(from).to_string();
        let mut out = Vec::new();
        loop {
            if let Some(config) = p.text(&join(&dir, "tsconfig.json")) {
                out = aliases(&config, &dir, spec);
                break;
            }
            if dir.is_empty() {
                break;
            }
            dir = dir_of(&dir).to_string();
        }
        out
    };
    bases
        .into_iter()
        .flat_map(candidates)
        .find(|c| p.files.contains(c))
}

fn aliases(config: &str, dir: &str, spec: &str) -> Vec<String> {
    // tsconfig allows comments and trailing commas; only the lines that are comments are dropped.
    let cleaned: String = config
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(",\n}", "\n}")
        .replace(",\n]", "\n]");
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&cleaned) else {
        return Vec::new();
    };
    let options = &v["compilerOptions"];
    let base = join(dir, options["baseUrl"].as_str().unwrap_or(""));
    let mut out = Vec::new();
    for (key, to) in options["paths"].as_object().into_iter().flatten() {
        let (head, tail) = key.split_once('*').unwrap_or((key, ""));
        let rest = spec.strip_prefix(head).and_then(|r| r.strip_suffix(tail));
        let Some(rest) = rest.filter(|r| key.contains('*') || r.is_empty()) else {
            continue;
        };
        for t in to.as_array().into_iter().flatten() {
            if let Some(t) = t.as_str() {
                out.extend(normalize(&join(&base, &t.replace('*', rest))));
            }
        }
    }
    out
}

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
            items: p.sources[file].items.clone(),
            ..Default::default()
        };
    };
    if !seen.insert((path.to_string(), head.clone())) {
        return Resolved {
            unresolved: Some("an export loop".into()),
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
        if b.module.is_empty() {
            // `export { a as b }` of a name of this file or of one it imports.
            let name = b.name.clone().unwrap_or_default();
            let mut again = vec![name];
            again.extend_from_slice(&rest[1..]);
            let mut r = inside(p, path, &again, seen);
            r.imports.push((file, j));
            return r;
        }
        let mut r = bound(p, file, &b, rest, seen);
        r.imports.push((file, j));
        return r;
    }
    let globs: Vec<(usize, Binding)> = p.sources[file]
        .bindings
        .iter()
        .enumerate()
        .filter(|(_, b)| b.glob)
        .map(|(j, b)| (j, b.clone()))
        .collect();
    for (j, b) in globs {
        if let Some(t) = target(p, path, &b.module) {
            let mut r = inside(p, &t, rest, seen);
            if r.unresolved.is_none() {
                r.imports.push((file, j));
                return r;
            }
        }
    }
    Resolved {
        unresolved: Some(format!("{path} exports no `{head}`")),
        ..Default::default()
    }
}

fn bound(
    p: &mut Project,
    file: FileId,
    b: &Binding,
    path: &[String],
    seen: &mut HashSet<(String, String)>,
) -> Resolved {
    let from = p.sources[file].path.clone();
    if let Some(t) = target(p, &from, &b.module) {
        return match &b.name {
            Some(name) => {
                let mut rest = vec![name.clone()];
                rest.extend_from_slice(&path[1..]);
                inside(p, &t, &rest, seen)
            }
            None => inside(p, &t, &path[1..], seen),
        };
    }
    if b.module.starts_with('.') {
        // A file that is no source: styles, JSON, pictures.
        return Resolved {
            unresolved: Some(format!("`{}` is not an indexed source file", b.module)),
            ..Default::default()
        };
    }
    if is_builtin(&b.module) {
        return Resolved::default();
    }
    match crate::packages::npm_dependency(p, &from, &b.module) {
        Some(found) => Resolved {
            package: Some(found),
            ..Default::default()
        },
        None => Resolved {
            unresolved: Some(format!("`{}` has no package in package.json", b.module)),
            ..Default::default()
        },
    }
}

pub(super) fn resolve(p: &mut Project, item: ItemId, r: &Ref) -> Resolved {
    let file = p.items[item].file;
    let head = r.path[0].clone();
    let mut seen = HashSet::new();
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
        .position(|b| b.vis.is_empty() && !b.glob && b.local == head);
    if let Some(j) = imported {
        let b = p.sources[file].bindings[j].clone();
        let mut found = bound(p, file, &b, &r.path, &mut seen);
        found.imports.push((file, j));
        return found;
    }
    if listed(&crate::closure::rules::get().typescript.globals, &head) {
        return Resolved::default();
    }
    Resolved {
        unresolved: Some("not declared, imported or a global".into()),
        ..Default::default()
    }
}
