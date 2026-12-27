//! The import side of a `move` in TypeScript and JavaScript: every file that names the moved part, the file it leaves
//! and the file it lands in. It answers with whole new texts, or with the reason the move cannot be done safely.

use crate::parse::{self, Lang};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use tree_sitter::Node;

/// One name an import statement binds.
#[derive(Clone, Debug)]
struct Binding {
    /// What the other module calls it; `default` and `*` stand for those two forms.
    imported: String,
    local: String,
    type_only: bool,
    span: Range<usize>,
}

/// An `import … from` or `export … from` statement.
#[derive(Debug)]
struct Link {
    span: Range<usize>,
    spec: String,
    quote: char,
    type_only: bool,
    reexport: bool,
    star: bool,
    /// `with { … }` stands after the source.
    attributes: bool,
    /// A comment stands inside it.
    noted: bool,
    names: Vec<Binding>,
}

#[derive(Clone, Copy, PartialEq)]
enum Load {
    Import,
    Require,
    /// Any other string, a mock's module name among them.
    Other,
}

/// A string that may name a module.
struct Str {
    spec: String,
    load: Load,
    /// The name is put together at run time; `spec` is the part that is known.
    open: bool,
    /// The loaded module goes on as a value, so any name of it may be read.
    handed: bool,
    at: usize,
}

/// A top-level statement that declares names.
struct Decl {
    /// From the comments above it to its end.
    span: Range<usize>,
    /// Where the statement itself starts.
    head: usize,
    names: Vec<String>,
    exported: bool,
    default: bool,
    is_type: bool,
    /// Usable above its own line: a function or a type.
    hoisted: bool,
}

#[derive(Default)]
struct File {
    links: Vec<Link>,
    decls: Vec<Decl>,
    /// Names listed in an `export { … }` without a source.
    listed: BTreeSet<String>,
    /// Every use of a name of the file or a global one, outside import and re-export statements.
    uses: Vec<(String, usize)>,
    /// The uses that run while the file loads.
    eager: Vec<(String, usize)>,
    /// The uses that assign.
    writes: Vec<(String, usize)>,
    /// Where loading the file does something: a call, an assignment.
    effects: Vec<usize>,
    /// `x.y` pairs, for namespace imports.
    members: Vec<(String, String)>,
    strings: Vec<Str>,
    /// Names bound in a way a move cannot follow: `import x = require(…)`, a namespace.
    opaque: BTreeSet<String>,
    /// Where the code asks for the place of its own file.
    place: Vec<usize>,
    /// Every top-level statement, and where the comments above each start.
    statements: Vec<Range<usize>>,
    leads: Vec<usize>,
    /// It has an `import` or an `export`.
    module: bool,
    /// Below the `#!` line and the directives.
    top: usize,
    /// `"use client"` and the like.
    directives: Vec<String>,
}

impl File {
    fn declares(&self, name: &str) -> bool {
        self.decls.iter().any(|d| d.names.iter().any(|n| n == name))
    }

    fn imports(&self, name: &str) -> Option<(&Link, &Binding)> {
        self.links
            .iter()
            .filter(|l| !l.reexport)
            .find_map(|l| l.names.iter().find(|b| b.local == name).map(|b| (l, b)))
    }

    /// Not an ES module: `import` and `export` would break it.
    fn commonjs(&self, path: &str) -> bool {
        let script = !path.contains(".ts") && !path.contains(".mts") && !path.ends_with(".mjs");
        path.ends_with(".cjs")
            || (script && !self.statements.is_empty() && !self.module)
            || self.uses.iter().any(|(n, _)| n == "exports")
            || self
                .members
                .iter()
                .any(|(a, b)| a == "module" && b == "exports")
    }

    /// The names read while the file loads, those inside the functions it calls by then included.
    fn at_load(&self) -> BTreeSet<&str> {
        let mut names: BTreeSet<&str> = self.eager.iter().map(|(n, _)| n.as_str()).collect();
        let mut todo: Vec<&str> = names.iter().copied().collect();
        while let Some(name) = todo.pop() {
            for d in self
                .decls
                .iter()
                .filter(|d| !d.is_type && d.names.iter().any(|n| n == name))
            {
                for (n, _) in self.uses.iter().filter(|(_, at)| d.span.contains(at)) {
                    if names.insert(n) {
                        todo.push(n);
                    }
                }
            }
        }
        names
    }
}

fn text<'a>(n: Node, src: &'a str) -> &'a str {
    &src[n.byte_range()]
}

fn has_token(n: Node, token: &str) -> bool {
    (0..n.child_count()).any(|i| n.child(i as _).is_some_and(|c| c.kind() == token))
}

fn unquoted(s: &str) -> String {
    s.trim_matches(['"', '\'', '`']).to_string()
}

fn kids(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

fn link_of(n: Node, src: &str) -> Option<Link> {
    let source = n.child_by_field_name("source")?;
    let raw = text(source, src);
    let type_only = has_token(n, "type");
    let reexport = n.kind() == "export_statement";
    let mut names = Vec::new();
    let mut star = has_token(n, "*");
    let mut stack = kids(n);
    while let Some(k) = stack.pop() {
        match k.kind() {
            "import_clause" | "named_imports" | "export_clause" => stack.extend(kids(k)),
            "identifier" => names.push(Binding {
                imported: "default".into(),
                local: text(k, src).into(),
                type_only,
                span: k.byte_range(),
            }),
            "namespace_import" | "namespace_export" => {
                star = false;
                if let Some(id) = kids(k).first() {
                    names.push(Binding {
                        imported: "*".into(),
                        local: text(*id, src).into(),
                        type_only,
                        span: k.byte_range(),
                    });
                }
            }
            "import_specifier" | "export_specifier" => {
                let name = text(k.child_by_field_name("name")?, src).to_string();
                let local = k
                    .child_by_field_name("alias")
                    .map_or(name.clone(), |a| text(a, src).to_string());
                names.push(Binding {
                    imported: name,
                    local,
                    type_only: type_only || has_token(k, "type"),
                    span: k.byte_range(),
                });
            }
            _ => {}
        }
    }
    names.sort_by_key(|b| b.span.start);
    Some(Link {
        // Without a semicolon the grammar counts the comment after it in.
        span: n.start_byte()
            ..(0..n.child_count())
                .filter_map(|i| n.child(i as _))
                .filter(|c| c.kind() != "comment")
                .map(|c| c.end_byte())
                .max()
                .unwrap_or(n.end_byte()),
        spec: unquoted(raw),
        quote: raw.chars().next().unwrap_or('"'),
        type_only,
        reexport,
        star,
        attributes: kids(n).iter().any(|k| k.kind() == "import_attribute"),
        noted: kids(n)
            .into_iter()
            .any(|k| k.start_byte() < source.start_byte() && any_comment(k)),
        names,
    })
}

fn any_comment(n: Node) -> bool {
    n.kind() == "comment" || kids(n).into_iter().any(any_comment)
}

/// The names a pattern binds or assigns, without the keys and defaults in it.
fn bound(pattern: Node, src: &str, out: &mut Vec<String>) {
    let field = match pattern.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            out.push(text(pattern, src).to_string());
            return;
        }
        "object_pattern"
        | "array_pattern"
        | "rest_pattern"
        | "formal_parameters"
        | "parenthesized_expression"
        | "non_null_expression" => {
            kids(pattern).into_iter().for_each(|k| bound(k, src, out));
            return;
        }
        "pair_pattern" => "value",
        "assignment_pattern" | "object_assignment_pattern" => "left",
        "required_parameter" | "optional_parameter" => "pattern",
        _ => return,
    };
    if let Some(k) = pattern.child_by_field_name(field) {
        bound(k, src, out);
    }
}

