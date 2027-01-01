//! Tree-sitter parsing: one source file in, its parts (definitions) out.

use crate::languages::{self, Def};
use std::borrow::Cow;
use tree_sitter::{Language, Node, Parser, Query, QueryCursor, StreamingIterator, Tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Python,
    TypeScript,
    Tsx,
    JavaScript,
    Go,
    CSharp,
    /// A language a configuration entry defines.
    Added(&'static Def),
}

impl Lang {
    pub fn from_path(path: &str) -> Option<Lang> {
        // Adding a language never opens a file whose name says it holds secrets.
        Lang::compiled_in(path)
            .or_else(|| languages::of(path).filter(|_| !crate::text::secret(path)))
    }

    pub(crate) fn compiled_in(path: &str) -> Option<Lang> {
        path.rsplit_once('.')
            .and_then(|(_, ext)| Lang::built_in_for(ext))
    }

    pub(crate) fn built_in_for(ext: &str) -> Option<Lang> {
        Some(match ext {
            "rs" => Lang::Rust,
            "py" | "pyi" => Lang::Python,
            "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "js" | "mjs" | "cjs" | "jsx" => Lang::JavaScript,
            "go" => Lang::Go,
            "cs" => Lang::CSharp,
            _ => return None,
        })
    }

    /// Language of an extensionless script from its first line: `#!/usr/bin/env python3`, `#!/bin/sh`.
    pub fn from_shebang(line: &str) -> Option<Lang> {
        let mut words = line.strip_prefix("#!")?.split_whitespace();
        let base = |w: &str| w.rsplit('/').next().unwrap_or(w).to_string();
        let mut prog = base(words.next()?);
        if prog == "env" {
            // `env -S node`, `env FOO=1 python3`: the first word that is neither a flag nor an assignment.
            prog = base(words.find(|w| !w.starts_with('-') && !w.contains('='))?);
        }
        // `python3.11` is python.
        let prog = prog.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        Some(match prog {
            "python" => Lang::Python,
            "node" | "nodejs" => Lang::JavaScript,
            "sh" | "bash" | "dash" | "ash" | "ksh" | "zsh" => {
                languages::of("script.sh").filter(|l| l.name() == "bash")?
            }
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Lang::Rust => "rust",
            Lang::Python => "python",
            Lang::TypeScript | Lang::Tsx => "typescript",
            Lang::JavaScript => "javascript",
            Lang::Go => "go",
            Lang::CSharp => "csharp",
            Lang::Added(def) => def.name,
        }
    }

    pub(crate) fn built_in(name: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|l| l.name() == name)
    }

    /// What a file parsed by an added language was parsed with; a built-in one has none.
    pub(crate) fn revision(self) -> Option<&'static str> {
        match self {
            Lang::Added(def) => Some(&def.revision),
            _ => None,
        }
    }

    /// The languages compiled in.
    pub const ALL: [Lang; 7] = [
        Lang::Rust,
        Lang::Python,
        Lang::TypeScript,
        Lang::Tsx,
        Lang::JavaScript,
        Lang::Go,
        Lang::CSharp,
    ];

    /// Whether the compiled-in grammar can be loaded into a parser.
    pub fn grammar_loads(self) -> bool {
        self.grammar()
            .is_some_and(|g| Parser::new().set_language(&g).is_ok())
    }

    /// The compiled-in grammar; an added language's runs only in the sandbox.
    pub(crate) fn grammar(self) -> Option<Language> {
        Some(match self {
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Lang::Added(_) => return None,
        })
    }

    /// Node kind -> part kind, for nodes that define a part.
    pub(crate) fn def_kind(self, kind: &str) -> Option<&'static str> {
        use Lang::*;
        let js = matches!(self, TypeScript | Tsx | JavaScript);
        let ts = matches!(self, TypeScript | Tsx);
        Some(match (self, kind) {
            (Rust, "function_item" | "function_signature_item") => "fn",
            (Rust, "struct_item") => "struct",
            (Rust, "enum_item") => "enum",
            (Rust, "trait_item") => "trait",
            (Rust, "impl_item") => "impl",
            (Rust, "mod_item") => "mod",
            (Rust, "macro_definition") => "macro",
            (Rust, "type_item") => "type",
            (Python, "function_definition") => "fn",
            (Python, "class_definition") => "class",
            (_, "function_declaration" | "generator_function_declaration") if js => "fn",
            (_, "method_definition") if js => "method",
            (_, "class_declaration" | "abstract_class_declaration") if js => "class",
            (_, "variable_declarator") if js => "fn",
            (_, "interface_declaration") if ts => "interface",
            (_, "type_alias_declaration") if ts => "type",
            (_, "enum_declaration") if ts => "enum",
            (Go, "function_declaration") => "fn",
            (Go, "method_declaration") => "method",
            (Go, "type_spec") => "type",
            (CSharp, "method_declaration" | "local_function_statement") => "method",
            (CSharp, "constructor_declaration") => "ctor",
            (CSharp, "class_declaration") => "class",
            (CSharp, "interface_declaration") => "interface",
            (CSharp, "struct_declaration") => "struct",
            (CSharp, "record_declaration") => "record",
            (CSharp, "enum_declaration") => "enum",
            (CSharp, "property_declaration") => "property",
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Part {
    pub kind: &'static str,
    pub name: String,
    pub qname: String,
    pub sig: String,
    pub doc: String,
    pub start_line: usize,
    pub end_line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    /// Identity: blake3 of leaf tokens, comments dropped (formatting-insensitive).
    pub chash: String,
    /// Clone key: blake3 of leaf kinds with identifiers and literals abstracted.
    pub shash: String,
    /// Names this part calls, found in its own body (not in parts nested inside it), once each.
    pub calls: Vec<Call>,
}

/// One call site's callee name and how it was written: `bare` (`f()`), `self` (`self.f()`, `this.f()`,
/// `Self::f()`) or `member` (`x.f()`, `m::f()`, receiver unknown without types).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Call {
    pub name: String,
    pub recv: &'static str,
}

/// Everything one file yields: its parts and the raw import specs it names (`use:`, `mod:`, `py:`, `ts:`, `go:`).
#[derive(Debug, Default)]
pub struct FileParse {
    pub parts: Vec<Part>,
    pub imports: Vec<String>,
    pub errors: Vec<SyntaxError>,
}

/// One syntax problem tree-sitter reports: an ERROR node or a missing expected node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    /// 1-based line and column (column is tree-sitter's 0-based column plus one).
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub kind: String,
    pub missing: bool,
    /// Never filled with raw source text: a malformed line can hold a secret, so errors carry only
    /// the parser's node kind and position.
    pub text: String,
}

/// The tree of a compiled-in language.
pub(crate) fn tree(lang: Lang, src: &[u8]) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.grammar()?).ok()?;
    parser.parse(src, None)
}

/// Syntax errors a change brings in. An added grammar may not know all of its language, so it is believed only
/// about a file it read without an error before the change.
pub fn new_errors(lang: Lang, old: &[u8], new: &[u8]) -> Vec<SyntaxError> {
    if let Lang::Added(def) = lang {
        let read = |src| languages::with_tree(def, src, |t, _| collect_errors(t.root_node()));
        return match read(old) {
            Ok(before) if before.is_empty() => read(new).unwrap_or_default(),
            _ => Vec::new(),
        };
    }
    errors(lang, new)
}

/// Syntax errors and missing nodes of a source file.
pub fn errors(lang: Lang, src: &[u8]) -> Vec<SyntaxError> {
    let Some(tree) = tree(lang, src) else {
        return Vec::new();
    };
    collect_errors(tree.root_node())
}

fn collect_errors(root: Node) -> Vec<SyntaxError> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut cursor = root.walk();
    while let Some(n) = stack.pop() {
        if n.is_error() || n.is_missing() {
            out.push(syntax_error(n));
            continue;
        }
        let kids: Vec<Node> = n.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    out.sort_by_key(|e| (e.line, e.col));
    out
}

fn syntax_error(n: Node) -> SyntaxError {
    let s = n.start_position();
    let e = n.end_position();
    SyntaxError {
        line: s.row + 1,
        col: s.column + 1,
        end_line: e.row + 1,
        end_col: e.column + 1,
        kind: n.kind().to_string(),
        missing: n.is_missing(),
        // Raw source under an ERROR node can contain a secret; never persist or echo it.
        text: String::new(),
    }
}

