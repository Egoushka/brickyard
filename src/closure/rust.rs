//! Rust: items of a file, the names each uses, and the module paths those names walk.

use super::{
    Binding, Closure, FileId, ImplBlock, Item, ItemId, Kind, Project, Ref, Resolved, Source,
    children, join, text_of, tokens,
};
use crate::graph::is_test;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use tree_sitter::Node;

fn listed(list: &str, name: &str) -> bool {
    list.split_whitespace().any(|w| w == name)
}

struct Walk<'t> {
    src: &'t str,
    item: Item,
}

impl Walk<'_> {
    fn text(&self, n: Node) -> String {
        text_of(n, self.src).to_string()
    }

    fn push(&mut self, path: Vec<String>, n: Node, soft: bool) {
        if path.is_empty() {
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

    /// `a::b::<T>::c` as segments; None for a path that is not one of plain names.
    fn path(&mut self, n: Node) -> Option<Vec<String>> {
        Some(match n.kind() {
            "identifier" | "type_identifier" | "crate" | "self" | "super" | "primitive_type"
            | "metavariable" => vec![self.text(n)],
            "scoped_identifier" | "scoped_type_identifier" => {
                let name = self.text(n.child_by_field_name("name")?);
                let mut p = match n.child_by_field_name("path") {
                    Some(p) => self.path(p)?,
                    None => Vec::new(),
                };
                p.push(name);
                p
            }
            "generic_type" | "generic_type_with_turbofish" | "generic_function" => {
                if let Some(a) = n.child_by_field_name("type_arguments") {
                    self.walk(a);
                }
                let inner = n
                    .child_by_field_name("type")
                    .or_else(|| n.child_by_field_name("function"))?;
                self.path(inner)?
            }
            _ => return None,
        })
    }

    fn bind(&mut self, p: Node) {
        match p.kind() {
            "identifier" | "shorthand_field_identifier" => {
                let t = self.text(p);
                // An upper-case name in a pattern is a constant being matched.
                if t.len() > 1
                    && t.chars()
                        .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
                {
                    self.push(vec![t], p, false);
                } else {
                    self.item.locals.insert(t);
                }
            }
            "scoped_identifier" => self.walk(p),
            "tuple_struct_pattern" | "struct_pattern" => {
                let ty = p.child_by_field_name("type");
                for c in children(p) {
                    if Some(c.id()) == ty.map(|t| t.id()) {
                        self.walk(c);
                    } else {
                        self.bind(c);
                    }
                }
            }
            "field_pattern" => match p.child_by_field_name("pattern") {
                Some(inner) => self.bind(inner),
                None => {
                    if let Some(n) = p.child_by_field_name("name") {
                        self.bind(n);
                    }
                }
            },
            "match_pattern" => {
                let guard = p.child_by_field_name("condition");
                for c in children(p) {
                    if Some(c.id()) == guard.map(|g| g.id()) {
                        self.walk(c);
                    } else {
                        self.bind(c);
                    }
                }
            }
            "range_pattern" | "const_block" => self.walk(p),
            "string_literal" | "integer_literal" | "char_literal" | "boolean_literal"
            | "negative_literal" | "float_literal" | "raw_string_literal" => {}
            _ => {
                for c in children(p) {
                    self.bind(c);
                }
            }
        }
    }

    fn walk(&mut self, root: Node) {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "line_comment"
                | "block_comment"
                | "lifetime"
                | "label"
                | "field_identifier"
                | "primitive_type"
                | "string_literal"
                | "raw_string_literal"
                | "self"
                | "super"
                | "visibility_modifier" => {
                    if n.kind() == "visibility_modifier" {
                        // `pub(in crate::a)` names a path; `pub(crate)` means the same wherever it lands.
                        for c in children(n) {
                            if c.kind() == "scoped_identifier" {
                                self.mark_crate(c);
                            }
                        }
                    }
                }
                "crate" => self.item.crate_tokens.push(n.start_byte()),
                "identifier" | "type_identifier" | "shorthand_field_identifier" => {
                    let t = self.text(n);
                    self.push(vec![t], n, false);
                }
                "scoped_identifier" | "scoped_type_identifier" => {
                    self.mark_crate(n);
                    match self.path(n) {
                        Some(p) => self.push(p, n, false),
                        None => stack.extend(children(n).into_iter().rev()),
                    }
                }
                "use_declaration" => {
                    let uses = bindings(n, self.src, String::new());
                    for b in &uses {
                        self.item.locals.remove(&b.local);
                    }
                    self.item.uses.extend(uses);
                    self.mark_crate(n);
                }
                "attribute_item" | "inner_attribute_item" => self.attribute(n),
                "macro_invocation" => {
                    if let Some(m) = n.child_by_field_name("macro") {
                        self.mark_crate(m);
                        if let Some(p) = self.path(m) {
                            if let [one] = p.as_slice() {
                                if !listed(&crate::closure::rules::get().rust.macros, one) {
                                    self.push(vec![one.clone()], m, false);
                                }
                                if matches!(one.as_str(), "write" | "writeln") {
                                    self.item.methods.insert("write_fmt".into());
                                }
                                if matches!(
                                    one.as_str(),
                                    "include_str" | "include_bytes" | "include"
                                ) {
                                    let t = self.text(n);
                                    self.item.ties.insert(format!("compiles in a file: {t}"));
                                }
                                if matches!(one.as_str(), "env" | "option_env") {
                                    let t = self.text(n);
                                    self.item
                                        .ties
                                        .insert(format!("reads the build environment: {t}"));
                                }
                            } else {
                                self.push(p, m, false);
                            }
                        }
                    }
                    for c in children(n) {
                        if c.kind() == "token_tree" {
                            self.token_tree(c);
                        }
                    }
                }
                "function_item" | "function_signature_item" => {
                    if let Some(name) = n.child_by_field_name("name") {
                        let t = self.text(name);
                        if n != root {
                            self.item.locals.insert(t);
                        }
                        stack.extend(
                            children(n)
                                .into_iter()
                                .filter(|c| c.id() != name.id())
                                .rev(),
                        );
                    }
                }
                "const_item" | "static_item" | "struct_item" | "enum_item" | "union_item"
                | "type_item" | "trait_item" | "mod_item" | "macro_definition"
                | "associated_type" | "enum_variant" | "field_declaration" => {
                    let name = n.child_by_field_name("name");
                    if let Some(name) = name
                        && n != root
                        && !matches!(n.kind(), "enum_variant" | "field_declaration")
                    {
                        self.item.locals.insert(self.text(name));
                    }
                    if n.kind() == "macro_definition" {
                        for c in children(n) {
                            if c.kind() == "macro_rule" {
                                for t in children(c) {
                                    if t.kind() == "token_tree" {
                                        self.token_tree(t);
                                    }
                                }
                            }
                        }
                    } else {
                        stack.extend(
                            children(n)
                                .into_iter()
                                .filter(|c| Some(c.id()) != name.map(|x| x.id()))
                                .rev(),
                        );
                    }
                }
                "type_parameters" => {
                    for p in children(n) {
                        match p.kind() {
                            "type_identifier" => {
                                self.item.locals.insert(self.text(p));
                                self.item.generics.insert(self.text(p));
                            }
                            "lifetime" | "lifetime_parameter" => {}
                            _ => {
                                let name = p
                                    .child_by_field_name("name")
                                    .or_else(|| p.child_by_field_name("left"));
                                if let Some(name) = name {
                                    self.item.locals.insert(self.text(name));
                                    self.item.generics.insert(self.text(name));
                                }
                                for c in children(p) {
                                    if Some(c.id()) != name.map(|x| x.id()) {
                                        stack.push(c);
                                    }
                                }
                            }
                        }
                    }
                }
                "parameter" | "let_declaration" | "let_condition" | "for_expression"
                | "match_arm" => {
                    let pattern = n.child_by_field_name("pattern");
                    if let Some(p) = pattern {
                        self.bind(p);
                    }
                    stack.extend(
                        children(n)
                            .into_iter()
                            .filter(|c| Some(c.id()) != pattern.map(|p| p.id()))
                            .rev(),
                    );
                }
                "closure_parameters" => {
                    for c in children(n) {
                        if c.kind() == "parameter" {
                            stack.push(c);
                        } else {
                            self.bind(c);
                        }
                    }
                }
                "call_expression" => {
                    let mut f = n.child_by_field_name("function");
                    if let Some(g) = f.filter(|f| f.kind() == "generic_function") {
                        f = g.child_by_field_name("function");
                    }
                    if let Some(f) = f
                        && f.kind() == "field_expression"
                        && let Some(field) = f.child_by_field_name("field")
                    {
                        self.item.methods.insert(self.text(field));
                    }
                    stack.extend(children(n).into_iter().rev());
                }
                "field_initializer" => {
                    if let Some(v) = n.child_by_field_name("value") {
                        stack.push(v);
                    }
                }
                _ => stack.extend(children(n).into_iter().rev()),
            }
        }
    }

    fn mark_crate(&mut self, n: Node) {
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            if n.kind() == "crate" {
                self.item.crate_tokens.push(n.start_byte());
            }
            stack.extend(tokens(n));
        }
    }

    /// Inside a macro's arguments there is no syntax tree, only tokens.
    fn token_tree(&mut self, tree: Node) {
        let toks = tokens(tree);
        let mut i = 0;
        while i < toks.len() {
            let t = toks[i];
            match t.kind() {
                "token_tree" | "token_tree_pattern" | "token_repetition" => self.token_tree(t),
                "string_literal" | "raw_string_literal" => {
                    for name in captured(text_of(t, self.src)) {
                        self.push(vec![name], t, true);
                    }
                }
                "identifier" | "type_identifier" | "crate" | "self" | "super" => {
                    let before = i.checked_sub(1).map(|j| toks[j].kind());
                    let mut path = vec![self.text(t)];
                    if t.kind() == "crate" {
                        self.item.crate_tokens.push(t.start_byte());
                    }
                    let mut j = i + 1;
                    while toks.get(j).is_some_and(|x| x.kind() == "::")
                        && toks.get(j + 1).is_some_and(|x| {
                            matches!(x.kind(), "identifier" | "type_identifier" | "super")
                        })
                    {
                        path.push(self.text(toks[j + 1]));
                        j += 2;
                    }
                    let after = toks.get(j).map(|x| text_of(*x, self.src));
                    if before == Some(".") {
                        if after.is_some_and(|a| a.starts_with('(')) {
                            self.item.methods.insert(path.swap_remove(0));
                        }
                    } else if before != Some("$")
                        // `name: value` and `name = value` are keys of the macro, not names of ours.
                        && !(path.len() == 1 && matches!(after, Some(":" | "=")))
                        && !(path.len() == 1 && matches!(path[0].as_str(), "self" | "super" | "crate"))
                    {
                        // A lone lower-case word in a macro's own syntax may be anything.
                        let soft = path.len() == 1;
                        self.push(path, t, soft);
                    }
                    i = j;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn attribute(&mut self, n: Node) {
        let Some(a) = children(n).into_iter().find(|c| c.kind() == "attribute") else {
            return;
        };
        let kids = children(a);
        let Some(&head) = kids.first() else { return };
        let Some(path) = self.path(head) else { return };
        let root = path[0].clone();
        if !listed(&crate::closure::rules::get().rust.attributes, &root) {
            if path.len() > 1 {
                self.push(path.clone(), head, false);
            } else {
                // A helper attribute of a derive (`#[serde(..)]`, `#[arg(..)]`) is explained by the derive.
                self.push(path.clone(), head, true);
            }
        }
        for c in kids.iter().skip(1) {
            if c.kind() == "token_tree" {
                if root == "derive" || root == "cfg_attr" {
                    // `cfg_attr(predicate, attributes)`: the predicate names no code.
                    let from = if root == "cfg_attr" {
                        children(*c)
                            .into_iter()
                            .find(|x| x.kind() == ",")
                            .map_or(c.end_byte(), |x| x.end_byte())
                    } else {
                        c.start_byte()
                    };
                    for t in tokens(*c).into_iter().filter(|t| t.start_byte() >= from) {
                        if t.kind() == "identifier"
                            && !listed(
                                &crate::closure::rules::get().rust.attributes,
                                text_of(t, self.src),
                            )
                        {
                            let prev = t.prev_sibling().map(|p| p.kind());
                            let next = t.next_sibling().map(|p| p.kind());
                            if next == Some("::") {
                                continue;
                            }
                            let mut p = vec![self.text(t)];
                            if prev == Some("::")
                                && let Some(head) = t.prev_sibling().and_then(|s| s.prev_sibling())
                            {
                                p.insert(0, self.text(head));
                            }
                            self.push(p, t, false);
                        }
                    }
                } else {
                    self.attribute_args(*c);
                }
            }
        }
    }

    /// Only values can name code: `default = "path::f"`, `value_parser = f`, `a::B`.
    fn attribute_args(&mut self, tree: Node) {
        let toks = tokens(tree);
        for (i, &t) in toks.iter().enumerate() {
            let after_eq = i >= 2 && toks[i - 1].kind() == "=";
            match t.kind() {
                "token_tree" => self.attribute_args(t),
                "string_literal" if after_eq => {
                    let key = text_of(toks[i - 2], self.src);
                    if matches!(
                        key,
                        "default"
                            | "with"
                            | "deserialize_with"
                            | "serialize_with"
                            | "skip_serializing_if"
                            | "remote"
                    ) {
                        let path: Vec<String> = text_of(t, self.src)
                            .trim_matches('"')
                            .split("::")
                            .map(str::to_string)
                            .collect();
                        self.push(path, t, key == "default" || key == "with");
                    }
                }
                "identifier" if after_eq && toks.get(i + 1).is_none_or(|x| x.kind() != "::") => {
                    self.push(vec![self.text(t)], t, true);
                }
                "identifier" if toks.get(i + 1).is_some_and(|x| x.kind() == "::") => {
                    let mut p = vec![self.text(t)];
                    let mut j = i + 1;
                    while toks.get(j).is_some_and(|x| x.kind() == "::") && j + 1 < toks.len() {
                        p.push(self.text(toks[j + 1]));
                        j += 2;
                    }
                    if i == 0 || toks[i - 1].kind() != "::" {
                        self.push(p, t, true);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Names a format string captures: `{name}` and `{name:?}`.
fn captured(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(at) = rest.find('{') {
        rest = &rest[at + 1..];
        if let Some(r) = rest.strip_prefix('{') {
            rest = r;
            continue;
        }
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && rest[name.len()..].starts_with([':', '}'])
        {
            out.push(name);
        }
    }
    out
}

/// The names a `use` statement binds.
fn bindings(n: Node, src: &str, attrs: String) -> Vec<Binding> {
    let vis = children(n)
        .into_iter()
        .find(|c| c.kind() == "visibility_modifier")
        .map(|v| format!("{} ", text_of(v, src)))
        .unwrap_or_default();
    let mut out = Vec::new();
    let Some(arg) = n.child_by_field_name("argument") else {
        return out;
    };
    let base = Binding {
        vis,
        attrs,
        line: n.start_position().row + 1,
        span: (n.start_byte(), n.end_byte()),
        ..Default::default()
    };
    use_tree(arg, src, &mut Vec::new(), &base, &mut out);
    out
}

fn segments(n: Node, src: &str) -> Vec<String> {
    text_of(n, src)
        .split("::")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn use_tree(n: Node, src: &str, prefix: &mut Vec<String>, base: &Binding, out: &mut Vec<Binding>) {
    let mut bind = |path: Vec<String>, alias: Option<String>| {
        let Some((last, head)) = path.split_last() else {
            return;
        };
        // `a::{self}` binds `a`.
        let (last, head) = match head.split_last() {
            Some((l, h)) if last == "self" => (l, h),
            _ => (last, head),
        };
        out.push(Binding {
            local: alias.unwrap_or_else(|| last.clone()),
            module: head.join("::"),
            name: Some(last.clone()),
            ..base.clone()
        });
    };
    match n.kind() {
        "use_as_clause" => {
            let mut p = prefix.clone();
            if let Some(path) = n.child_by_field_name("path") {
                p.extend(segments(path, src));
            }
            let alias = n
                .child_by_field_name("alias")
                .map(|a| text_of(a, src).to_string());
            bind(p, alias);
        }
        "use_wildcard" => {
            let mut p = prefix.clone();
            if let Some(path) = n.named_child(0) {
                p.extend(segments(path, src));
            }
            out.push(Binding {
                module: p.join("::"),
                glob: true,
                ..base.clone()
            });
        }
        "use_list" => {
            for c in children(n) {
                use_tree(c, src, prefix, base, out);
            }
        }
        "scoped_use_list" => {
            let depth = prefix.len();
            if let Some(path) = n.child_by_field_name("path") {
                prefix.extend(segments(path, src));
            }
            if let Some(list) = n.child_by_field_name("list") {
                use_tree(list, src, prefix, base, out);
            }
            prefix.truncate(depth);
        }
        _ => {
            let mut p = prefix.clone();
            p.extend(segments(n, src));
            bind(p, None);
        }
    }
}

pub(super) fn read(p: &mut Project, file: FileId, root: Node) {
    let src = p.sources[file].text.clone();
    read_items(p, file, &src, root);
}

fn read_items(p: &mut Project, file: FileId, src: &str, root: Node) {
    let mut lead: Vec<Node> = Vec::new();
    for n in children(root) {
        match n.kind() {
            "attribute_item" => {
                lead.push(n);
                continue;
            }
            "line_comment" | "block_comment" => {
                let t = text_of(n, src);
                if !t.starts_with("//!") && !t.starts_with("/*!") {
                    lead.push(n);
                }
                continue;
            }
            _ => {}
        }
        // Only what sits directly on the item belongs to it: a blank line parts a comment from what follows.
        let mut start = n;
        let mut keep = 0;
        for (i, l) in lead.iter().enumerate().rev() {
            let gap = src.get(l.end_byte()..start.start_byte()).unwrap_or("x");
            let blank =
                gap.matches('\n').count() > usize::from(!src[..l.end_byte()].ends_with('\n'));
            if l.kind() != "attribute_item" && blank {
                break;
            }
            start = *l;
            keep = lead.len() - i;
        }
        let attrs: Vec<Node> = lead.split_off(lead.len() - keep).into_iter().collect();
        lead.clear();
        let attr_text: String = attrs
            .iter()
            .filter(|a| a.kind() == "attribute_item")
            .map(|a| format!("{}\n", text_of(*a, src)))
            .collect();
        let testish = attr_text.contains("cfg(test)")
            || attr_text.contains("#[test]")
            || attr_text.contains("::test]")
            || attr_text.contains("::test(");
        read_item(
            p,
            file,
            src,
            n,
            start.start_byte(),
            &attrs,
            &attr_text,
            testish,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn read_item(
    p: &mut Project,
    file: FileId,
    src: &str,
    n: Node,
    start: usize,
    attrs: &[Node],
    attr_text: &str,
    testish: bool,
) {
    let name = n
        .child_by_field_name("name")
        .map(|x| text_of(x, src).to_string());
    let line = src[..start].matches('\n').count() + 1;
    let end_line = n.end_position().row + 1;
    let private = !children(n)
        .iter()
        .any(|c| c.kind() == "visibility_modifier");
    let path = p.sources[file].path.clone();
    let make = |kind: Kind, names: Vec<String>| {
        let mut item = Item::new(file, kind);
        item.start = start;
        item.end = n.end_byte();
        item.line = line;
        item.end_line = end_line;
        item.private = private;
        item.test = testish
            || p.sources[file].parent.is_some()
            || is_test(&path, names.first().map_or("", String::as_str), "");
        item.names = names;
        item
    };
    let item = match n.kind() {
        "use_declaration" => {
            let found = bindings(n, src, attr_text.to_string());
            p.sources[file].bindings.extend(found);
            return;
        }
        "mod_item" => {
            let Some(name) = name else { return };
            let Some(body) = n.child_by_field_name("body") else {
                p.sources[file].mods.push(name);
                return;
            };
            if testish && p.sources[file].parent.is_none() {
                let mut test = Source::new(&format!("{path}#{name}"), src.to_string());
                test.parent = Some(file);
                test.module_head = format!("{attr_text}mod {name} {{");
                let id = p.sources.len();
                p.sources.push(test);
                read_items(p, id, src, body);
                return;
            }
            make(Kind::Module, vec![name])
        }
        "impl_item" => {
            read_impl(p, file, src, n, start, attrs, testish);
            return;
        }
        "function_item" => make(Kind::Fn, name.into_iter().collect()),
        "struct_item" | "enum_item" | "union_item" | "type_item" => {
            make(Kind::Type, name.into_iter().collect())
        }
        "trait_item" => make(Kind::Trait, name.into_iter().collect()),
        "const_item" | "static_item" | "macro_definition" => {
            make(Kind::Value, name.into_iter().collect())
        }
        "foreign_mod_item" => {
            let mut names = Vec::new();
            if let Some(body) = n.child_by_field_name("body") {
                for c in children(body) {
                    if let Some(x) = c.child_by_field_name("name") {
                        names.push(text_of(x, src).to_string());
                    }
                }
            }
            make(Kind::Value, names)
        }
        "macro_invocation" | "expression_statement" => {
            // `thread_local!` and `lazy_static!` declare statics in their arguments.
            let words: Vec<&str> = text_of(n, src)
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|w| !w.is_empty())
                .collect();
            let names: Vec<String> = words
                .windows(2)
                .filter(|w| matches!(w[0], "static" | "ref") && !matches!(w[1], "ref" | "mut"))
                .map(|w| w[1].to_string())
                .collect();
            make(Kind::Statement, names)
        }
        _ => return,
    };
    let mut w = Walk { src, item };
    for &a in attrs.iter().filter(|a| a.kind() == "attribute_item") {
        w.attribute(a);
    }
    w.walk(n);
    if n.kind() == "trait_item"
        && let Some(body) = n.child_by_field_name("body")
    {
        for c in children(body) {
            if let Some(x) = c.child_by_field_name("name") {
                w.item.declares.insert(text_of(x, src).to_string());
            }
        }
    }
    p.add_item(w.item);
}

/// The last name of a type: `Vec<T>` is `Vec`, `&'a a::Store` is `Store`.
fn base_name(n: Node, src: &str) -> String {
    match n.kind() {
        "generic_type" => n
            .child_by_field_name("type")
            .map_or_else(String::new, |t| base_name(t, src)),
        "scoped_type_identifier" => n
            .child_by_field_name("name")
            .map_or_else(String::new, |t| base_name(t, src)),
        "reference_type" | "pointer_type" => n
            .child_by_field_name("type")
            .map_or_else(String::new, |t| base_name(t, src)),
        _ => text_of(n, src).to_string(),
    }
}

fn read_impl(
    p: &mut Project,
    file: FileId,
    src: &str,
    n: Node,
    start: usize,
    attrs: &[Node],
    testish: bool,
) {
    let (Some(ty), Some(body)) = (n.child_by_field_name("type"), n.child_by_field_name("body"))
    else {
        return;
    };
    let owner = base_name(ty, src);
    let of_trait = n.child_by_field_name("trait");
    let test = testish || p.sources[file].parent.is_some();
    // What the header names (`impl<T: Bound> Wrapper<T> where ..`) is needed by whatever is taken from it.
    let header = |w: &mut Walk| {
        for &a in attrs.iter().filter(|a| a.kind() == "attribute_item") {
            w.attribute(a);
        }
        for c in children(n) {
            if c.id() != body.id() && c.kind() == "type_parameters" {
                w.walk(c);
            }
        }
        for c in children(n) {
            if c.id() != body.id() && c.kind() != "type_parameters" {
                w.walk(c);
            }
        }
    };
    if let Some(t) = of_trait {
        let mut item = Item::new(file, Kind::Impl);
        item.start = start;
        item.end = n.end_byte();
        item.line = src[..start].matches('\n').count() + 1;
        item.end_line = n.end_position().row + 1;
        item.owner = Some(owner.clone());
        item.trait_name = Some(base_name(t, src));
        item.test = test;
        let mut w = Walk { src, item };
        header(&mut w);
        w.walk(body);
        p.add_item(w.item);
        return;
    }
    let block = p.sources[file].blocks.len();
    let open = body.start_byte() + 1;
    p.sources[file].blocks.push(ImplBlock {
        header: (start, open),
    });
    let mut lead: Option<Node> = None;
    let mut inner_attrs: Vec<Node> = Vec::new();
    for c in children(body) {
        match c.kind() {
            "attribute_item" => {
                lead.get_or_insert(c);
                inner_attrs.push(c);
            }
            "line_comment" | "block_comment" => {
                lead.get_or_insert(c);
            }
            _ => {
                let Some(name) = c.child_by_field_name("name") else {
                    lead = None;
                    inner_attrs.clear();
                    continue;
                };
                let first = lead.take().unwrap_or(c);
                let mut item = Item::new(file, Kind::Member);
                item.start = first.start_byte();
                item.end = c.end_byte();
                item.line = first.start_position().row + 1;
                item.end_line = c.end_position().row + 1;
                item.names = vec![text_of(name, src).to_string()];
                item.owner = Some(owner.clone());
                item.block = Some(block);
                item.private = !children(c)
                    .iter()
                    .any(|x| x.kind() == "visibility_modifier");
                item.test = test;
                let mut w = Walk { src, item };
                header(&mut w);
                for &a in &inner_attrs {
                    w.attribute(a);
                }
                w.walk(c);
                inner_attrs.clear();
                p.add_item(w.item);
            }
        }
    }
}

/// How a file sits in its crate: the package directory, whether it is its own crate (a test, an example,
/// a binary) and its module path.
struct Place {
    pkg: String,
    own_crate: bool,
    module: Vec<String>,
}

fn place(p: &Project, file: FileId) -> Place {
    let s = &p.sources[file];
    let path = s.real_path();
    let pkg = p.package_dir(path, "cargo");
    let rel = path
        .strip_prefix(&pkg)
        .unwrap_or(path)
        .trim_start_matches('/');
    let mut segs: Vec<&str> = rel.trim_end_matches(".rs").split('/').collect();
    let mut own_crate = false;
    match segs.first().copied() {
        Some("src") => {
            segs.remove(0);
            if segs.first() == Some(&"bin") {
                own_crate = true;
                segs.drain(..segs.len().min(2));
            } else if segs.len() == 1 && matches!(segs[0], "lib" | "main") {
                segs.clear();
            }
        }
        Some("tests" | "examples" | "benches") => {
            own_crate = true;
            segs.drain(..segs.len().min(2));
        }
        _ => {}
    }
    if segs.last() == Some(&"mod") {
        segs.pop();
    }
    let mut module: Vec<String> = segs.iter().map(|s| s.to_string()).collect();
    if let Some((_, inline)) = s.path.split_once('#') {
        module.push(inline.to_string());
    }
    Place {
        pkg,
        own_crate,
        module,
    }
}

fn module_file(p: &Project, pkg: &str, module: &[String]) -> Option<String> {
    let src = join(pkg, "src");
    if module.is_empty() {
        return [join(&src, "lib.rs"), join(&src, "main.rs")]
            .into_iter()
            .find(|c| p.files.contains(c));
    }
    let base = join(&src, &module.join("/"));
    [format!("{base}.rs"), format!("{base}/mod.rs")]
        .into_iter()
        .find(|c| p.files.contains(c))
}

/// Crates of this repo by the name code calls them.
fn sibling(p: &Project, name: &str) -> Option<String> {
    p.modules
        .iter()
        .find(|(_, n, k)| k == "cargo" && n.replace('-', "_") == name)
        .map(|(d, _, _)| d.clone())
}

fn named(p: &Project, file: FileId, name: &str) -> Vec<ItemId> {
    p.sources[file]
        .items
        .iter()
        .copied()
        .filter(|&i| p.items[i].names.iter().any(|n| n == name))
        .filter(|&i| !matches!(p.items[i].kind, Kind::Member | Kind::Impl))
        .collect()
}

fn full(b: &Binding) -> Vec<String> {
    let mut v: Vec<String> = b
        .module
        .split("::")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    v.extend(b.name.clone());
    v
}

/// Walk `segs` from the root of the library of `pkg`.
fn walk_crate(
    p: &mut Project,
    pkg: &str,
    segs: &[String],
    seen: &mut HashSet<(FileId, Vec<String>)>,
) -> Option<Resolved> {
    let mut module: Vec<String> = Vec::new();
    let mut at = module_file(p, pkg, &module)?;
    for (i, seg) in segs.iter().enumerate() {
        let mut next = module.clone();
        next.push(seg.clone());
        let file = p.file(&at)?;
        if let Some(child) = module_file(p, pkg, &next) {
            module = next;
            at = child;
            continue;
        }
        let items = named(p, file, seg);
        if !items.is_empty() {
            return Some(Resolved {
                items,
                member: segs.get(i + 1).cloned(),
                ..Default::default()
            });
        }
        // Passed on by this file: `pub use deeper::Name`.
        let through: Vec<(usize, Binding)> = p.sources[file]
            .bindings
            .iter()
            .enumerate()
            .filter(|(_, b)| b.local == *seg || b.glob)
            .map(|(j, b)| (j, b.clone()))
            .collect();
        let mut globs = through.clone();
        globs.sort_by_key(|(_, b)| b.glob);
        for (j, b) in globs {
            if !seen.insert((file, vec![b.module.clone(), b.local.clone(), seg.clone()])) {
                continue;
            }
            let mut path = full(&b);
            path.extend_from_slice(&segs[if b.glob { i } else { i + 1 }..]);
            let found = resolve_path(p, file, &path, None, seen);
            if found.unresolved.is_none() && !(b.glob && found.items.is_empty()) {
                let mut found = found;
                found.imports.push((file, j));
                return Some(found);
            }
        }
        return None;
    }
    Some(Resolved::default())
}

/// What `path` names when written in `file`.
fn resolve_path(
    p: &mut Project,
    file: FileId,
    path: &[String],
    item: Option<ItemId>,
    seen: &mut HashSet<(FileId, Vec<String>)>,
) -> Resolved {
    let head = path[0].as_str();
    let here = place(p, file);
    let not_found = |why: String| Resolved {
        unresolved: Some(why),
        ..Default::default()
    };
    if head == "Self" {
        let Some(owner) = item.and_then(|i| p.items[i].owner.clone()) else {
            return Resolved::default();
        };
        let mut r = resolve_path(p, file, &[owner], None, seen);
        r.member = path.get(1).cloned();
        return r;
    }
    if let Some(i) = item {
        let it = &p.items[i];
        if it.generics.contains(head) {
            return Resolved::default();
        }
        if path.len() == 1 && it.locals.contains(head) && named(p, file, head).is_empty() {
            return Resolved::default();
        }
        // A `use` inside the item binds the name for it.
        if let Some(b) = it.uses.iter().find(|b| b.local == head).cloned() {
            let mut full_path = full(&b);
            if full_path.first().map(String::as_str) != Some(head) || full_path.len() > 1 {
                full_path.extend_from_slice(&path[1..]);
                let mut r = resolve_path(p, file, &full_path, None, seen);
                if let Some(u) = &r.unresolved {
                    r.unresolved = Some(u.clone());
                }
                return r;
            }
        }
        if it.kind == Kind::Module && head == "super" {
            return resolve_path(p, file, &path[1..], None, seen);
        }
    }
    let local = named(p, file, head);
    if !local.is_empty() {
        return Resolved {
            items: local,
            member: path.get(1).cloned(),
            ..Default::default()
        };
    }
    let bound = p.sources[file]
        .bindings
        .iter()
        .position(|b| !b.glob && b.local == head);
    if let Some(j) = bound {
        let b = p.sources[file].bindings[j].clone();
        let mut full_path = full(&b);
        full_path.extend_from_slice(&path[1..]);
        // `use serde_json;` and `use atomic_enum::atomic_enum;` start at the crate itself, not at this binding.
        if full(&b).first().is_some_and(|f| f == head) {
            if let Some(dir) = sibling(p, head)
                && full_path.len() > 1
            {
                let mut r = walk_crate(p, &dir, &full_path[1..], seen).unwrap_or_else(|| {
                    not_found(format!(
                        "no `{}` in crate `{head}`",
                        full_path[1..].join("::")
                    ))
                });
                r.imports.push((file, j));
                return r;
            }
            return external_or_std(p, &here.pkg, &full_path, Some((file, j)));
        }
        // Each binding is followed once: two that name each other would grow the path for ever.
        if !seen.insert((file, vec![format!("use {j}")])) {
            return not_found("an import loop".into());
        }
        let mut r = resolve_path(p, file, &full_path, None, seen);
        r.imports.push((file, j));
        return r;
    }
    if matches!(head, "crate" | "self" | "super") {
        let mut module = here.module.clone();
        let mut rest = &path[1..];
        match head {
            "crate" => module.clear(),
            "super" => {
                module.pop();
                while rest.first().map(String::as_str) == Some("super") {
                    module.pop();
                    rest = &rest[1..];
                }
            }
            _ => {}
        }
        // Above an inline test module is the file it sits in.
        if let Some(parent) = p.sources[file].parent
            && head == "super"
            && !rest.is_empty()
        {
            return resolve_path(p, parent, rest, None, seen);
        }
        if rest.is_empty() {
            return Resolved::default();
        }
        if here.own_crate {
            return not_found(format!("`{head}::` in a file that is its own crate"));
        }
        module.extend_from_slice(rest);
        return walk_crate(p, &here.pkg, &module, seen)
            .unwrap_or_else(|| not_found(format!("no `{}` in the crate", module.join("::"))));
    }
    // A test module written inline is a source of its own, reached by its name from the file around it.
    if path.len() > 1
        && let Some(inline) = (0..p.sources.len()).find(|&s| {
            p.sources[s].parent == Some(file)
                && p.sources[s]
                    .path
                    .rsplit_once('#')
                    .is_some_and(|(_, n)| n == head)
        })
    {
        let items = named(p, inline, &path[1]);
        if !items.is_empty() {
            return Resolved {
                items,
                ..Default::default()
            };
        }
    }
    let mut child = here.module.clone();
    child.push(head.to_string());
    if !here.own_crate
        && p.sources[file].mods.iter().any(|m| m == head)
        && module_file(p, &here.pkg, &child).is_some()
    {
        child.extend_from_slice(&path[1..]);
        return walk_crate(p, &here.pkg, &child, seen)
            .unwrap_or_else(|| not_found(format!("no `{}` in the crate", child.join("::"))));
    }
    if matches!(head, "std" | "core" | "alloc" | "proc_macro")
        || (path.len() > 1 && listed(&crate::closure::rules::get().rust.prelude, head))
    {
        return Resolved::default();
    }
    if let Some(dir) = sibling(p, head) {
        let pos_prefix = head.to_string();
        if path.len() == 1 {
            return Resolved {
                sibling: Some((0, pos_prefix)),
                ..Default::default()
            };
        }
        let mut r = walk_crate(p, &dir, &path[1..], seen).unwrap_or_else(|| {
            not_found(format!("no `{}` in crate `{head}`", path[1..].join("::")))
        });
        r.sibling = Some((0, pos_prefix));
        return r;
    }
    if let Some(pkg) = crate::packages::cargo_dependency(p, &here.pkg, head) {
        return Resolved {
            package: Some(pkg),
            ..Default::default()
        };
    }
    if listed(&crate::closure::rules::get().rust.prelude, head)
        || listed(&crate::closure::rules::get().rust.macros, head)
    {
        return Resolved::default();
    }
    // Globs: one inside the repo can be looked into; one from outside can only be believed.
    let globs: Vec<(usize, Binding)> = p.sources[file]
        .bindings
        .iter()
        .enumerate()
        .filter(|(_, b)| b.glob)
        .map(|(j, b)| (j, b.clone()))
        .collect();
    let mut outside = Vec::new();
    for (j, b) in globs {
        let mut full_path = full(&b);
        let inside = matches!(
            full_path.first().map(String::as_str),
            Some("crate" | "self" | "super")
        ) || full_path
            .first()
            .is_some_and(|f| sibling(p, f).is_some() || p.sources[file].mods.contains(f));
        if !inside {
            outside.push((j, b));
            continue;
        }
        let target = if let (Some(parent), ["super"]) = (
            p.sources[file].parent,
            full_path
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice(),
        ) {
            Some((parent, path.to_vec()))
        } else {
            full_path.extend_from_slice(path);
            None
        };
        let (from, segs) = target.unwrap_or((file, full_path));
        if !seen.insert((from, segs.clone())) {
            continue;
        }
        let mut r = resolve_path(p, from, &segs, None, seen);
        if r.unresolved.is_none()
            && (!r.items.is_empty() || r.package.is_some() || !r.imports.is_empty())
        {
            // The glob of a test module over its own file needs no line of its own.
            r.imports.push((file, j));
            return r;
        }
    }
    let exported: Vec<ItemId> = (0..p.items.len())
        .filter(|&i| {
            p.items[i].kind == Kind::Value
                && p.items[i].names.iter().any(|n| n == head)
                && p.sources[p.items[i].file].text[p.items[i].start..p.items[i].end]
                    .contains("macro_rules!")
        })
        .collect();
    if !exported.is_empty() {
        return Resolved {
            items: exported,
            ..Default::default()
        };
    }
    if let Some((j, b)) = outside.first() {
        let first = full(b).first().cloned().unwrap_or_default();
        let mut r = external_or_std(p, &here.pkg, std::slice::from_ref(&first), Some((file, *j)));
        r.assumed = Some(format!("`{head}` from `use {}::*`", b.module));
        return r;
    }
    let elsewhere = p
        .sources
        .iter()
        .find(|s| {
            s.items
                .iter()
                .any(|&i| p.items[i].names.iter().any(|n| n == head))
        })
        .map(|s| format!("; {} declares one that is not imported here", s.path));
    not_found(format!(
        "not declared, imported or a package of this crate{}",
        elsewhere.unwrap_or_default()
    ))
}

fn external_or_std(
    p: &mut Project,
    pkg: &str,
    path: &[String],
    import: Option<(FileId, usize)>,
) -> Resolved {
    let head = path[0].as_str();
    let mut r = Resolved {
        imports: import.into_iter().collect(),
        ..Default::default()
    };
    if matches!(head, "std" | "core" | "alloc" | "proc_macro")
        || listed(&crate::closure::rules::get().rust.prelude, head)
    {
        return r;
    }
    match crate::packages::cargo_dependency(p, pkg, head) {
        Some(found) => r.package = Some(found),
        None => r.unresolved = Some(format!("`{head}` is not a dependency in the manifest")),
    }
    r
}

pub(super) fn resolve(p: &mut Project, item: ItemId, r: &Ref) -> Resolved {
    let file = p.items[item].file;
    let mut found = resolve_path(p, file, &r.path, Some(item), &mut HashSet::new());
    // A guess from inside a string or a macro's syntax is kept only when it turns out to be code.
    if r.soft && (found.unresolved.is_some() || found.assumed.is_some()) {
        return Resolved::default();
    }
    if let Some((pos, _)) = found.sibling.as_mut() {
        *pos = r.pos;
    }
    found
}

/// Impl items of a package by the type or trait they name.
fn impls_of(p: &mut Project, pkg: &str) {
    if p.impls.contains_key(pkg) {
        return;
    }
    let src = join(pkg, "src");
    let paths: Vec<String> = p
        .files
        .iter()
        .filter(|f| f.ends_with(".rs") && f.starts_with(&format!("{src}/")))
        .cloned()
        .collect();
    let mut out: std::collections::HashMap<String, Vec<ItemId>> = Default::default();
    for path in paths {
        let Some(f) = p.file(&path) else { continue };
        for &i in &p.sources[f].items {
            let it = &p.items[i];
            if it.test || !matches!(it.kind, Kind::Impl | Kind::Member) {
                continue;
            }
            if let Some(o) = &it.owner {
                out.entry(o.clone()).or_default().push(i);
            }
            if let Some(t) = &it.trait_name {
                out.entry(t.clone()).or_default().push(i);
            }
        }
    }
    p.impls.insert(pkg.to_string(), out);
}

/// What the types, traits and method calls of a closure bring with them.
pub(super) fn follow_methods(
    p: &mut Project,
    c: &mut Closure,
    methods: &BTreeSet<String>,
) -> Vec<ItemId> {
    let mut more: Vec<ItemId> = Vec::new();
    let taken: Vec<ItemId> = c.items.iter().copied().collect();
    let types: BTreeMap<(String, String), ItemId> = taken
        .iter()
        .filter(|&&i| matches!(p.items[i].kind, Kind::Type | Kind::Trait))
        .filter_map(|&i| {
            let name = p.items[i].names.first()?.clone();
            Some(((place(p, p.items[i].file).pkg, name), i))
        })
        .collect();
    for ((pkg, name), &ty) in &types {
        impls_of(p, pkg);
        let candidates = p.impls[pkg].get(name).cloned().unwrap_or_default();
        let is_trait = p.items[ty].kind == Kind::Trait;
        for i in candidates {
            let it = &p.items[i];
            let of_this_type = it.owner.as_deref() == Some(name.as_str());
            let wanted = match it.kind {
                // A type that was asked for brings what it offers, not only what the piece itself calls.
                Kind::Member => {
                    of_this_type
                        && (!it.private && c.roots.contains(&ty)
                            || it.names.iter().any(|n| methods.contains(n)))
                }
                Kind::Impl if of_this_type && !is_trait => {
                    // A trait impl comes with its type when the trait is ours to bring or from outside.
                    true
                }
                // An impl of a taken trait for a type we do not declare (`impl Ext for str`).
                Kind::Impl if is_trait => it.owner.as_ref().is_some_and(|o| {
                    types.contains_key(&(pkg.clone(), o.clone()))
                        || !p.impls[pkg].contains_key(o)
                        || p.impls[pkg][o]
                            .iter()
                            .all(|&j| p.items[j].trait_name.is_some())
                }),
                _ => false,
            };
            if wanted {
                c.edges.entry(ty).or_default().insert(i);
                more.push(i);
            }
        }
    }
    // Method calls that need a trait in scope.
    for &i in &taken {
        if p.items[i].methods.is_empty() {
            continue;
        }
        let file = p.items[i].file;
        let calls = p.items[i].methods.clone();
        let pkg = place(p, file).pkg;
        let mut files = vec![file];
        files.extend(p.sources[file].parent);
        for f in files {
            let bindings: Vec<(usize, Binding)> =
                p.sources[f].bindings.iter().cloned().enumerate().collect();
            for (j, b) in bindings {
                let mut path = full(&b);
                let Some(head) = path.first().cloned() else {
                    continue;
                };
                let std = matches!(head.as_str(), "std" | "core" | "alloc");
                let outside = !std
                    && !matches!(head.as_str(), "crate" | "self" | "super")
                    && sibling(p, &head).is_none();
                if b.glob {
                    let prelude = path.iter().any(|s| s == "prelude");
                    let rayon = head == "rayon" && calls.iter().any(|m| m.starts_with("par_"));
                    if outside && (rayon || (prelude && head != "rayon")) {
                        add_import(p, c, i, &pkg, f, j, &head);
                        c.assumed
                            .insert(format!("`use {}::*` kept for method calls", b.module));
                    }
                    continue;
                }
                let name = b.name.clone().unwrap_or_default();
                if std {
                    if listed(&crate::closure::rules::get().rust.std_traits, &name) {
                        c.imports.insert((f, j));
                    }
                } else if outside {
                    let known = crate::closure::rules::get()
                        .rust
                        .crate_traits
                        .get(&name)
                        .is_some_and(|ms| ms.iter().any(|m| calls.contains(m)));
                    let ext = name.ends_with("Ext") && name.len() > 3;
                    if known || ext {
                        add_import(p, c, i, &pkg, f, j, &head);
                    }
                } else {
                    // A trait of ours: taken when it declares a method that is called.
                    path.truncate(path.len());
                    let found = resolve_path(p, f, &path, None, &mut HashSet::new());
                    for t in found.items.clone() {
                        if p.items[t].kind == Kind::Trait
                            && p.items[t].declares.iter().any(|m| calls.contains(m))
                        {
                            c.imports.insert((f, j));
                            c.imports.extend(found.imports.iter().copied());
                            c.edges.entry(i).or_default().insert(t);
                            more.push(t);
                        }
                    }
                }
            }
        }
    }
    more
}

fn add_import(
    p: &mut Project,
    c: &mut Closure,
    item: ItemId,
    pkg: &str,
    file: FileId,
    binding: usize,
    head: &str,
) {
    if let Some(found) = crate::packages::cargo_dependency(p, pkg, head) {
        c.imports.insert((file, binding));
        c.needs.entry(found.name.clone()).or_default().insert(item);
        c.packages.entry(found.name.clone()).or_insert(found);
    }
}