fn declared(n: Node, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    if matches!(n.kind(), "lexical_declaration" | "variable_declaration") {
        for d in kids(n) {
            if let Some(k) = d.child_by_field_name("name") {
                bound(k, src, &mut out);
            }
        }
    } else if let Some(k) = n.child_by_field_name("name") {
        out.push(text(k, src).to_string());
    }
    out
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "arrow_function"
            | "method_definition"
    )
}

/// `var` reaches the whole function it stands in.
fn hoisted_vars(n: Node, src: &str, out: &mut Vec<String>) {
    for k in kids(n) {
        if is_function(k.kind()) {
            continue;
        }
        if k.kind() == "variable_declaration" {
            out.extend(declared(k, src));
        }
        hoisted_vars(k, src, out);
    }
}

/// The names a node binds for what stands inside it, or nothing when it is no scope. A type parameter is written `<T`.
fn scope(n: Node, src: &str) -> Option<BTreeSet<String>> {
    let mut out = Vec::new();
    let kind = n.kind();
    if let Some(ps) = n.child_by_field_name("type_parameters") {
        for p in kids(ps) {
            if let Some(name) = p.child_by_field_name("name") {
                out.push(format!("<{}", text(name, src)));
            }
        }
    }
    for field in ["parameters", "parameter"] {
        if let Some(p) = n.child_by_field_name(field) {
            bound(p, src, &mut out);
        }
    }
    match kind {
        "statement_block" | "switch_case" | "switch_default" | "for_statement" => {
            for mut k in kids(n) {
                if k.kind() == "export_statement"
                    && let Some(d) = k.child_by_field_name("declaration")
                {
                    k = d;
                }
                if k.kind().ends_with("_declaration") {
                    let names = declared(k, src);
                    if matches!(
                        k.kind(),
                        "class_declaration"
                            | "abstract_class_declaration"
                            | "interface_declaration"
                            | "type_alias_declaration"
                            | "enum_declaration"
                    ) {
                        out.extend(names.iter().map(|n| format!("<{n}")));
                    }
                    out.extend(names);
                }
            }
        }
        "for_in_statement" if n.child_by_field_name("kind").is_some() => {
            if let Some(left) = n.child_by_field_name("left") {
                bound(left, src, &mut out);
            }
        }
        "function_expression" | "generator_function" | "class" => {
            if let Some(name) = n.child_by_field_name("name") {
                out.push(text(name, src).to_string());
            }
        }
        "index_signature" => {
            for name in kids(n).iter().filter_map(|k| k.child_by_field_name("name")) {
                out.push(format!("<{}", text(name, src)));
            }
        }
        _ => {}
    }
    if is_function(kind)
        && let Some(body) = n.child_by_field_name("body")
    {
        hoisted_vars(body, src, &mut out);
    }
    (!out.is_empty()).then(|| out.into_iter().collect())
}

/// Building one of these changes nothing outside it.
fn pure(n: Node, src: &str) -> bool {
    let callee = match n.kind() {
        "new_expression" => n.child_by_field_name("constructor"),
        _ => n.child_by_field_name("function"),
    };
    callee.is_some_and(|c| {
        matches!(
            text(c, src),
            "Set"
                | "Map"
                | "WeakMap"
                | "WeakSet"
                | "RegExp"
                | "Error"
                | "URL"
                | "TextEncoder"
                | "TextDecoder"
                | "Object.freeze"
                | "Symbol"
                | "Symbol.for"
                | "String"
                | "Number"
        ) || text(c, src).starts_with("Intl.")
    })
}

/// A comment that speaks to a tool about the whole file.
fn about_the_file(comment: &str) -> bool {
    [
        "@ts-nocheck",
        "@ts-check",
        "@jsx",
        "@vitest-environment",
        "@jest-environment",
        "@license",
    ]
    .iter()
    .any(|p| comment.contains(p))
        || comment
            .find("eslint-disable")
            .is_some_and(|i| !comment[i..].starts_with("eslint-disable-"))
}

/// What a string is loaded by.
fn loaded_by(n: Node, src: &str) -> Load {
    let before = src[..n.start_byte()].trim_end();
    let call = n.parent().and_then(|args| args.parent());
    let word = |w: &str| {
        before
            .strip_suffix('(')
            .is_some_and(|b| b.trim_end().ends_with(w))
            || call.is_some_and(|c| {
                c.kind() == "call_expression"
                    && c.child_by_field_name("function")
                        .is_some_and(|f| text(f, src).starts_with(w))
            })
    };
    if word("import") {
        Load::Import
    } else if word("require") {
        Load::Require
    } else {
        Load::Other
    }
}

/// `name` stands inside `n` other than as `name.x`.
fn bare(n: Node, name: &str, src: &str) -> bool {
    if matches!(n.kind(), "identifier" | "shorthand_property_identifier") && text(n, src) == name {
        return !n.parent().is_some_and(|p| {
            p.kind() == "member_expression" && p.child_by_field_name("object") == Some(n)
        });
    }
    kids(n).into_iter().any(|k| bare(k, name, src))
}

/// The module a dynamic import loads is used as a whole, not by names that can be read here.
fn handed_on(string: Node, src: &str) -> bool {
    fn up(n: Node) -> Option<Node> {
        n.parent()
    }
    let Some(call) = up(string)
        .and_then(up)
        .filter(|c| c.kind() == "call_expression" && text(*c, src).starts_with("import"))
    else {
        return false;
    };
    let mut at = call;
    while let Some(p) = up(at).filter(|p| {
        matches!(
            p.kind(),
            "await_expression" | "parenthesized_expression" | "as_expression"
        )
    }) {
        at = p;
    }
    let Some(p) = up(at) else { return false };
    match p.kind() {
        "expression_statement" => false,
        "member_expression" => {
            let then = p
                .child_by_field_name("property")
                .is_some_and(|k| text(k, src) == "then");
            if !then {
                return false;
            }
            // `.then((m) => m.x)`
            let f = up(p)
                .and_then(|c| c.child_by_field_name("arguments"))
                .and_then(|a| kids(a).first().copied());
            let Some(f) = f.filter(|f| is_function(f.kind())) else {
                return true;
            };
            let mut plain = f.child_by_field_name("parameter");
            if let Some(ps) = f.child_by_field_name("parameters") {
                plain = kids(ps)
                    .first()
                    .map(|p| p.child_by_field_name("pattern").unwrap_or(*p));
            }
            match (plain, f.child_by_field_name("body")) {
                (Some(m), Some(body)) if m.kind() == "identifier" => bare(body, text(m, src), src),
                (Some(m), _) => m.kind() != "object_pattern",
                _ => false,
            }
        }
        "variable_declarator" => match p.child_by_field_name("name") {
            Some(m) if m.kind() == "identifier" => {
                let scope = up(p).and_then(up);
                let name = text(m, src);
                scope.is_some_and(|s| {
                    kids(s).into_iter().any(|k| {
                        // The declaration itself names it once.
                        if Some(k) == up(p) {
                            return false;
                        }
                        bare(k, name, src)
                    })
                })
            }
            Some(m) => kids(m).iter().any(|k| k.kind() == "rest_pattern"),
            None => true,
        },
        // `lazy(() => import("./Panel"))` takes the default.
        "arrow_function" => !up(p)
            .and_then(up)
            .and_then(|c| c.child_by_field_name("function"))
            .is_some_and(|f| text(f, src).ends_with("lazy") || text(f, src) == "dynamic"),
        _ => true,
    }
}