/// Byte span of the name node of the definition whose span equals `start..end`, when it is `old`.
pub fn definition_name_span(
    lang: Lang,
    src: &[u8],
    start: usize,
    end: usize,
    old: &str,
) -> Option<(usize, usize)> {
    let tree = tree(lang, src)?;
    let root = tree.root_node();
    let mut stack = vec![root];
    let mut cursor = root.walk();
    while let Some(n) = stack.pop() {
        if n.start_byte() == start
            && n.end_byte() == end
            && let Some(target) = (if lang == Lang::Python && n.kind() == "decorated_definition" {
                n.child_by_field_name("definition")
            } else {
                Some(n)
            })
            && let Some(kind) = lang.def_kind(target.kind())
        {
            let name = if kind == "impl" {
                target.child_by_field_name("type")
            } else {
                target.child_by_field_name("name")
            };
            if let Some(name) = name
                && text(name, src) == old
            {
                return Some((name.start_byte(), name.end_byte()));
            }
        }
        let kids: Vec<Node> = n.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    None
}

/// The identifier node naming a call's callee (handles `f`, `x.f`, `a::b`, `new F`, JSX `<F/>`).
fn callee_name_node<'tree>(f: Node<'tree>) -> Option<Node<'tree>> {
    match f.kind() {
        "identifier" | "type_identifier" => Some(f),
        "generic_function" => f.child_by_field_name("function").and_then(callee_name_node),
        "generic_name" => f.named_child(0),
        "scoped_identifier"
        | "field_expression"
        | "attribute"
        | "member_expression"
        | "selector_expression"
        | "member_access_expression"
        | "qualified_name" => {
            let name = ["name", "field", "attribute", "property"]
                .iter()
                .find_map(|k| f.child_by_field_name(k))?;
            if name.kind() == "generic_name" {
                name.named_child(0)
            } else {
                Some(name)
            }
        }
        _ => None,
    }
}

fn call_callee_node<'tree>(lang: Lang, node: Node<'tree>, src: &[u8]) -> Option<Node<'tree>> {
    if matches!(lang, Lang::Tsx | Lang::JavaScript)
        && matches!(
            node.kind(),
            "jsx_opening_element" | "jsx_self_closing_element"
        )
    {
        let name = node.child_by_field_name("name")?;
        let ident = callee_name_node(name)?;
        if text(ident, src)
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
        {
            return Some(ident);
        }
        return None;
    }
    let field = match (lang, node.kind()) {
        (Lang::Rust | Lang::Go, "call_expression") => "function",
        (Lang::Python, "call") => "function",
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "call_expression") => "function",
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "new_expression") => "constructor",
        (Lang::CSharp, "invocation_expression") => "function",
        (Lang::CSharp, "object_creation_expression") => "type",
        _ => return None,
    };
    let callee = node.child_by_field_name(field)?;
    callee_name_node(callee)
}

/// A symbol binding in one import/use/export statement: the identifier spans for `old` and the
/// import specs that statement names (resolved against files by the caller).
pub struct ImportNames {
    pub specs: Vec<String>,
    pub spans: Vec<(usize, usize)>,
}

/// Identifier spans in a file that reference the old name at a call site (optionally only inside
/// `within`), skipping call sites shadowed by a local binding. Comments, strings and locals are
/// never included.
pub fn reference_spans(
    lang: Lang,
    src: &[u8],
    old: &str,
    within: Option<(usize, usize)>,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let Some(tree) = tree(lang, src) else {
        return out;
    };
    let mut shadow = 0usize;
    walk_reference(
        lang,
        tree.root_node(),
        src,
        old,
        within,
        &mut shadow,
        &mut out,
    );
    out.sort_unstable();
    out.dedup();
    out
}

fn walk_reference(
    lang: Lang,
    node: Node,
    src: &[u8],
    old: &str,
    within: Option<(usize, usize)>,
    shadow: &mut usize,
    out: &mut Vec<(usize, usize)>,
) {
    if *shadow == 0
        && let Some(callee) = call_callee_node(lang, node, src)
        && text(callee, src) == old
        && within.is_none_or(|(s, e)| callee.start_byte() >= s && callee.end_byte() <= e)
    {
        out.push((callee.start_byte(), callee.end_byte()));
    }
    let shadows = scope_shadows(lang, node, src, old);
    // Python evaluates defaults, annotations and decorators in the enclosing scope; a function's
    // parameters/locals shadow only its body.
    let body = (lang == Lang::Python && matches!(node.kind(), "function_definition" | "lambda"))
        .then(|| node.child_by_field_name("body"))
        .flatten();
    let mut cursor = node.walk();
    let kids: Vec<Node> = node.children(&mut cursor).collect();
    for child in kids {
        let scoped = shadows && (body.is_none() || body.is_some_and(|b| b.id() == child.id()));
        if scoped {
            *shadow += 1;
        }
        walk_reference(lang, child, src, old, within, shadow, out);
        if scoped {
            *shadow -= 1;
        }
    }
}

fn is_import_node(lang: Lang, n: Node) -> bool {
    matches!(
        (lang, n.kind()),
        (Lang::Rust, "use_declaration")
            | (Lang::Python, "import_statement" | "import_from_statement")
            | (
                Lang::TypeScript | Lang::Tsx | Lang::JavaScript,
                "import_statement" | "export_statement"
            )
            | (Lang::Go, "import_spec")
    )
}

/// Import statement bindings of `old` with the specs each statement names.
pub fn import_bindings(lang: Lang, src: &[u8], old: &str) -> Vec<ImportNames> {
    let mut out = Vec::new();
    let Some(tree) = tree(lang, src) else {
        return out;
    };
    let mut stack = vec![tree.root_node()];
    let mut cursor = tree.root_node().walk();
    while let Some(n) = stack.pop() {
        if is_import_node(lang, n) {
            let mut specs = Vec::new();
            import_of(lang, n, src, &mut specs);
            let mut spans = Vec::new();
            collect_import_bindings(lang, n, src, old, &mut spans);
            if !specs.is_empty() && !spans.is_empty() {
                out.push(ImportNames { specs, spans });
            }
            continue;
        }
        let kids: Vec<Node> = n.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    out
}

fn collect_import_bindings(
    lang: Lang,
    n: Node,
    src: &[u8],
    old: &str,
    out: &mut Vec<(usize, usize)>,
) {
    match lang {
        Lang::Python if n.kind() == "import_from_statement" => {
            let Some(module) = n.child_by_field_name("module_name") else {
                return;
            };
            if text(module, src).chars().all(|c| c == '.') {
                // `from . import x` imports a module, not a symbol from a module.
                return;
            }
            let mut c = n.walk();
            for child in n.named_children(&mut c) {
                if child.start_byte() == module.start_byte()
                    && child.end_byte() == module.end_byte()
                {
                    continue;
                }
                let name = if child.kind() == "aliased_import" {
                    child.child_by_field_name("name")
                } else if matches!(child.kind(), "dotted_name" | "identifier") {
                    Some(child)
                } else {
                    None
                };
                if let Some(leaf) = name.and_then(last_identifier)
                    && text(leaf, src) == old
                {
                    out.push((leaf.start_byte(), leaf.end_byte()));
                }
            }
        }
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript
            if matches!(n.kind(), "import_statement" | "export_statement") =>
        {
            let mut stack = vec![n];
            let mut cursor = n.walk();
            while let Some(x) = stack.pop() {
                if matches!(x.kind(), "import_specifier" | "export_specifier") {
                    let mut c = x.walk();
                    if let Some(id) = x
                        .named_children(&mut c)
                        .find(|ch| matches!(ch.kind(), "identifier" | "type_identifier"))
                        && text(id, src) == old
                    {
                        out.push((id.start_byte(), id.end_byte()));
                    }
                    continue;
                }
                let kids: Vec<Node> = x.children(&mut cursor).collect();
                stack.extend(kids.into_iter().rev());
            }
        }
        Lang::Rust if n.kind() == "use_declaration" => {
            if let Some(arg) = n.child_by_field_name("argument") {
                rust_use_names(arg, src, old, out);
            }
        }
        _ => {}
    }
}

fn last_identifier<'tree>(n: Node<'tree>) -> Option<Node<'tree>> {
    if matches!(n.kind(), "identifier" | "type_identifier") {
        return Some(n);
    }
    let mut cursor = n.walk();
    let kids: Vec<Node> = n.named_children(&mut cursor).collect();
    kids.into_iter().rev().find_map(last_identifier)
}

fn rust_use_names(n: Node, src: &[u8], old: &str, out: &mut Vec<(usize, usize)>) {
    match n.kind() {
        "identifier" | "type_identifier" => {
            if text(n, src) == old {
                out.push((n.start_byte(), n.end_byte()));
            }
        }
        "scoped_identifier" => {
            let name = n.child_by_field_name("name").or_else(|| last_identifier(n));
            if let Some(id) = name
                && matches!(id.kind(), "identifier" | "type_identifier")
                && text(id, src) == old
            {
                out.push((id.start_byte(), id.end_byte()));
            }
        }
        "use_as_clause" => {
            let path = n.child_by_field_name("path").or_else(|| {
                let mut cursor = n.walk();
                n.named_children(&mut cursor).next()
            });
            if let Some(path) = path {
                rust_use_names(path, src, old, out);
            }
        }
        "use_list" => {
            let mut cursor = n.walk();
            let kids: Vec<Node> = n.named_children(&mut cursor).collect();
            for kid in kids {
                rust_use_names(kid, src, old, out);
            }
        }
        "scoped_use_list" => {
            let list = n.child_by_field_name("list").or_else(|| {
                let mut cursor = n.walk();
                n.named_children(&mut cursor)
                    .find(|ch| ch.kind() == "use_list")
            });
            if let Some(list) = list {
                rust_use_names(list, src, old, out);
            }
        }
        _ => {}
    }
}

fn scope_shadows(lang: Lang, n: Node, src: &[u8], old: &str) -> bool {
    match lang {
        Lang::Python => py_scope_shadows(n, src, old),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => js_scope_shadows(n, src, old),
        Lang::Rust => rust_scope_shadows(n, src, old),
        Lang::Go => go_scope_shadows(n, src, old),
        Lang::CSharp => cs_scope_shadows(n, src, old),
        Lang::Added(_) => false,
    }
}

// ---------- Python scopes ----------

fn py_scope_kind(kind: &str) -> bool {
    matches!(
        kind,
        "function_definition"
            | "lambda"
            | "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression"
    )
}

fn py_pattern_binds(n: Node, src: &[u8], old: &str) -> bool {
    match n.kind() {
        "identifier" => text(n, src) == old,
        "default_parameter" | "typed_default_parameter" | "typed_parameter" => {
            let name = n.child_by_field_name("name").or_else(|| {
                let mut cursor = n.walk();
                n.named_children(&mut cursor).next()
            });
            name.is_some_and(|name| py_pattern_binds(name, src, old))
        }
        "pattern_list"
        | "tuple_pattern"
        | "list_pattern"
        | "list_splat_pattern"
        | "dictionary_splat_pattern"
        | "parenthesized_pattern" => {
            let mut cursor = n.walk();
            n.named_children(&mut cursor)
                .any(|ch| py_pattern_binds(ch, src, old))
        }
        _ => false,
    }
}

fn py_parameters_bind(n: Node, src: &[u8], old: &str) -> bool {
    let mut cursor = n.walk();
    n.named_children(&mut cursor).any(|ch| match ch.kind() {
        "identifier" => text(ch, src) == old,
        "default_parameter" | "typed_default_parameter" | "typed_parameter" => {
            let name = ch.child_by_field_name("name").or_else(|| {
                let mut c = ch.walk();
                ch.named_children(&mut c).next()
            });
            name.is_some_and(|name| py_pattern_binds(name, src, old))
        }
        "list_splat_pattern" | "dictionary_splat_pattern" => {
            let mut c = ch.walk();
            ch.named_children(&mut c)
                .any(|x| py_pattern_binds(x, src, old))
        }
        _ => py_pattern_binds(ch, src, old),
    })
}

fn py_scope_shadows(n: Node, src: &[u8], old: &str) -> bool {
    match n.kind() {
        "function_definition" => {
            let params = n
                .child_by_field_name("parameters")
                .is_some_and(|p| py_parameters_bind(p, src, old));
            if params {
                return true;
            }
            n.child_by_field_name("body").is_some_and(|body| {
                let (binds, global) = py_scan_bindings(body, src, old);
                binds && !global
            })
        }
        "lambda" => {
            let params = n
                .child_by_field_name("parameters")
                .or_else(|| {
                    let mut c = n.walk();
                    n.named_children(&mut c)
                        .find(|ch| ch.kind() == "lambda_parameters")
                })
                .is_some_and(|p| py_parameters_bind(p, src, old));
            if params {
                return true;
            }
            n.child_by_field_name("body")
                .is_some_and(|body| py_named_expr_binds(body, src, old))
        }
        "list_comprehension"
        | "set_comprehension"
        | "dictionary_comprehension"
        | "generator_expression" => {
            let mut stack = vec![n];
            let mut cursor = n.walk();
            while let Some(x) = stack.pop() {
                if x.id() != n.id() && py_scope_kind(x.kind()) {
                    continue;
                }
                if x.kind() == "for_in_clause"
                    && x.child_by_field_name("left")
                        .is_some_and(|left| py_pattern_binds(left, src, old))
                {
                    return true;
                }
                let kids: Vec<Node> = x.children(&mut cursor).collect();
                stack.extend(kids.into_iter().rev());
            }
            false
        }
        _ => false,
    }
}