enum Step<'t> {
    /// A node, and whether it runs while the file loads.
    Visit(Node<'t>, bool),
    Leave,
}

fn walk(bodies: Vec<Node>, src: &str, f: &mut File) {
    let mut scopes: Vec<BTreeSet<String>> = Vec::new();
    let mut jsx = Vec::new();
    let mut stack: Vec<Step> = bodies.into_iter().map(|n| Step::Visit(n, true)).collect();
    while let Some(step) = stack.pop() {
        let Step::Visit(n, mut eager) = step else {
            scopes.pop();
            continue;
        };
        let at = n.start_byte();
        if let Some(names) = scope(n, src) {
            scopes.push(names);
            stack.push(Step::Leave);
        }
        let local = |name: &str| scopes.iter().any(|s| s.contains(name));
        let parent = n.parent();
        match n.kind() {
            "identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern" => {
                let name = text(n, src);
                // `<label>` is the element, not a name of the file.
                let element = parent.is_some_and(|p| {
                    p.kind().starts_with("jsx_") && p.child_by_field_name("name") == Some(n)
                }) && name.starts_with(|c: char| c.is_ascii_lowercase());
                if !element && !local(name) {
                    f.uses.push((name.to_string(), at));
                    if eager {
                        f.eager.push((name.to_string(), at));
                    }
                    if matches!(name, "__dirname" | "__filename") {
                        f.place.push(at);
                    }
                }
            }
            "type_identifier" => {
                let name = text(n, src);
                if !local(&format!("<{name}")) {
                    f.uses.push((name.to_string(), at));
                }
            }
            "member_expression" | "nested_type_identifier" | "nested_identifier" => {
                if text(n, src).starts_with("import.meta.")
                    && !text(n, src).starts_with("import.meta.env")
                {
                    f.place.push(at);
                }
                let ks = kids(n);
                if let (Some(a), Some(b)) = (ks.first(), ks.last())
                    && a.kind() == "identifier"
                    && !local(text(*a, src))
                {
                    f.members.push((text(*a, src).into(), text(*b, src).into()));
                }
            }
            "string" => f.strings.push(Str {
                spec: unquoted(text(n, src)),
                load: loaded_by(n, src),
                open: false,
                handed: handed_on(n, src),
                at,
            }),
            "template_string" => {
                let whole = unquoted(text(n, src));
                let known = whole.split("${").next().unwrap_or("").to_string();
                f.strings.push(Str {
                    open: known.len() != whole.len(),
                    spec: known,
                    load: loaded_by(n, src),
                    handed: handed_on(n, src),
                    at,
                });
            }
            "jsx_element" | "jsx_self_closing_element" | "jsx_fragment" => jsx.push(at),
            "assignment_expression"
            | "augmented_assignment_expression"
            | "update_expression"
            | "for_in_statement" => {
                let target = match n.kind() {
                    "update_expression" => n.child_by_field_name("argument"),
                    "for_in_statement" if n.child_by_field_name("kind").is_some() => None,
                    _ => n.child_by_field_name("left"),
                };
                let mut names = Vec::new();
                if let Some(t) = target {
                    bound(t, src, &mut names);
                }
                names.retain(|n| !local(n));
                f.writes.extend(names.into_iter().map(|n| (n, at)));
                if eager && n.kind() != "for_in_statement" {
                    f.effects.push(at);
                }
            }
            "call_expression" | "new_expression" if eager && !pure(n, src) => f.effects.push(at),
            "await_expression" | "decorator" if eager => f.effects.push(at),
            _ => {}
        }
        // A function waits for its call. One handed to a call, or called on the spot, may run at once.
        if is_function(n.kind()) {
            let mut p = parent;
            while let Some(q) = p.filter(|q| q.kind() == "parenthesized_expression") {
                p = q.parent();
            }
            eager &= p.is_some_and(|p| matches!(p.kind(), "arguments" | "call_expression"));
        }
        let later = (n.kind().ends_with("field_definition") && !has_token(n, "static"))
            .then(|| n.child_by_field_name("value"))
            .flatten();
        for k in kids(n) {
            stack.push(Step::Visit(k, eager && later != Some(k)));
        }
    }
    // JSX may be compiled into calls of the `React` the file imports.
    if f.imports("React").is_some() {
        f.uses
            .extend(jsx.into_iter().map(|at| ("React".into(), at)));
    }
}

fn read(lang: Lang, src: &str) -> Option<File> {
    let tree = parse::tree(lang, src.as_bytes())?;
    let mut f = File::default();
    let mut bodies = Vec::new();
    let mut comments: Option<Range<usize>> = None;
    let mut before = 0;
    let mut head = true;
    for n in kids(tree.root_node()) {
        if n.kind() == "comment" {
            if before > 0 && !src[before..n.start_byte()].contains('\n') {
                // On the line of a statement: it speaks about that one.
                if let Some(d) = f.decls.last_mut().filter(|d| d.span.end == before) {
                    d.span.end = n.end_byte();
                    before = n.end_byte();
                }
                continue;
            }
            // A comment belongs to what follows only when no blank line separates them.
            let from = match &comments {
                Some(c) if touching(src, c.end, n.start_byte()) => c.start,
                _ => n.start_byte(),
            };
            comments = (!about_the_file(text(n, src))).then(|| from..n.end_byte());
            continue;
        }
        before = n.end_byte();
        let above = comments.take();
        if n.kind() == "hash_bang_line" {
            f.top = line(src, &n.byte_range()).end;
            continue;
        }
        f.statements.push(n.byte_range());
        f.leads.push(match &above {
            Some(c) if touching(src, c.end, n.start_byte()) => c.start,
            _ => n.start_byte(),
        });
        f.module |= matches!(n.kind(), "import_statement" | "export_statement");
        head &= n.kind() == "expression_statement"
            && kids(n).first().is_some_and(|k| k.kind() == "string");
        if head {
            f.top = line(src, &n.byte_range()).end;
            let said = unquoted(text(n, src).trim_end_matches(';'));
            if said.starts_with("use ") && said != "use strict" {
                f.directives.push(said);
            }
            continue;
        }
        if let Some(link) = matches!(n.kind(), "import_statement" | "export_statement")
            .then(|| link_of(n, src))
            .flatten()
        {
            f.links.push(link);
            continue;
        }
        bodies.push(n);
        let inner = match n.kind() {
            "export_statement" => n.child_by_field_name("declaration"),
            _ => Some(n),
        };
        if n.kind() == "export_statement" && inner.is_none() {
            for clause in kids(n).into_iter().filter(|k| k.kind() == "export_clause") {
                for s in kids(clause) {
                    if let Some(name) = s.child_by_field_name("name") {
                        f.listed.insert(text(name, src).to_string());
                    }
                }
            }
        }
        let Some(mut inner) = inner else { continue };
        while matches!(inner.kind(), "ambient_declaration" | "expression_statement")
            && let Some(k) = kids(inner).first()
        {
            inner = *k;
        }
        if matches!(
            inner.kind(),
            "import_statement" | "import_alias" | "internal_module" | "module"
        ) {
            let mut stack = vec![inner];
            while let Some(k) = stack.pop() {
                if k.kind() == "identifier" {
                    f.opaque.insert(text(k, src).to_string());
                }
                let body = k.child_by_field_name("body");
                stack.extend(kids(k).into_iter().filter(|c| Some(*c) != body));
            }
            continue;
        }
        if !inner.kind().ends_with("_declaration") && inner.kind() != "function_signature" {
            continue;
        }
        let names = declared(inner, src);
        if names.is_empty() {
            continue;
        }
        let start = match above {
            // The first comment of a file is its header, unless it is the only thing above the first statement's doc.
            Some(c) if touching(src, c.end, n.start_byte()) => c.start,
            _ => n.start_byte(),
        };
        let is_type = matches!(
            inner.kind(),
            "interface_declaration" | "type_alias_declaration"
        );
        f.decls.push(Decl {
            span: start..n.end_byte(),
            head: n.start_byte(),
            names,
            exported: n.kind() == "export_statement",
            default: has_token(n, "default"),
            is_type,
            hoisted: is_type || inner.kind().contains("function"),
        });
    }
    walk(bodies, src, &mut f);
    Some(f)
}