fn py_named_expr_binds(n: Node, src: &[u8], old: &str) -> bool {
    let mut stack = vec![n];
    let mut cursor = n.walk();
    while let Some(x) = stack.pop() {
        if x.kind() == "named_expression" {
            let left = x.child_by_field_name("name").or_else(|| {
                let mut c = x.walk();
                x.named_children(&mut c).next()
            });
            if left.is_some_and(|l| text(l, src) == old) {
                return true;
            }
        }
        let kids: Vec<Node> = x.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    false
}

fn py_scan_bindings(n: Node, src: &[u8], old: &str) -> (bool, bool) {
    let mut binds = false;
    let mut global = false;
    let mut stack = vec![n];
    let mut cursor = n.walk();
    while let Some(x) = stack.pop() {
        if x.id() != n.id() && py_scope_kind(x.kind()) {
            // Nested functions/lambdas/comprehensions have their own scopes; a nested def's
            // name still binds in this scope.
            if x.kind() == "function_definition"
                && x.child_by_field_name("name")
                    .is_some_and(|name| text(name, src) == old)
            {
                binds = true;
            }
            continue;
        }
        match x.kind() {
            "parameters" | "lambda_parameters" => {
                if py_parameters_bind(x, src, old) {
                    binds = true;
                }
                continue;
            }
            "assignment" | "augmented_assignment" => {
                if x.child_by_field_name("left")
                    .is_some_and(|left| py_pattern_binds(left, src, old))
                {
                    binds = true;
                }
            }
            "named_expression" => {
                let left = x.child_by_field_name("name").or_else(|| {
                    let mut c = x.walk();
                    x.named_children(&mut c).next()
                });
                if left.is_some_and(|l| text(l, src) == old) {
                    binds = true;
                }
            }
            "for_statement" | "for_in_clause" => {
                if x.child_by_field_name("left")
                    .is_some_and(|left| py_pattern_binds(left, src, old))
                {
                    binds = true;
                }
            }
            "with_item" | "except_clause" => {
                let alias = x.child_by_field_name("alias").or_else(|| {
                    let mut c = x.walk();
                    x.named_children(&mut c)
                        .find(|ch| ch.kind() == "as_pattern")
                });
                if alias.is_some_and(|a| py_pattern_binds(a, src, old)) {
                    binds = true;
                }
            }
            "as_pattern" => {
                let mut c = x.walk();
                if let Some(last) = x.named_children(&mut c).last()
                    && text(last, src) == old
                {
                    binds = true;
                }
            }
            "global_statement" | "nonlocal_statement" => {
                let mut c = x.walk();
                if x.named_children(&mut c).any(|ch| text(ch, src) == old) {
                    global = true;
                }
            }
            "import_statement" => {
                let mut c = x.walk();
                for ch in x.named_children(&mut c) {
                    if ch.kind() == "aliased_import" {
                        if ch
                            .child_by_field_name("alias")
                            .is_some_and(|a| text(a, src) == old)
                        {
                            binds = true;
                        }
                    } else if let Some(first) = last_identifier(ch).or_else(|| {
                        let mut cc = ch.walk();
                        ch.named_children(&mut cc).next()
                    }) {
                        let _ = first;
                        if py_import_first_binds(ch, src, old) {
                            binds = true;
                        }
                    }
                }
            }
            "import_from_statement" => {
                let module = x.child_by_field_name("module_name");
                let mut c = x.walk();
                for ch in x.named_children(&mut c) {
                    if module.is_some_and(|m| {
                        ch.start_byte() == m.start_byte() && ch.end_byte() == m.end_byte()
                    }) {
                        continue;
                    }
                    if ch.kind() == "aliased_import" {
                        let local = ch
                            .child_by_field_name("alias")
                            .or_else(|| ch.child_by_field_name("name"));
                        if local.is_some_and(|l| text(l, src) == old) {
                            binds = true;
                        }
                    } else if last_identifier(ch).is_some_and(|l| text(l, src) == old) {
                        binds = true;
                    }
                }
            }
            _ => {}
        }
        let kids: Vec<Node> = x.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    (binds, global)
}

fn py_import_first_binds(n: Node, src: &[u8], old: &str) -> bool {
    let mut stack = vec![n];
    let mut cursor = n.walk();
    while let Some(x) = stack.pop() {
        if x.kind() == "identifier" {
            return text(x, src) == old;
        }
        let kids: Vec<Node> = x.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    false
}

// ---------- JS/TS scopes ----------

fn js_function_kind(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration"
            | "function_expression"
            | "arrow_function"
            | "method_definition"
            | "generator_function_declaration"
            | "generator_function"
    )
}

fn js_scope_kind(kind: &str) -> bool {
    js_function_kind(kind)
        || matches!(
            kind,
            "statement_block"
                | "catch_clause"
                | "for_statement"
                | "for_in_statement"
                | "switch_body"
        )
}

fn js_pattern_binds(n: Node, src: &[u8], old: &str) -> bool {
    match n.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => text(n, src) == old,
        "pair_pattern" => n
            .child_by_field_name("value")
            .or_else(|| {
                let mut c = n.walk();
                n.named_children(&mut c).last()
            })
            .is_some_and(|value| js_pattern_binds(value, src, old)),
        "assignment_pattern" => n
            .child_by_field_name("left")
            .or_else(|| {
                let mut c = n.walk();
                n.named_children(&mut c).next()
            })
            .is_some_and(|left| js_pattern_binds(left, src, old)),
        "rest_pattern" => {
            let mut c = n.walk();
            n.named_children(&mut c)
                .any(|ch| js_pattern_binds(ch, src, old))
        }
        "object_pattern" | "array_pattern" | "parenthesized_pattern" => {
            let mut c = n.walk();
            n.named_children(&mut c)
                .any(|ch| js_pattern_binds(ch, src, old))
        }
        "required_parameter" | "optional_parameter" => n
            .child_by_field_name("pattern")
            .or_else(|| {
                let mut c = n.walk();
                n.named_children(&mut c)
                    .find(|ch| ch.kind() != "type_annotation")
            })
            .is_some_and(|pat| js_pattern_binds(pat, src, old)),
        _ => false,
    }
}

fn js_params_bind(n: Node, src: &[u8], old: &str) -> bool {
    if let Some(param) = n.child_by_field_name("parameter") {
        return js_pattern_binds(param, src, old);
    }
    let params = n.child_by_field_name("parameters").or_else(|| {
        let mut c = n.walk();
        n.named_children(&mut c)
            .find(|ch| ch.kind() == "formal_parameters")
    });
    let Some(params) = params else {
        return false;
    };
    let mut c = params.walk();
    params.named_children(&mut c).any(|p| match p.kind() {
        "identifier" => text(p, src) == old,
        "rest_pattern" | "object_pattern" | "array_pattern" | "assignment_pattern"
        | "required_parameter" | "optional_parameter" => js_pattern_binds(p, src, old),
        "formal_parameters" => js_params_bind(p, src, old),
        _ => false,
    })
}

fn js_scope_shadows(n: Node, src: &[u8], old: &str) -> bool {
    if js_function_kind(n.kind()) {
        if js_params_bind(n, src, old) {
            return true;
        }
        if let Some(body) = n.child_by_field_name("body") {
            let mut stack = vec![body];
            let mut cursor = body.walk();
            while let Some(x) = stack.pop() {
                if js_function_kind(x.kind()) {
                    continue;
                }
                if matches!(x.kind(), "variable_declaration" | "lexical_declaration")
                    && js_declaration_binds(x, src, old)
                {
                    return true;
                }
                if x.kind() == "variable_declarator"
                    && x.child_by_field_name("name")
                        .is_some_and(|name| js_pattern_binds(name, src, old))
                {
                    return true;
                }
                let kids: Vec<Node> = x.children(&mut cursor).collect();
                stack.extend(kids.into_iter().rev());
            }
        }
        return false;
    }
    match n.kind() {
        "statement_block" | "switch_body" => {
            let mut stack: Vec<Node> = {
                let mut c = n.walk();
                n.named_children(&mut c).collect()
            };
            let mut cursor = n.walk();
            while let Some(x) = stack.pop() {
                if js_scope_kind(x.kind()) {
                    continue;
                }
                match x.kind() {
                    "lexical_declaration" | "variable_declaration" => {
                        if js_declaration_binds(x, src, old) {
                            return true;
                        }
                        continue;
                    }
                    "function_declaration"
                    | "class_declaration"
                    | "generator_function_declaration" => {
                        if x.child_by_field_name("name")
                            .is_some_and(|name| text(name, src) == old)
                        {
                            return true;
                        }
                        continue;
                    }
                    _ => {}
                }
                let kids: Vec<Node> = x.children(&mut cursor).collect();
                stack.extend(kids.into_iter().rev());
            }
            false
        }
        "catch_clause" => n
            .child_by_field_name("parameter")
            .is_some_and(|p| js_pattern_binds(p, src, old)),
        "for_statement" => {
            let mut c = n.walk();
            n.children(&mut c).any(|ch| match ch.kind() {
                "lexical_declaration" | "variable_declaration" => {
                    js_declaration_binds(ch, src, old)
                }
                _ => false,
            })
        }
        "for_in_statement" => {
            let declares = {
                let mut c = n.walk();
                n.children(&mut c)
                    .any(|ch| matches!(ch.kind(), "let" | "const" | "var"))
            };
            declares
                && n.child_by_field_name("left")
                    .is_some_and(|left| js_pattern_binds(left, src, old))
        }
        _ => false,
    }
}

fn js_declaration_binds(decl: Node, src: &[u8], old: &str) -> bool {
    let mut stack = vec![decl];
    let mut cursor = decl.walk();
    while let Some(x) = stack.pop() {
        if x.kind() == "variable_declarator"
            && x.child_by_field_name("name")
                .is_some_and(|name| js_pattern_binds(name, src, old))
        {
            return true;
        }
        if x.kind() == "variable_declarator" {
            // Don't let a declarator's initializer initializer calls matter; only names bind.
            continue;
        }
        let kids: Vec<Node> = x.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    false
}

// ---------- Rust scopes ----------

fn rust_pattern_binds(n: Node, src: &[u8], old: &str) -> bool {
    match n.kind() {
        "identifier" => text(n, src) == old,
        "mut_pattern"
        | "reference_pattern"
        | "tuple_pattern"
        | "slice_pattern"
        | "or_pattern"
        | "captured_pattern"
        | "box_pattern"
        | "remaining_field_pattern" => {
            let mut c = n.walk();
            n.named_children(&mut c)
                .any(|ch| rust_pattern_binds(ch, src, old))
        }
        "field_pattern" => n
            .child_by_field_name("pattern")
            .is_some_and(|p| rust_pattern_binds(p, src, old)),
        "range_pattern" | "literal_pattern" | "path_pattern" | "type" => false,
        _ => false,
    }
}

fn rust_params_bind(n: Node, src: &[u8], old: &str) -> bool {
    let params = n.child_by_field_name("parameters").or_else(|| {
        let mut c = n.walk();
        n.named_children(&mut c)
            .find(|ch| matches!(ch.kind(), "parameters" | "closure_parameters"))
    });
    let Some(params) = params else {
        return false;
    };
    let mut c = params.walk();
    params.named_children(&mut c).any(|p| {
        if matches!(
            p.kind(),
            "parameter" | "self_parameter" | "closure_parameter" | "identifier"
        ) {
            let pat = p.child_by_field_name("pattern").unwrap_or(p);
            rust_pattern_binds(pat, src, old)
        } else {
            false
        }
    })
}

fn rust_scope_shadows(n: Node, src: &[u8], old: &str) -> bool {
    match n.kind() {
        "function_item" | "closure_expression" => rust_params_bind(n, src, old),
        "for_expression" | "match_arm" => n
            .child_by_field_name("pattern")
            .is_some_and(|p| rust_pattern_binds(p, src, old)),
        "block" => {
            let mut stack: Vec<Node> = {
                let mut c = n.walk();
                n.named_children(&mut c).collect()
            };
            let mut cursor = n.walk();
            while let Some(x) = stack.pop() {
                if matches!(x.kind(), "closure_expression" | "function_item" | "block") {
                    // A nested function/closure/block has its own scope; but nested item names
                    // inside this block? Blocks are scanned at their own level, items handled there.
                    continue;
                }
                match x.kind() {
                    "let_declaration" => {
                        let pat = x.child_by_field_name("pattern").or_else(|| {
                            let mut c = x.walk();
                            x.named_children(&mut c).next()
                        });
                        if pat.is_some_and(|p| rust_pattern_binds(p, src, old)) {
                            return true;
                        }
                        continue;
                    }
                    "function_item" | "struct_item" | "enum_item" | "type_item" | "const_item"
                    | "static_item" | "mod_item" | "trait_item" => {
                        if x.child_by_field_name("name")
                            .is_some_and(|name| text(name, src) == old)
                        {
                            return true;
                        }
                        continue;
                    }
                    "use_declaration" => {
                        let mut spans = Vec::new();
                        collect_rust_use_spans(x, src, old, &mut spans);
                        if !spans.is_empty() {
                            return true;
                        }
                        continue;
                    }
                    _ => {}
                }
                let kids: Vec<Node> = x.children(&mut cursor).collect();
                stack.extend(kids.into_iter().rev());
            }
            false
        }
        _ => false,
    }
}

fn collect_rust_use_spans(n: Node, src: &[u8], old: &str, out: &mut Vec<(usize, usize)>) {
    if n.kind() == "use_declaration"
        && let Some(arg) = n.child_by_field_name("argument")
    {
        rust_use_names(arg, src, old, out);
    }
}

// ---------- Go scopes ----------

fn go_scope_kind(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration" | "method_declaration" | "func_literal" | "block"
    )
}

fn go_param_list_binds(n: Node, src: &[u8], old: &str) -> bool {
    if n.kind() != "parameter_list" {
        return false;
    }
    let mut cursor = n.walk();
    n.named_children(&mut cursor).any(|p| {
        if matches!(
            p.kind(),
            "parameter_declaration" | "variadic_parameter_declaration"
        ) {
            let mut c = p.walk();
            p.named_children(&mut c)
                .any(|ch| ch.kind() == "identifier" && text(ch, src) == old)
        } else {
            false
        }
    })
}

fn go_scope_shadows(n: Node, src: &[u8], old: &str) -> bool {
    match n.kind() {
        "function_declaration" | "method_declaration" | "func_literal" => {
            let mut cursor = n.walk();
            let fields: Vec<Node> = n
                .children(&mut cursor)
                .filter(|ch| {
                    matches!(
                        ch.kind(),
                        "parameter_list" | "receiver" | "result" | "type_parameters"
                    )
                })
                .collect();
            for f in fields {
                if f.kind() == "parameter_list" {
                    if go_param_list_binds(f, src, old) {
                        return true;
                    }
                } else {
                    let mut c = f.walk();
                    let list = f
                        .named_children(&mut c)
                        .find(|ch| ch.kind() == "parameter_list");
                    if let Some(list) = list {
                        if go_param_list_binds(list, src, old) {
                            return true;
                        }
                    } else if go_param_list_binds(f, src, old) {
                        return true;
                    }
                }
            }
            false
        }
        "block" => {
            let mut stack: Vec<Node> = {
                let mut c = n.walk();
                n.named_children(&mut c).collect()
            };
            let mut cursor = n.walk();
            while let Some(x) = stack.pop() {
                if go_scope_kind(x.kind()) {
                    continue;
                }
                match x.kind() {
                    "short_var_declaration" => {
                        if x.child_by_field_name("left")
                            .is_some_and(|left| go_ident_list_has(left, src, old))
                        {
                            return true;
                        }
                        continue;
                    }
                    "var_spec" | "const_spec" => {
                        let mut c = x.walk();
                        let binds = x
                            .named_children(&mut c)
                            .any(|ch| ch.kind() == "identifier" && text(ch, src) == old);
                        if binds {
                            return true;
                        }
                        continue;
                    }
                    "type_spec" => {
                        if x.child_by_field_name("name")
                            .is_some_and(|name| text(name, src) == old)
                        {
                            return true;
                        }
                        continue;
                    }
                    "range_clause" => {
                        if x.child_by_field_name("left")
                            .is_some_and(|left| go_ident_list_has(left, src, old))
                        {
                            return true;
                        }
                        continue;
                    }
                    _ => {}
                }
                let kids: Vec<Node> = x.children(&mut cursor).collect();
                stack.extend(kids.into_iter().rev());
            }
            false
        }
        _ => false,
    }
}

fn go_ident_list_has(n: Node, src: &[u8], old: &str) -> bool {
    if n.kind() == "identifier" {
        return text(n, src) == old;
    }
    let mut c = n.walk();
    n.named_children(&mut c)
        .any(|ch| go_ident_list_has(ch, src, old))
}

// ---------- C# scopes ----------

fn cs_function_kind(kind: &str) -> bool {
    matches!(
        kind,
        "method_declaration"
            | "constructor_declaration"
            | "local_function_statement"
            | "lambda_expression"
            | "simple_lambda_expression"
            | "parenthesized_lambda_expression"
    )
}

fn cs_scope_kind(kind: &str) -> bool {
    cs_function_kind(kind)
        || matches!(
            kind,
            "block" | "catch_clause" | "for_statement" | "foreach_statement"
        )
}

fn cs_parameter_binds(p: Node, src: &[u8], old: &str) -> bool {
    // The parameter's last identifier child is its name (its type may also be an identifier).
    let mut c = p.walk();
    p.named_children(&mut c)
        .filter(|ch| ch.kind() == "identifier")
        .last()
        .is_some_and(|name| text(name, src) == old)
}

fn cs_params_bind(n: Node, src: &[u8], old: &str) -> bool {
    if let Some(p) = n.child_by_field_name("parameter") {
        if p.kind() == "identifier" {
            if text(p, src) == old {
                return true;
            }
        } else if cs_parameter_binds(p, src, old) {
            return true;
        }
    }
    let params = n.child_by_field_name("parameters").or_else(|| {
        let mut c = n.walk();
        n.named_children(&mut c)
            .find(|ch| ch.kind() == "parameter_list")
    });
    if let Some(params) = params {
        if params.kind() == "identifier" {
            return text(params, src) == old;
        }
        let mut c = params.walk();
        if params
            .named_children(&mut c)
            .any(|p| p.kind() == "parameter" && cs_parameter_binds(p, src, old))
        {
            return true;
        }
    }
    false
}

fn cs_scope_shadows(n: Node, src: &[u8], old: &str) -> bool {
    if cs_function_kind(n.kind()) {
        if cs_params_bind(n, src, old) {
            return true;
        }
        // Parameters of lambdas can also be a direct identifier child.
        return false;
    }
    match n.kind() {
        "block" => {
            let mut stack: Vec<Node> = {
                let mut c = n.walk();
                n.named_children(&mut c).collect()
            };
            let mut cursor = n.walk();
            while let Some(x) = stack.pop() {
                if cs_scope_kind(x.kind()) || x.kind() == "class_declaration" {
                    continue;
                }
                match x.kind() {
                    "local_declaration_statement" => {
                        if cs_local_decl_binds(x, src, old) {
                            return true;
                        }
                        continue;
                    }
                    "local_function_statement"
                    | "class_declaration"
                    | "struct_declaration"
                    | "interface_declaration"
                    | "enum_declaration" => {
                        if x.child_by_field_name("name")
                            .is_some_and(|name| text(name, src) == old)
                        {
                            return true;
                        }
                        continue;
                    }
                    _ => {}
                }
                let kids: Vec<Node> = x.children(&mut cursor).collect();
                stack.extend(kids.into_iter().rev());
            }
            false
        }
        "catch_clause" => {
            let mut c = n.walk();
            n.named_children(&mut c).any(|ch| {
                ch.kind() == "catch_declaration"
                    && ch
                        .child_by_field_name("name")
                        .or_else(|| {
                            let mut cc = ch.walk();
                            ch.named_children(&mut cc)
                                .filter(|x| x.kind() == "identifier")
                                .last()
                        })
                        .is_some_and(|name| text(name, src) == old)
            })
        }
        _ => false,
    }
}

fn cs_local_decl_binds(n: Node, src: &[u8], old: &str) -> bool {
    let mut stack = vec![n];
    let mut cursor = n.walk();
    while let Some(x) = stack.pop() {
        if x.kind() == "variable_declarator" {
            let name = x.child_by_field_name("name").or_else(|| {
                let mut c = x.walk();
                x.named_children(&mut c)
                    .find(|ch| matches!(ch.kind(), "identifier" | "generic_name"))
            });
            if name.is_some_and(|name| {
                let leaf = last_identifier(name).unwrap_or(name);
                text(leaf, src) == old
            }) {
                return true;
            }
            continue;
        }
        let kids: Vec<Node> = x.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    false
}

/// A named value declared outside every function: not a part, but what a reader of a file also looks for.
#[derive(Debug)]
pub struct Constant {
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub end_line: usize,
    /// The source line the declaration starts on.
    pub text: String,
}

/// Module-level constants and variables that hold no function (those are parts), in source order. C# has no module
/// level, so there it is the `const` and `static readonly` fields.
pub fn constants(lang: Lang, src: &[u8]) -> Vec<Constant> {
    let Some(tree) = tree(lang, src) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut inside = vec![tree.root_node()];
    while let Some(holder) = inside.pop() {
        let mut cursor = holder.walk();
        for n in holder.named_children(&mut cursor) {
            match (lang, n.kind()) {
                (Lang::Rust, "const_item" | "static_item") => found.push(n),
                (Lang::Rust, "mod_item" | "impl_item" | "trait_item" | "declaration_list") => {
                    inside.push(n)
                }
                (Lang::Python, "expression_statement") => {
                    found.extend(n.named_child(0).filter(|c| c.kind() == "assignment"))
                }
                (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "export_statement") => {
                    inside.push(n)
                }
                (
                    Lang::TypeScript | Lang::Tsx | Lang::JavaScript,
                    "lexical_declaration" | "variable_declaration",
                ) => {
                    let mut c = n.walk();
                    let plain = n.named_children(&mut c).any(|d| {
                        d.kind() == "variable_declarator"
                            && !d.child_by_field_name("value").is_some_and(|v| {
                                matches!(
                                    v.kind(),
                                    "arrow_function" | "function_expression" | "function"
                                )
                            })
                    });
                    if plain {
                        found.push(n);
                    }
                }
                (Lang::Go, "const_declaration" | "var_declaration" | "var_spec_list") => {
                    inside.push(n)
                }
                (Lang::Go, "const_spec" | "var_spec") => found.push(n),
                (
                    Lang::CSharp,
                    "namespace_declaration"
                    | "file_scoped_namespace_declaration"
                    | "class_declaration"
                    | "struct_declaration"
                    | "record_declaration"
                    | "declaration_list",
                ) => inside.push(n),
                (Lang::CSharp, "field_declaration") => {
                    let mut c = n.walk();
                    let has: Vec<&str> = n
                        .children(&mut c)
                        .filter(|m| m.kind() == "modifier")
                        .map(|m| text(m, src))
                        .collect();
                    if has.contains(&"const")
                        || (has.contains(&"static") && has.contains(&"readonly"))
                    {
                        found.push(n);
                    }
                }
                _ => {}
            }
        }
    }
    found.sort_by_key(|n| n.start_byte());
    let lines: Vec<&[u8]> = src.split(|&b| b == b'\n').collect();
    found
        .into_iter()
        .map(|n| {
            let row = n.start_position().row;
            Constant {
                start_byte: n.start_byte(),
                end_byte: n.end_byte(),
                start_line: row + 1,
                end_line: n.end_position().row + 1,
                text: String::from_utf8_lossy(lines.get(row).copied().unwrap_or_default())
                    .trim()
                    .to_string(),
            }
        })
        .collect()
}

/// The row of the first place the grammar could not read, when there is one.
pub(crate) fn error_line(node: tree_sitter::Node) -> Option<usize> {
    if node.is_error() || node.is_missing() {
        return Some(node.start_position().row);
    }
    if !node.has_error() {
        return None;
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).find_map(error_line)
}

/// The syntax tree of a file, for code that reads more than its parts.
pub(crate) fn syntax_tree(lang: Lang, src: &[u8]) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.grammar()?).ok()?;
    parser.parse(src, None)
}

pub fn parse(lang: Lang, src: &[u8]) -> Vec<Part> {
    parse_file(lang, src).parts
}

/// Nothing when the parser failed; what is stored goes through `try_parse_file`, which tells that from an empty file.
pub fn parse_file(lang: Lang, src: &[u8]) -> FileParse {
    try_parse_file(lang, src).unwrap_or_default()
}

/// Source as text. A byte that is not UTF-8 reads as its Latin-1 letter, so an old file's names are not cut.
pub fn readable(src: &[u8]) -> Cow<'_, str> {
    if let Ok(text) = std::str::from_utf8(src) {
        return Cow::Borrowed(text);
    }
    let mut text = String::with_capacity(src.len() + src.len() / 8);
    for chunk in src.utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(chunk.invalid().iter().map(|&b| char::from(b)));
    }
    Cow::Owned(text)
}

/// None when the grammar did not load or the parser gave up. Byte offsets are those of `src`.
pub fn try_parse_file(lang: Lang, src: &[u8]) -> Option<FileParse> {
    let text = match readable(src) {
        Cow::Borrowed(_) => return parse_bytes(lang, src),
        Cow::Owned(text) => text,
    };
    let mut out = parse_bytes(lang, text.as_bytes())?;
    // Where each such letter grew from one byte to two: the parser's offsets are past `src`'s by as many.
    let mut grown = Vec::new();
    let mut at = 0;
    for chunk in src.utf8_chunks() {
        at += chunk.valid().len();
        for _ in chunk.invalid() {
            grown.push(at + 1);
            at += 2;
        }
    }
    let back = |offset: usize| offset - grown.partition_point(|&g| g < offset);
    for part in &mut out.parts {
        part.start_byte = back(part.start_byte);
        part.end_byte = back(part.end_byte);
    }
    Some(out)
}