fn touching(src: &str, end: usize, start: usize) -> bool {
    src.get(end..start)
        .is_some_and(|gap| gap.trim().is_empty() && gap.matches('\n').count() <= 1)
}

fn dir(path: &str) -> Vec<&str> {
    let mut d: Vec<&str> = path.split('/').collect();
    d.pop();
    d
}

/// `spec`, written in `from`, as a path in the tree (extension and all as written).
fn absolute(from: &str, spec: &str) -> Option<String> {
    let mut at = dir(from);
    for seg in spec.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                at.pop()?;
            }
            s => at.push(s),
        }
    }
    Some(at.join("/"))
}

fn relative(from: &str, to: &str) -> String {
    let (a, b) = (dir(from), to.split('/').collect::<Vec<_>>());
    let same = a
        .iter()
        .zip(&b[..b.len() - 1])
        .take_while(|(x, y)| x == y)
        .count();
    let up = "../".repeat(a.len() - same);
    let down = b[same..].join("/");
    if up.is_empty() {
        format!("./{down}")
    } else {
        format!("{up}{down}")
    }
}

const EXTENSIONS: [&str; 8] = [".tsx", ".mts", ".cts", ".ts", ".jsx", ".mjs", ".cjs", ".js"];

fn split_ext(path: &str) -> (&str, &str) {
    EXTENSIONS
        .iter()
        .find_map(|e| path.strip_suffix(e).map(|stem| (stem, *e)))
        .unwrap_or((path, ""))
}

/// How `from` names `to`, in the style of a specifier that names another file of the tree.
fn spec_for(from: &str, to: &str, like: &str) -> Option<String> {
    let like_ext = split_ext(like).1;
    let (stem, ext) = split_ext(to);
    let ext = match like_ext {
        "" => "",
        // TypeScript compiled in place is imported by the name of its output.
        ".js" | ".mjs" | ".cjs" | ".jsx" if ext.contains("ts") => match ext {
            ".mts" => ".mjs",
            ".cts" => ".cjs",
            _ => ".js",
        },
        _ => ext,
    };
    like.starts_with('.')
        .then(|| format!("{}{ext}", relative(from, stem)))
}

struct Edits(Vec<(Range<usize>, String)>);

impl Edits {
    fn cut(&mut self, r: Range<usize>) {
        self.0.push((r, String::new()));
    }

    fn put(&mut self, at: usize, s: String) {
        self.0.push((at..at, s));
    }

    fn apply(mut self, src: &str) -> Result<String, String> {
        self.0.sort_by_key(|(r, _)| (r.start, r.end));
        let mut out = String::with_capacity(src.len());
        let mut at = 0;
        for (r, s) in self.0 {
            if r.start < at {
                return Err("two edits touch the same import; move it by hand".into());
            }
            out.push_str(&src[at..r.start]);
            out.push_str(&s);
            at = r.end;
        }
        out.push_str(&src[at..]);
        Ok(out)
    }
}

/// The statement with the line break after it.
fn line(src: &str, r: &Range<usize>) -> Range<usize> {
    let end = src[r.end..].find('\n').map_or(src.len(), |i| {
        if src[r.end..r.end + i].trim().is_empty() {
            r.end + i + 1
        } else {
            r.end
        }
    });
    r.start..end
}

/// The start of the line after the one `at` stands on.
fn below(src: &str, at: usize) -> usize {
    src[at..].find('\n').map_or(src.len(), |i| at + i + 1)
}

/// Take `gone` out of a statement, or the whole statement when nothing is left.
fn unbind(e: &mut Edits, src: &str, link: &Link, gone: &BTreeSet<&str>) -> Result<(), String> {
    if link.noted {
        return Err(format!(
            "a comment stands inside the import from {}; move that name by hand",
            link.spec
        ));
    }
    let stay: Vec<&Binding> = link
        .names
        .iter()
        .filter(|b| !gone.contains(b.local.as_str()))
        .collect();
    if stay.is_empty() {
        e.cut(line(src, &link.span));
        return Ok(());
    }
    // `import d, { a }`: the braces come and go with the names in them.
    if !link.reexport && link.names.iter().any(whole) {
        let (alone, listed): (Vec<&Binding>, Vec<&Binding>) = stay.iter().partition(|b| whole(b));
        let mut clause: Vec<String> = alone
            .iter()
            .map(|b| match b.imported.as_str() {
                "*" => format!("* as {}", b.local),
                _ => b.local.clone(),
            })
            .collect();
        if !listed.is_empty() {
            let names: Vec<String> = listed.iter().map(|b| written(b, link.type_only)).collect();
            clause.push(format!("{{ {} }}", names.join(", ")));
        }
        let old = &src[link.span.clone()];
        let from = old
            .rfind(&format!("{q}{}{q}", link.spec, q = link.quote))
            .ok_or("an import without its source")?;
        let ty = if link.type_only { "type " } else { "" };
        let new = format!("import {ty}{} from {}", clause.join(", "), &old[from..]);
        e.0.push((link.span.clone(), new));
        return Ok(());
    }
    for (i, b) in link.names.iter().enumerate() {
        if !gone.contains(b.local.as_str()) {
            continue;
        }
        if let Some(next) = link.names.get(i + 1) {
            e.cut(b.span.start..next.span.start);
        } else {
            // The last one: from the end of the last name that stays.
            let from = link.names[..i]
                .iter()
                .rev()
                .find(|p| !gone.contains(p.local.as_str()))
                .map_or(b.span.start, |p| p.span.end);
            // Names between the two were already cut up to `b`.
            let cut_to = link.names[..i]
                .iter()
                .rev()
                .take_while(|p| gone.contains(p.local.as_str()))
                .last()
                .map_or(b.span.start, |p| p.span.start);
            if cut_to > from {
                e.cut(from..cut_to);
            }
            e.cut(b.span.clone());
        }
    }
    Ok(())
}