fn parse_bytes(lang: Lang, src: &[u8]) -> Option<FileParse> {
    if let Lang::Added(def) = lang {
        return languages::with_tree(def, src, |tree, query| read_query(def, tree, query, src))
            .ok();
    }
    let tree = tree(lang, src)?;
    let mut out = FileParse {
        errors: collect_errors(tree.root_node()),
        ..Default::default()
    };
    let mut scope = Vec::new();
    walk(lang, tree.root_node(), src, &mut scope, &mut out);
    Some(out)
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// Iterative: generated or minified files nest deeper than the thread stack allows.
fn walk(lang: Lang, root: Node, src: &[u8], scope: &mut Vec<String>, out: &mut FileParse) {
    enum Step<'t> {
        Visit(Node<'t>),
        VisitInner(Node<'t>),
        Leave,
    }
    let mut stack = vec![Step::Visit(root)];
    let mut cursor = root.walk();
    // Indices (into out.parts) of the parts the walk is inside of; a call belongs to the innermost.
    let mut open: Vec<usize> = Vec::new();
    while let Some(step) = stack.pop() {
        let (node, skip_part) = match step {
            Step::Leave => {
                scope.pop();
                open.pop();
                continue;
            }
            Step::Visit(n) => (n, false),
            Step::VisitInner(n) => (n, true),
        };
        if let Some(c) = call_of(lang, node, src)
            && let Some(&i) = open.last()
        {
            let parts: &mut Vec<Part> = &mut out.parts;
            if !parts[i].calls.contains(&c) {
                parts[i].calls.push(c);
            }
        }
        import_of(lang, node, src, &mut out.imports);
        if lang == Lang::Python
            && node.kind() == "decorated_definition"
            && let Some(inner) = node.child_by_field_name("definition")
            && let Some(k) = lang.def_kind(inner.kind())
            && let Some(mut p) = part(lang, k, inner, src, scope)
        {
            // A decorator runs as part of the definition's import-time behavior; keep it inside
            // the part span so calls there belong to this part and rename reaches them.
            p.start_line = node.start_position().row + 1;
            p.end_line = node.end_position().row + 1;
            p.start_byte = node.start_byte();
            p.end_byte = node.end_byte();
            let (chash, shash) = hashes(node, src);
            p.chash = chash;
            p.shash = shash;
            scope.push(p.name.clone());
            open.push(out.parts.len());
            out.parts.push(p);
            stack.push(Step::Leave);
            stack.push(Step::VisitInner(inner));
            let mut c = node.walk();
            let decs: Vec<Node> = node
                .children(&mut c)
                .filter(|ch| ch.id() != inner.id())
                .collect();
            stack.extend(decs.into_iter().rev().map(Step::Visit));
            continue;
        }
        let found = if skip_part {
            None
        } else {
            lang.def_kind(node.kind())
                .and_then(|k| part(lang, k, node, src, scope))
        };
        if let Some(p) = found {
            scope.push(p.name.clone());
            open.push(out.parts.len());
            out.parts.push(p);
            stack.push(Step::Leave);
        }
        let kids: Vec<Node> = node.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev().map(Step::Visit));
    }
}

fn part(lang: Lang, kind: &'static str, node: Node, src: &[u8], scope: &[String]) -> Option<Part> {
    // JS/TS `const f = () => ...` is a part only when its value is a function.
    if node.kind() == "variable_declarator" {
        let v = node.child_by_field_name("value")?;
        if !matches!(
            v.kind(),
            "arrow_function" | "function_expression" | "function"
        ) {
            return None;
        }
    }
    let name = if node.kind() == "impl_item" {
        let ty = text(node.child_by_field_name("type")?, src);
        match node.child_by_field_name("trait") {
            Some(t) => format!("{} for {}", text(t, src), ty),
            None => ty.to_string(),
        }
    } else {
        text(node.child_by_field_name("name")?, src).to_string()
    };
    if name.is_empty() {
        return None;
    }
    let body = node
        .child_by_field_name("body")
        .or_else(|| node.child_by_field_name("value"));
    let sig_end = body.map_or(node.end_byte(), |b| b.start_byte());
    let sig = collapse(std::str::from_utf8(&src[node.start_byte()..sig_end]).unwrap_or(""));
    let mut scope = scope.to_vec();
    if lang == Lang::Go
        && node.kind() == "method_declaration"
        && let Some(t) = node
            .child_by_field_name("receiver")
            .and_then(go_receiver_type)
    {
        scope.push(text(t, src).to_string());
    }
    let qname = if scope.is_empty() {
        name.clone()
    } else {
        format!("{}.{}", scope.join("."), name)
    };
    let (chash, shash) = hashes(node, src);
    Some(Part {
        kind,
        name,
        qname,
        sig: sig.trim_end_matches(['=', ' ']).to_string(),
        doc: doc(lang, node, src),
        start_line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
        chash,
        shash,
        calls: Vec::new(),
    })
}

/// The callee of a call node: `f(x)`, `x.f(y)`, `new F()`, and a JSX component usage `<F />`.
fn call_of(lang: Lang, node: Node, src: &[u8]) -> Option<Call> {
    if matches!(lang, Lang::Tsx | Lang::JavaScript)
        && matches!(
            node.kind(),
            "jsx_opening_element" | "jsx_self_closing_element"
        )
    {
        let name = node.child_by_field_name("name")?;
        let call = callee(name, src)?;
        // `<div />` is an intrinsic element, not a component part; only uppercase names are uses.
        if call
            .name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
        {
            return Some(call);
        }
        return None;
    }
    let field = match (lang, node.kind()) {
        (Lang::Rust | Lang::Go, "call_expression") => "function",
        (Lang::Python, "call") => "function",
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "call_expression") => "function",
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "new_expression") => "constructor",
        (Lang::CSharp, "invocation_expression") => "function",
        (Lang::CSharp, "object_creation_expression") => "type",
        _ => return None,
    };
    callee(node.child_by_field_name(field)?, src)
}