/// Bound without braces.
fn whole(b: &Binding) -> bool {
    matches!(b.imported.as_str(), "*" | "default")
}

fn written(b: &Binding, statement_is_type: bool) -> String {
    let mark = if b.type_only && !statement_is_type {
        "type "
    } else {
        ""
    };
    if b.imported == b.local {
        format!("{mark}{}", b.local)
    } else {
        format!("{mark}{} as {}", b.imported, b.local)
    }
}

/// Bind names from `spec`: beside the names already taken from there, else together in one statement of their own.
fn bind(
    e: &mut Edits,
    src: &str,
    f: &File,
    cut: &[usize],
    (spec, quote): (&str, char),
    names: &[&Binding],
) {
    let mut fresh: Vec<&Binding> = Vec::new();
    let mut lines: Vec<(bool, String)> = Vec::new();
    for b in names {
        let host = f.links.iter().enumerate().find(|(i, l)| {
            !cut.contains(i)
                && !l.reexport
                && l.spec == spec
                && (!l.type_only || b.type_only)
                && l.names.last().is_some_and(|n| !whole(n))
        });
        if b.imported == "*" {
            lines.push((b.type_only, format!("* as {}", b.local)));
        } else if b.imported == "default" {
            lines.push((b.type_only, b.local.clone()));
        } else if let Some((_, l)) = host
            && let Some(last) = l.names.last()
        {
            e.put(last.span.end, format!(", {}", written(b, l.type_only)));
        } else {
            fresh.push(b);
        }
    }
    if !fresh.is_empty() {
        let types = fresh.iter().all(|b| b.type_only);
        let list: Vec<String> = fresh.iter().map(|b| written(b, types)).collect();
        lines.push((types, format!("{{ {} }}", list.join(", "))));
    }
    if lines.is_empty() {
        return;
    }
    let semi = f
        .links
        .first()
        .is_none_or(|l| src[l.span.clone()].ends_with(';'));
    let end = if semi { ";" } else { "" };
    let s: String = lines
        .iter()
        .map(|(ty, what)| {
            let ty = if *ty { "type " } else { "" };
            format!("import {ty}{what} from {quote}{spec}{quote}{end}\n")
        })
        .collect();
    match f.links.iter().rev().find(|l| !l.reexport) {
        Some(l) => e.put(below(src, l.span.end), s),
        None => {
            let at = f.decls.first().map_or(f.top, |d| d.span.start.max(f.top));
            let gap = if src[..at].is_empty() || src[..at].ends_with('\n') {
                ""
            } else {
                "\n"
            };
            e.put(at, format!("{gap}{s}\n"));
        }
    }
}

/// Bind what the moved text needs, one statement for each file it comes from.
fn bind_wanted(e: &mut Edits, src: &str, f: &File, wanted: &[(Binding, String, char)]) {
    let mut done: BTreeSet<&str> = BTreeSet::new();
    for (_, spec, q) in wanted {
        if done.insert(spec) {
            let names: Vec<&Binding> = wanted
                .iter()
                .filter(|(_, s, _)| s == spec)
                .map(|(b, _, _)| b)
                .collect();
            bind(e, src, f, &[], (spec, *q), &names);
        }
    }
}

/// Where the one top-level statement that declares `name` stands, without the comments above it.
pub(crate) fn declaration(path: &str, src: &str, name: &str) -> Option<Range<usize>> {
    let f = read(Lang::from_path(path)?, src)?;
    let mut found = f.decls.iter().filter(|d| d.names.iter().any(|n| n == name));
    let only = found.next()?;
    found.next().is_none().then_some(only.head..only.span.end)
}

/// What the move is about.
pub(crate) struct Move<'a> {
    pub name: &'a str,
    /// A byte inside the part.
    pub at: usize,
    pub from: &'a str,
    pub to: &'a str,
    /// How a file of the tree is named elsewhere in it, for when the files at hand name none.
    pub like: Option<String>,
    /// Every file of the tree.
    pub paths: &'a [String],
    /// The packages its package.json files ask for, and those of Node.
    pub packages: &'a BTreeSet<String>,
}

/// A specifier that shows how code is named here: data files keep their extension in every style.
fn shows_style(spec: &str) -> bool {
    let leaf = spec.rsplit('/').next().unwrap_or(spec);
    spec.starts_with('.') && (!split_ext(spec).1.is_empty() || !leaf.contains('.'))
}

/// The first specifier in a text that shows how code is named.
pub(crate) fn style_of(src: &str) -> Option<String> {
    src.match_indices("from ").find_map(|(i, w)| {
        let rest = &src[i + w.len()..];
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let spec = rest[1..].split(quote).next()?;
        (!spec.contains('\n') && shows_style(spec)).then(|| spec.to_string())
    })
}

/// The files a text imports, `to` included when it is not in the tree yet.
pub(crate) fn loads(
    path: &str,
    src: &str,
    to: &str,
    resolve: &dyn Fn(&str, &str) -> Option<String>,
) -> BTreeSet<String> {
    let Some(f) = Lang::from_path(path).and_then(|l| read(l, src)) else {
        return BTreeSet::new();
    };
    f.links
        .iter()
        .filter_map(|l| {
            let there = l.spec.starts_with('.')
                && absolute(path, &l.spec).is_some_and(|a| split_ext(&a).0 == split_ext(to).0);
            if there {
                Some(to.to_string())
            } else {
                resolve(path, &l.spec)
            }
        })
        .collect()
}

/// A specifier that leads nowhere may mean the source by an alias or a base folder, unless it names a package or
/// another file of the tree.
fn may_mean(spec: &str, mv: &Move) -> bool {
    if spec.starts_with('.') || spec.starts_with("node:") {
        return false;
    }
    let segs = if spec.starts_with('@') && !spec.starts_with("@/") {
        2
    } else {
        1
    };
    let package: Vec<&str> = spec.split('/').take(segs).collect();
    if mv.packages.contains(&package.join("/")) {
        return false;
    }
    let stem = |p: &str| {
        let p = split_ext(p).0;
        p.strip_suffix("/index").unwrap_or(p).to_string()
    };
    let Some((_, tail)) = spec.split_once('/') else {
        return true;
    };
    let tail = stem(tail);
    let ends = |p: &str| {
        let p = stem(p);
        p == tail || p.ends_with(&format!("/{tail}"))
    };
    ends(mv.from) || !mv.paths.iter().any(|p| ends(p))
}

/// The part and the private declarations only it uses, in the order they stand.
fn company<'a>(source: &'a File, part: &'a Decl) -> Vec<&'a Decl> {
    let same = |a: &Decl, b: &Decl| a.head == b.head;
    let private = |name: &str| {
        let mut named = source
            .decls
            .iter()
            .filter(|d| d.names.iter().any(|n| n == name));
        named.next().filter(|d| {
            named.next().is_none()
                && !d.exported
                && !d.default
                && d.names.len() == 1
                // What loading it does would happen elsewhere, or no more.
                && !source.effects.iter().any(|at| d.span.contains(at))
                && !source.listed.contains(name)
        })
    };
    let mut group = vec![part];
    let mut seen = 0;
    while seen < group.len() {
        let of = group[seen];
        seen += 1;
        for (n, _) in source.uses.iter().filter(|(_, at)| of.span.contains(at)) {
            if let Some(d) = private(n)
                && !group.iter().any(|g| same(g, d))
            {
                group.push(d);
            }
        }
    }
    // Whatever something that stays also uses stays too, and so does what that one needs.
    loop {
        let stays = group.iter().position(|d| {
            !same(d, part)
                && source
                    .uses
                    .iter()
                    .any(|(n, at)| *n == d.names[0] && !group.iter().any(|g| g.span.contains(at)))
        });
        match stays {
            Some(i) => drop(group.remove(i)),
            None => break,
        }
    }
    group.sort_by_key(|d| d.head);
    group
}

/// The name stands in the text as a whole word.
pub(crate) fn names_word(src: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    src.match_indices(name)
        .any(|(i, _)| !src[..i].ends_with(word) && !src[i + name.len()..].starts_with(word))
}