fn callee(f: Node, src: &[u8]) -> Option<Call> {
    let bare = |n: Node| {
        Some(Call {
            name: text(n, src).to_string(),
            recv: "bare",
        })
    };
    match f.kind() {
        "identifier" | "type_identifier" => bare(f),
        // Rust `f::<T>(..)`, C# `F<T>(..)`.
        "generic_function" => callee(f.child_by_field_name("function")?, src),
        "generic_name" => bare(f.named_child(0)?),
        "scoped_identifier"
        | "field_expression"
        | "attribute"
        | "member_expression"
        | "selector_expression"
        | "member_access_expression"
        | "qualified_name" => {
            let pick = |names: &[&str]| names.iter().find_map(|n| f.child_by_field_name(n));
            let name = pick(&["name", "field", "attribute", "property"])?;
            let name = if name.kind() == "generic_name" {
                name.named_child(0)?
            } else {
                name
            };
            let recv = pick(&[
                "value",
                "object",
                "operand",
                "expression",
                "path",
                "qualifier",
            ])
            .map_or("", |r| text(r, src));
            Some(Call {
                name: text(name, src).to_string(),
                recv: if matches!(recv, "self" | "this" | "Self" | "cls" | "base") {
                    "self"
                } else {
                    "member"
                },
            })
        }
        _ => None,
    }
}

/// The part kind a query's `@definition.<kind>` names; `function` is the name tags queries use for `fn`.
fn added_kind(capture: &str) -> Option<&str> {
    let kind = capture.strip_prefix("definition.")?;
    Some(if kind == "function" { "fn" } else { kind })
}

/// A file of an added language, read through its query. Captures follow tree-sitter's tags queries:
/// `@definition.<kind>` with `@name`, `@reference.call` with `@name`, and `@import`.
fn read_query(def: &'static Def, tree: &Tree, query: &Query, src: &[u8]) -> FileParse {
    let mut out = FileParse::default();
    let names = query.capture_names();
    // (node, body beside it, name, kind) of definitions.
    let mut defs: Vec<(Node, Option<Node>, Node, &str)> = Vec::new();
    let mut calls: Vec<Node> = Vec::new();
    let mut imports: Vec<Node> = Vec::new();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), src);
    while let Some(m) = matches.next() {
        let captured = |wanted: &str| {
            m.captures()
                .iter()
                .find(|c| names[c.index as usize] == wanted)
                .map(|c| c.node)
        };
        let (name, body) = (captured("name"), captured("body"));
        for c in m.captures() {
            let capture = names[c.index as usize];
            if capture == "import" {
                imports.push(c.node);
            } else if let (Some(kind), Some(name)) = (added_kind(capture), name) {
                defs.push((c.node, body, name, kind));
            } else if let ("reference.call", Some(name)) = (capture, name) {
                calls.push(name);
            }
        }
    }
    // One name is one part: the widest node that defines it.
    let end = |n: &Node, body: &Option<Node>| body.map_or(n.end_byte(), |b| b.end_byte());
    defs.sort_by_key(|(n, body, name, _)| {
        (
            name.start_byte(),
            n.start_byte(),
            std::cmp::Reverse(end(n, body)),
        )
    });
    defs.dedup_by_key(|(_, _, name, _)| name.id());
    // Outer before inner.
    defs.sort_by_key(|(n, body, ..)| (n.start_byte(), std::cmp::Reverse(end(n, body))));
    let defined: std::collections::HashSet<usize> =
        defs.iter().map(|(_, _, name, _)| name.id()).collect();
    let mut open: Vec<usize> = Vec::new();
    for (node, beside, name, kind) in defs {
        let name = text(name, src).to_string();
        if name.is_empty() {
            continue;
        }
        while open
            .last()
            .is_some_and(|&i| out.parts[i].end_byte <= node.start_byte())
        {
            open.pop();
        }
        let scope = open.last().map(|&i| out.parts[i].qname.as_str());
        let qname = scope.map_or(name.clone(), |s| format!("{s}.{name}"));
        let last = beside.unwrap_or(node);
        let whole = String::from_utf8_lossy(&src[node.start_byte()..last.end_byte()]);
        let sig = match beside.or_else(|| node.child_by_field_name("body")) {
            Some(body) => {
                String::from_utf8_lossy(&src[node.start_byte()..body.start_byte()]).into_owned()
            }
            // No named body: what stands before the block, else the first line.
            None => match whole.split_once('{') {
                Some((head, _)) => head.to_string(),
                None => whole.lines().next().unwrap_or("").to_string(),
            },
        };
        let (chash, shash) = hashes_of(node, beside, src);
        open.push(out.parts.len());
        out.parts.push(Part {
            kind: languages::kind(def, kind),
            name,
            qname,
            sig: collapse(&sig).trim_end_matches(['=', ' ']).to_string(),
            doc: doc(Lang::Added(def), node, src),
            start_line: node.start_position().row + 1,
            end_line: last.end_position().row + 1,
            start_byte: node.start_byte(),
            end_byte: last.end_byte(),
            chash,
            shash,
            calls: Vec::new(),
        });
    }
    // Where definitions are macros (Elixir's `def add(x)`), the name defined looks like a call.
    calls.retain(|n| !defined.contains(&n.id()));
    calls.sort_by_key(Node::start_byte);
    for name in calls {
        let at = name.start_byte();
        let before = src[..at].trim_ascii_end();
        let call = Call {
            name: text(name, src).to_string(),
            recv: if [b".".as_slice(), b"::", b"->", b"?."]
                .iter()
                .any(|m| before.ends_with(m))
            {
                "member"
            } else {
                "bare"
            },
        };
        let around = out
            .parts
            .iter_mut()
            .rev()
            .find(|p| p.start_byte <= at && at < p.end_byte);
        if let Some(p) = around
            && !p.calls.contains(&call)
        {
            p.calls.push(call);
        }
    }
    imports.sort_by_key(Node::start_byte);
    out.imports = imports
        .into_iter()
        .map(|n| {
            format!(
                "{}:{}",
                def.name,
                text(n, src).trim_matches(['"', '\'', '`', '<', '>'])
            )
        })
        .collect();
    out
}

/// Raw import specs a node names; `graph::resolve_import` turns them into files.
fn import_of(lang: Lang, node: Node, src: &[u8], out: &mut Vec<String>) {
    let unquote = |s: &str| s.trim_matches(['"', '\'', '`']).to_string();
    match (lang, node.kind()) {
        (Lang::Rust, "use_declaration") => {
            if let Some(a) = node.child_by_field_name("argument") {
                let t: String = text(a, src).split_whitespace().collect();
                let head = t.split('{').next().unwrap_or("").trim_end_matches("::");
                if !head.is_empty() {
                    out.push(format!("use:{head}"));
                }
            }
        }
        (Lang::Rust, "mod_item") if node.child_by_field_name("body").is_none() => {
            if let Some(n) = node.child_by_field_name("name") {
                out.push(format!("mod:{}", text(n, src)));
            }
        }
        (Lang::Python, "import_statement") => {
            let mut c = node.walk();
            for n in node.children_by_field_name("name", &mut c) {
                let n = if n.kind() == "aliased_import" {
                    n.child_by_field_name("name").unwrap_or(n)
                } else {
                    n
                };
                out.push(format!("py:{}", text(n, src)));
            }
        }
        (Lang::Python, "import_from_statement") => {
            let Some(m) = node.child_by_field_name("module_name") else {
                return;
            };
            let m = text(m, src);
            if m.chars().all(|c| c == '.') {
                // `from . import x` names the module `.x`.
                let mut c = node.walk();
                for n in node.children_by_field_name("name", &mut c) {
                    let n = if n.kind() == "aliased_import" {
                        n.child_by_field_name("name").unwrap_or(n)
                    } else {
                        n
                    };
                    out.push(format!("py:{m}{}", text(n, src)));
                }
            } else {
                out.push(format!("py:{m}"));
            }
        }
        (
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript,
            "import_statement" | "export_statement",
        ) => {
            if let Some(s) = node.child_by_field_name("source") {
                out.push(format!("ts:{}", unquote(text(s, src))));
            }
        }
        (Lang::Go, "import_spec") => {
            if let Some(p) = node.child_by_field_name("path") {
                out.push(format!("go:{}", unquote(text(p, src))));
            }
        }
        _ => {}
    }
}