/// `files` holds the source, the destination when it exists, and every file that imports the source. `resolve` names the
/// file of the tree a specifier in a file means. The answer holds only the texts that change, with notes for the caller.
pub(crate) fn plan(
    mv: &Move,
    files: &BTreeMap<String, String>,
    resolve: &dyn Fn(&str, &str) -> Option<String>,
) -> Result<(BTreeMap<String, String>, Vec<String>), String> {
    let load = |path: &str, src: &str| {
        Lang::from_path(path)
            .and_then(|l| read(l, src))
            .ok_or_else(|| format!("cannot read {path}"))
    };
    let src = files
        .get(mv.from)
        .ok_or_else(|| format!("no text of {}", mv.from))?;
    let source = load(mv.from, src)?;
    if source.commonjs(mv.from) {
        return Err(format!(
            "{} is a script or exports by `module.exports`",
            mv.from
        ));
    }
    if source.opaque.contains(mv.name) {
        return Err(format!(
            "{} also is a namespace or an `import … =`",
            mv.name
        ));
    }
    let part = source
        .decls
        .iter()
        .find(|d| d.span.contains(&mv.at) && d.names.iter().any(|n| n == mv.name))
        .ok_or("only a top-level declaration can move with its imports")?;
    if part.names.len() > 1 {
        return Err(format!(
            "one statement declares {}; split it first",
            part.names.join(", ")
        ));
    }
    if part.default || source.listed.contains(mv.name) {
        return Err("it is exported by `default` or by a separate `export { … }` list; export it in place first".into());
    }
    if source
        .decls
        .iter()
        .filter(|d| d.names.iter().any(|n| n == mv.name))
        .count()
        > 1
    {
        return Err(
            "more than one statement declares this name (overloads or a merged type)".into(),
        );
    }
    let members = company(&source, part);
    let inside = |at: usize| members.iter().any(|d| d.span.contains(&at));
    let travels = |n: &str| members.iter().any(|d| d.names[0] == n);
    if source.place.iter().any(|at| inside(*at)) {
        return Err("it asks for the place of its own file, which would change".into());
    }
    if source
        .strings
        .iter()
        .any(|s| s.load != Load::Other && s.spec.starts_with('.') && inside(s.at))
        && dir(mv.from) != dir(mv.to)
    {
        return Err("it loads a module by a relative path; that path would change".into());
    }
    let needs: BTreeSet<&str> = source
        .uses
        .iter()
        .filter(|(n, at)| inside(*at) && !travels(n))
        .map(|(n, _)| n.as_str())
        .collect();
    let kept: BTreeSet<&str> = source
        .uses
        .iter()
        .filter(|(_, at)| !inside(*at))
        .map(|(n, _)| n.as_str())
        .collect();
    let source_still_uses = kept.contains(mv.name);
    // An imported name can be read, never assigned.
    if let Some((n, _)) = source.writes.iter().find(|(n, at)| {
        if inside(*at) {
            !travels(n) && source.declares(n)
        } else {
            travels(n)
        }
    }) {
        return Err(format!(
            "{n} is assigned on both sides of the move, and an import cannot be assigned; move its writers with it"
        ));
    }
    if let Some(n) = needs.iter().find(|n| source.opaque.contains(**n)) {
        return Err(format!(
            "it uses {n}, a namespace or an `import … =`, which a move does not follow"
        ));
    }

    let empty = String::new();
    let dest_src = files.get(mv.to).unwrap_or(&empty);
    let dest = load(mv.to, dest_src)?;
    if dest.commonjs(mv.to) {
        return Err(format!(
            "{} is a script or exports by `module.exports`",
            mv.to
        ));
    }
    let fresh_file = !files.contains_key(mv.to);
    if !fresh_file && source.directives != dest.directives {
        return Err(format!(
            "{} and {} start with different directives (\"use client\")",
            mv.from, mv.to
        ));
    }
    let style = source
        .links
        .iter()
        .chain(&dest.links)
        .find(|l| shows_style(&l.spec));
    let quote = source
        .links
        .iter()
        .chain(&dest.links)
        .next()
        .map_or('"', |l| l.quote);
    // With no relative import to copy, the way the importers name the source decides.
    let mut like = style.map(|l| l.spec.clone());
    if like.is_none() {
        for (path, t) in files {
            let f = load(path, t)?;
            let named = f.links.into_iter().map(|l| l.spec);
            let loaded = f.strings.into_iter().filter(|s| s.load != Load::Other);
            let mut specs = named.chain(loaded.map(|s| s.spec));
            if let Some(s) = specs.find(|s| shows_style(s)) {
                like = Some(s);
                break;
            }
        }
    }
    let like = like
        .or_else(|| mv.like.clone())
        .unwrap_or_else(|| "./x".into());

    if dest.declares(mv.name) || dest.opaque.contains(mv.name) {
        return Err(format!("{} already declares {}", mv.to, mv.name));
    }
    if dest.listed.contains(mv.name)
        || dest.links.iter().any(|l| {
            l.names.iter().any(|b| b.local == mv.name)
                && resolve(mv.to, &l.spec).as_deref() != Some(mv.from)
        })
    {
        return Err(format!("{} already has another {}", mv.to, mv.name));
    }
    if dest.imports(mv.name).is_none() && dest.uses.iter().any(|(n, _)| n == mv.name) {
        return Err(format!("{} means a global {} by that name", mv.to, mv.name));
    }
    let mut out = BTreeMap::new();
    let mut notes = Vec::new();
    for d in members.iter().filter(|d| d.names[0] != mv.name) {
        let name = &d.names[0];
        if dest.declares(name)
            || dest.uses.iter().any(|(n, _)| n == name)
            || dest
                .links
                .iter()
                .any(|l| l.names.iter().any(|b| b.local == *name))
        {
            return Err(format!("{} has another {name} of its own", mv.to));
        }
        notes.push(format!(
            "{name} goes with it: nothing else in {} uses it",
            mv.from
        ));
    }
    let mut wanted: Vec<(Binding, String, char)> = Vec::new();
    let mut from_source = false;
    for need in &needs {
        let (binding, spec, target) = if let Some((l, b)) = source.imports(need) {
            if l.attributes {
                return Err(format!("it uses {need}, imported `with` attributes"));
            }
            let target = resolve(mv.from, &l.spec);
            if target.as_deref() == Some(mv.to) {
                if b.imported != b.local {
                    return Err(format!(
                        "it knows {} of {} as {}",
                        b.imported, mv.to, b.local
                    ));
                }
                if !dest.declares(need) && dest.imports(need).is_none() {
                    return Err(format!(
                        "{} passes {need} on from another file; import it from there first",
                        mv.to
                    ));
                }
                continue;
            }
            let spec = if l.spec.starts_with('.') {
                let abs = absolute(mv.from, &l.spec)
                    .ok_or_else(|| format!("{} leaves the tree", l.spec))?;
                relative(mv.to, &abs)
            } else {
                l.spec.clone()
            };
            (b.clone(), spec, target)
        } else if let Some(d) = source
            .decls
            .iter()
            .find(|d| d.names.iter().any(|n| n == need))
        {
            if !d.exported || d.default {
                return Err(format!(
                    "it uses {need}, which only {} knows; move {need} first, or export it",
                    mv.from
                ));
            }
            from_source = true;
            let spec = spec_for(mv.to, mv.from, &like)
                .ok_or_else(|| format!("no way to name {} from {}", mv.from, mv.to))?;
            let b = Binding {
                imported: need.to_string(),
                local: need.to_string(),
                type_only: d.is_type,
                span: 0..0,
            };
            (b, spec, Some(mv.from.to_string()))
        } else {
            if dest.declares(need) || dest.opaque.contains(*need) || dest.imports(need).is_some() {
                return Err(format!(
                    "it means a global {need}, and {} has a {need} of its own",
                    mv.to
                ));
            }
            continue;
        };
        if dest.declares(need) || dest.opaque.contains(*need) {
            return Err(format!("{} has another {need} of its own", mv.to));
        }
        if let Some((l, b)) = dest.imports(need) {
            let same = b.imported == binding.imported
                && (l.spec == spec || (target.is_some() && resolve(mv.to, &l.spec) == target));
            if !same {
                return Err(format!(
                    "{} already uses the name {need} for something else",
                    mv.to
                ));
            }
            if b.type_only && !binding.type_only {
                return Err(format!("{} imports {need} as a type only", mv.to));
            }
            continue;
        }
        wanted.push((binding, spec, quote));
    }
    let source_uses_dest = source.links.iter().any(|l| {
        resolve(mv.from, &l.spec).as_deref() == Some(mv.to)
            && (l.reexport || l.star || l.names.iter().any(|b| kept.contains(b.local.as_str())))
    });
    // Whoever takes the whole module (`import("./a")`, `* as a`) keeps finding the name there.
    let mut takers = Vec::new();
    for (path, t) in files {
        if path == mv.from {
            continue;
        }
        let f = load(path, t)?;
        let word = names_word(t, mv.name);
        for spec in f.links.iter().filter(|l| {
            l.names.iter().any(|b| b.imported == mv.name)
                || (word && l.names.iter().any(|b| b.imported == "*"))
        }) {
            let spec = &spec.spec;
            if may_mean(spec, mv) && resolve(path, spec).is_none() {
                return Err(format!(
                    "{path} imports from \"{spec}\", which may mean {} by an alias this tool cannot follow",
                    mv.from
                ));
            }
        }
        if path == mv.to {
            continue;
        }
        let here = |spec: &str| resolve(path, spec).as_deref() == Some(mv.from);
        let by_string = f.strings.iter().any(|s| match s.load {
            Load::Other => false,
            _ if s.open => absolute(path, &s.spec)
                .is_some_and(|known| s.spec.starts_with('.') && mv.from.starts_with(&known)),
            _ if !s.spec.starts_with('.') => {
                word && may_mean(&s.spec, mv) && resolve(path, &s.spec).is_none()
            }
            Load::Require => here(&s.spec),
            _ => (word || s.handed) && here(&s.spec),
        });
        let by_star = f.links.iter().filter(|l| here(&l.spec)).any(|l| {
            l.names.iter().filter(|b| b.imported == "*").any(|b| {
                let of = |(a, _): &&(String, String)| *a == b.local;
                l.reexport
                    || f.members.iter().filter(of).any(|(_, m)| m == mv.name)
                    // The module itself is handed on, so any name of it may be read.
                    || f.uses.iter().filter(|(n, _)| *n == b.local).count()
                        > f.members.iter().filter(of).count()
            })
        });
        if by_string || by_star {
            takers.push(path.as_str());
        }
    }
    let stays_named = part.exported && !takers.is_empty();
    if from_source && (source_still_uses || source_uses_dest || stays_named) {
        return Err(format!(
            "{} and {} would import each other; move what it needs first, or pick a third file",
            mv.from, mv.to
        ));
    }

    let moved = Binding {
        imported: mv.name.into(),
        local: mv.name.into(),
        type_only: part.is_type,
        span: 0..0,
    };
    let mut used_elsewhere = source_still_uses || stays_named;
    if stays_named {
        notes.push(format!(
            "{} still exports {}: {} takes the whole module",
            mv.from,
            mv.name,
            takers.join(", ")
        ));
    }

    // Everyone who takes the part from the source.
    for (path, t) in files {
        if path == mv.from {
            continue;
        }
        let f = if path == mv.to {
            load(mv.to, dest_src)?
        } else {
            load(path, t)?
        };
        let mut e = Edits(Vec::new());
        for (i, l) in f.links.iter().enumerate() {
            if resolve(path, &l.spec).as_deref() != Some(mv.from) {
                continue;
            }
            let own_file = path == mv.to;
            if l.names.iter().any(|b| b.imported == "*") {
                if own_file && names_word(t, mv.name) {
                    return Err(format!("{path} takes it through `* as …`"));
                }
                continue;
            }
            if l.star {
                if own_file {
                    continue;
                }
                let already = f
                    .links
                    .iter()
                    .any(|o| o.star && resolve(path, &o.spec).as_deref() == Some(mv.to));
                if part.exported && !already {
                    let spec = spec_for(path, mv.to, &l.spec)
                        .ok_or_else(|| format!("{path} names {} by {}", mv.from, l.spec))?;
                    let end = if src_ends_semi(t, l) { ";" } else { "" };
                    let ty = if part.is_type { "type " } else { "" };
                    e.put(
                        below(t, l.span.end),
                        format!(
                            "export {ty}{{ {} }} from {q}{spec}{q}{end}\n",
                            mv.name,
                            q = l.quote
                        ),
                    );
                    used_elsewhere = true;
                }
                continue;
            }
            let taken: Vec<&Binding> = l.names.iter().filter(|b| b.imported == mv.name).collect();
            if taken.is_empty() {
                continue;
            }
            if own_file {
                if l.reexport || taken.iter().any(|b| b.local != mv.name) {
                    return Err(format!("{path} takes it under another name"));
                }
                let mut gone: BTreeSet<&str> = BTreeSet::new();
                gone.insert(mv.name);
                unbind(&mut e, t, l, &gone)?;
                continue;
            }
            used_elsewhere = true;
            let spec = spec_for(path, mv.to, &l.spec)
                .ok_or_else(|| format!("{path} names {} by {}", mv.from, l.spec))?;
            let gone: BTreeSet<&str> = taken.iter().map(|b| b.local.as_str()).collect();
            unbind(&mut e, t, l, &gone)?;
            if l.reexport {
                let end = if src_ends_semi(t, l) { ";" } else { "" };
                for b in taken {
                    let ty = if b.type_only { "type " } else { "" };
                    e.put(
                        below(t, l.span.end),
                        format!(
                            "export {ty}{{ {} }} from {q}{spec}{q}{end}\n",
                            written(b, true),
                            q = l.quote
                        ),
                    );
                }
            } else {
                let rewritten = l.names.iter().any(whole)
                    || l.names.iter().all(|b| gone.contains(b.local.as_str()));
                let cut = if rewritten { vec![i] } else { Vec::new() };
                bind(&mut e, t, &f, &cut, (&spec, l.quote), &taken);
            }
        }
        for Str { spec, load, .. } in &f.strings {
            if spec.starts_with('.') && resolve(path, spec).as_deref() == Some(mv.from) {
                if *load != Load::Other {
                    if path == mv.to && names_word(t, mv.name) {
                        return Err(format!("{path} loads {} with import(…)", mv.from));
                    }
                    continue;
                }
                notes.push(format!(
                    "{path} names {} in a string (a mock?): check it",
                    mv.from
                ));
            }
        }
        if path == mv.to {
            bind_wanted(&mut e, t, &f, &wanted);
        }
        if !e.0.is_empty() {
            out.insert(path.clone(), e.apply(t)?);
        }
    }

    // The file it leaves.
    let mut e = Edits(Vec::new());
    for d in &members {
        let mut cut = line(src, &d.span);
        // One blank line between its neighbours, not two.
        if src[..cut.start].ends_with("\n\n") && src[cut.end..].starts_with('\n') {
            cut.end += 1;
        }
        // Without semicolons, what comes next may join what came before.
        let prev = source.statements.iter().rfind(|s| s.end <= d.head);
        let next = source.statements.iter().find(|s| s.start >= d.span.end);
        if let (Some(p), Some(n)) = (prev, next)
            && !src[p.clone()].ends_with(';')
            && src[n.start..].starts_with(['[', '(', '`', '/', '+', '-'])
        {
            return Err(
                "without it the statements around it would read as one; end the one above with `;`"
                    .into(),
            );
        }
        e.cut(cut);
    }
    let mut dropped = Vec::new();
    for (i, l) in source.links.iter().enumerate().filter(|(_, l)| !l.reexport) {
        let gone: BTreeSet<&str> = l
            .names
            .iter()
            .map(|b| b.local.as_str())
            .filter(|n| needs.contains(n) && !kept.contains(n) && !source.listed.contains(*n))
            .collect();
        if !gone.is_empty() {
            if gone.len() == l.names.len() || l.names.iter().any(whole) {
                dropped.push(i);
            }
            unbind(&mut e, src, l, &gone)?;
        }
    }
    if source_still_uses {
        let spec = spec_for(mv.from, mv.to, &like)
            .ok_or_else(|| format!("no way to name {} from {}", mv.to, mv.from))?;
        bind(&mut e, src, &source, &dropped, (&spec, quote), &[&moved]);
    }
    if stays_named {
        let spec = spec_for(mv.from, mv.to, &like)
            .ok_or_else(|| format!("no way to name {} from {}", mv.to, mv.from))?;
        let ty = if part.is_type { "type " } else { "" };
        let end = match source.links.first() {
            Some(l) if !src_ends_semi(src, l) => "",
            _ => ";",
        };
        let at = match source.links.last() {
            Some(l) => below(src, l.span.end),
            None => source
                .decls
                .first()
                .map_or(source.top, |d| d.span.start.max(source.top)),
        };
        e.put(
            at,
            format!(
                "export {ty}{{ {} }} from {quote}{spec}{quote}{end}\n",
                mv.name
            ),
        );
    }
    out.insert(mv.from.to_string(), e.apply(src)?);

    // The file it lands in.
    let mut body = String::new();
    let mut before: Option<&Decl> = None;
    for d in &members {
        if let Some(b) = before {
            let tight = src
                .get(b.span.end..d.span.start)
                .is_some_and(|gap| gap.trim().is_empty() && gap.matches('\n').count() < 2);
            body.push_str(if tight { "\n" } else { "\n\n" });
        }
        body.push_str(&src[d.span.start..d.head]);
        if used_elsewhere && !d.exported && d.names[0] == mv.name {
            body.push_str("export ");
        }
        body.push_str(&src[d.head..d.span.end]);
        before = Some(d);
    }
    let base = match out.remove(mv.to) {
        Some(t) => t,
        None if !fresh_file => dest_src.clone(),
        None => {
            // A new file: its directives and imports come first.
            let mut e = Edits(Vec::new());
            bind_wanted(&mut e, "", &dest, &wanted);
            let said: String = source
                .directives
                .iter()
                .map(|d| format!("{quote}{d}{quote};\n"))
                .collect();
            format!("{said}{}", e.apply("")?.replace("\n\n", "\n"))
        }
    };
    // Code of the file that runs while it loads must find the part above it.
    let landing = load(mv.to, &base)?;
    let read_at_load = landing.at_load();
    let early = !members.iter().all(|d| d.hoisted) && read_at_load.contains(mv.name);
    if early {
        if members.iter().any(|d| {
            source
                .uses
                .iter()
                .any(|(n, at)| d.span.contains(at) && landing.declares(n))
        }) {
            return Err(format!(
                "{} reads it while loading, and it reads names of {} in turn; it has no right place there",
                mv.to, mv.to
            ));
        }
        let at = landing
            .statements
            .iter()
            .zip(&landing.leads)
            .find(|(s, _)| {
                s.start >= landing.top && !landing.links.iter().any(|l| l.span.start == s.start)
            })
            .map_or(base.len(), |(_, lead)| *lead);
        out.insert(
            mv.to.to_string(),
            format!("{}{body}\n\n{}", &base[..at], &base[at..]),
        );
    } else {
        let base = base.trim_end();
        let gap = if base.is_empty() { "" } else { "\n\n" };
        out.insert(mv.to.to_string(), format!("{base}{gap}{body}\n"));
    }
    // Every file keeps its own line ends; a new one takes those of the source.
    for (path, new) in &mut out {
        let old = files.get(path).unwrap_or(src);
        let crlf = old.matches("\r\n").count();
        if crlf == 0 {
            *new = new.replace("\r\n", "\n");
        } else if crlf == old.matches('\n').count() {
            *new = new.replace("\r\n", "\n").replace('\n', "\r\n");
        }
    }
    Ok((out, notes))
}

fn src_ends_semi(src: &str, l: &Link) -> bool {
    src[l.span.clone()].ends_with(';')
}