/// `func (b *BlobStore) Put` -> the `BlobStore` type identifier.
fn go_receiver_type(receiver: Node) -> Option<Node> {
    let mut stack = vec![receiver];
    let mut cursor = receiver.walk();
    while let Some(n) = stack.pop() {
        if n.kind() == "type_identifier" {
            return Some(n);
        }
        let kids: Vec<Node> = n.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    None
}

fn is_comment(n: Node) -> bool {
    n.kind().contains("comment")
}

fn doc(lang: Lang, node: Node, src: &[u8]) -> String {
    let mut lines = Vec::new();
    // Comments sit before the outermost wrapper (export, decorators, `const` declaration).
    let mut anchor = node;
    while let Some(p) = anchor.parent() {
        let wraps = matches!(
            p.kind(),
            "export_statement"
                | "decorated_definition"
                | "lexical_declaration"
                | "variable_declaration"
        );
        if !wraps {
            break;
        }
        anchor = p;
    }
    let mut prev = anchor.prev_sibling();
    while let Some(p) = prev {
        if is_comment(p) {
            lines.push(text(p, src).to_string());
        } else if p.kind() != "attribute_item" {
            break;
        }
        prev = p.prev_sibling();
    }
    lines.reverse();
    if lang == Lang::Python {
        let first = node
            .child_by_field_name("body")
            .and_then(|b| b.named_child(0));
        if let Some(first) = first {
            let is_docstring = first.kind() == "expression_statement"
                && first.named_child(0).is_some_and(|s| s.kind() == "string");
            if is_docstring {
                lines.push(text(first, src).to_string());
            }
        }
    }
    collapse(&lines.join(" ").replace(['/', '*', '#', '"', '\''], " "))
}

fn hashes(node: Node, src: &[u8]) -> (String, String) {
    hashes_of(node, None, src)
}

fn hashes_of(node: Node, beside: Option<Node>, src: &[u8]) -> (String, String) {
    let mut c = blake3::Hasher::new();
    let mut s = blake3::Hasher::new();
    let mut cursor = node.walk();
    let mut stack: Vec<Node> = beside.into_iter().chain([node]).collect();
    while let Some(n) = stack.pop() {
        if is_comment(n) {
            continue;
        }
        if n.child_count() == 0 {
            let k = n.kind();
            let t = text(n, src);
            c.update(t.as_bytes());
            c.update(b"\x00");
            let abstracted = k.contains("identifier")
                || k.contains("literal")
                || k.contains("string")
                || k.contains("number")
                || k == "integer"
                || k == "float";
            s.update(if abstracted {
                b"$" as &[u8]
            } else {
                t.as_bytes()
            });
            s.update(b"\x00");
            continue;
        }
        let kids: Vec<Node> = n.children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    (
        c.finalize().to_hex()[..32].to_string(),
        s.finalize().to_hex()[..32].to_string(),
    )
}

/// Split identifiers and phrases into lowercase words: `parseConfigFile` -> parse config file.
pub fn split_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;
    for ch in s.chars() {
        if !ch.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev = None;
            continue;
        }
        if let Some(p) = prev {
            let boundary = (p.is_lowercase() && ch.is_uppercase())
                || (p.is_alphabetic() && ch.is_numeric())
                || (p.is_numeric() && ch.is_alphabetic());
            if boundary && !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
        }
        cur.extend(ch.to_lowercase());
        prev = Some(ch);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_camel_snake_and_digits() {
        assert_eq!(
            split_words("parseConfigFile_v2 HTTPServer"),
            ["parse", "config", "file", "v", "2", "httpserver"]
        );
    }

    #[test]
    fn rust_parts_have_scope_and_doc() {
        let src = b"/// Adds.\nfn add(a: i32) -> i32 { a }\nimpl Foo { fn bar(&self) {} }\n";
        let p = parse(Lang::Rust, src);
        let names: Vec<_> = p.iter().map(|p| p.qname.as_str()).collect();
        assert_eq!(names, ["add", "Foo", "Foo.bar"]);
        assert_eq!(p[0].doc, "Adds.");
        assert_eq!(p[0].sig, "fn add(a: i32) -> i32");
    }

    #[test]
    fn go_method_is_qualified_by_receiver_type() {
        let p = parse(
            Lang::Go,
            b"package s\nfunc (b *BlobStore) Put(k string) error { return nil }\n",
        );
        assert_eq!(p[0].qname, "BlobStore.Put");
    }

    #[test]
    fn deep_nesting_does_not_overflow_the_stack() {
        let depth = 100_000;
        let src = format!(
            "const x = {}{};\nfunction after() {{}}\n",
            "[".repeat(depth),
            "]".repeat(depth)
        );
        let p = parse(Lang::JavaScript, src.as_bytes());
        assert!(p.iter().any(|p| p.name == "after"));
    }

    #[test]
    fn shebang_names_python_node_and_shells() {
        assert_eq!(
            Lang::from_shebang("#!/usr/bin/env python3"),
            Some(Lang::Python)
        );
        assert_eq!(
            Lang::from_shebang("#!/usr/bin/python3.11"),
            Some(Lang::Python)
        );
        assert_eq!(
            Lang::from_shebang("#!/usr/bin/env -S node --experimental"),
            Some(Lang::JavaScript)
        );
        assert_eq!(
            Lang::from_shebang("#!/usr/bin/node"),
            Some(Lang::JavaScript)
        );
        assert_eq!(
            Lang::from_shebang("#!/bin/sh").map(|l| l.name()),
            crate::languages::of("script.sh").map(|l| l.name())
        );
        assert_eq!(Lang::from_shebang("#!/usr/bin/env ruby"), None);
        assert_eq!(Lang::from_shebang("not a shebang"), None);
    }

    #[test]
    fn renamed_clone_shares_shape_not_content() {
        let a = parse(Lang::Python, b"def f(x):\n    return x + 1\n");
        let b = parse(Lang::Python, b"def g(y):\n    return y + 2\n");
        let c = parse(Lang::Python, b"def h(y):\n    return y * 2\n");
        assert_eq!(a[0].shash, b[0].shash);
        assert_ne!(a[0].chash, b[0].chash);
        assert_ne!(a[0].shash, c[0].shash);
    }

    #[test]
    fn jsx_component_usage_is_a_reference_and_intrinsics_are_not() {
        let p = parse(
            Lang::Tsx,
            b"export function Button() { return <div><Icon /></div>; }\nfunction Use() { return <Button />; }\n",
        );
        let use_part = p.iter().find(|p| p.name == "Use").unwrap();
        let names: Vec<&str> = use_part.calls.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Button"]);
    }

    #[test]
    fn ts_import_type_queries_are_clean_syntax() {
        for (lang, src) in [
            (
                Lang::TypeScript,
                "const f = async (orig: any) => await orig<typeof import(\"../lib/stepup.ts\")>();\n",
            ),
            (
                Lang::TypeScript,
                "const d: (list: import(\"./x.ts\").AmAlert[]) => void = () => {};\n",
            ),
            (
                Lang::Tsx,
                "vi.mock(\"../lib/stepup.ts\", async (orig) => ({ ...(await orig<typeof import(\"../lib/stepup.ts\")>()), x: 1 }));\n",
            ),
        ] {
            let errs = errors(lang, src.as_bytes());
            assert!(errs.is_empty(), "{src}: {errs:?}");
        }
    }

    #[test]
    fn csharp_contextual_keywords_as_local_names_are_clean_syntax() {
        let src = "namespace N;\npublic sealed class X {\n    void M() {\n        var with = new Foo();\n        var partial = true;\n        foreach (var file in files) { partial = false; }\n    }\n}\n";
        let errs = errors(Lang::CSharp, src.as_bytes());
        assert!(errs.is_empty(), "{errs:?}");
        let parts = parse(Lang::CSharp, src.as_bytes());
        assert_eq!(
            parts.iter().map(|p| p.qname.as_str()).collect::<Vec<_>>(),
            ["X", "X.M"]
        );
    }

    #[test]
    fn syntax_errors_name_the_line_and_missing_or_unexpected_token() {
        let ok = errors(Lang::Rust, b"fn add(a: i32) -> i32 { a + 1 }\n");
        assert!(ok.is_empty(), "{ok:?}");
        let errs = errors(Lang::Rust, b"fn add(a: i32) -> i32 {\n    a + 1\n");
        assert!(!errs.is_empty());
        assert!(errs.iter().any(|e| e.missing && e.line == 1) || errs.iter().any(|e| e.line >= 1));
        assert_eq!(errs, {
            let mut v = errs.clone();
            v.sort_by_key(|e| (e.line, e.col));
            v
        });
    }

    #[test]
    fn ts_arrow_const_is_a_part_and_plain_const_is_not() {
        let p = parse(
            Lang::TypeScript,
            b"// Loads one.\nexport const load = async (id: string) => { return id; };\nconst n = 3;\n",
        );
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].name, "load");
        assert_eq!(p[0].doc, "Loads one.");
    }
}
