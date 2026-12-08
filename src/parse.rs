//! Tree-sitter parsing: one source file in, its parts (definitions) out.

use tree_sitter::{Language, Node, Parser};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Python,
    TypeScript,
    Tsx,
    JavaScript,
    Go,
    CSharp,
}

impl Lang {
    pub fn from_path(path: &str) -> Option<Lang> {
        let ext = path.rsplit_once('.')?.1;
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

    pub fn name(self) -> &'static str {
        match self {
            Lang::Rust => "rust",
            Lang::Python => "python",
            Lang::TypeScript | Lang::Tsx => "typescript",
            Lang::JavaScript => "javascript",
            Lang::Go => "go",
            Lang::CSharp => "csharp",
        }
    }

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
        Parser::new().set_language(&self.grammar()).is_ok()
    }

    fn grammar(self) -> Language {
        match self {
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
        }
    }

    /// Node kind -> part kind, for nodes that define a part.
    fn def_kind(self, kind: &str) -> Option<&'static str> {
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
}

pub fn parse(lang: Lang, src: &[u8]) -> Vec<Part> {
    let mut parser = Parser::new();
    if parser.set_language(&lang.grammar()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(src, None) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut scope = Vec::new();
    walk(lang, tree.root_node(), src, &mut scope, &mut out);
    out
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// Iterative: generated or minified files nest deeper than the thread stack allows.
fn walk(lang: Lang, root: Node, src: &[u8], scope: &mut Vec<String>, out: &mut Vec<Part>) {
    enum Step<'t> {
        Visit(Node<'t>),
        Leave,
    }
    let mut stack = vec![Step::Visit(root)];
    let mut cursor = root.walk();
    while let Some(step) = stack.pop() {
        let node = match step {
            Step::Leave => {
                scope.pop();
                continue;
            }
            Step::Visit(n) => n,
        };
        let found = lang
            .def_kind(node.kind())
            .and_then(|k| part(lang, k, node, src, scope));
        if let Some(p) = found {
            scope.push(p.name.clone());
            out.push(p);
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
    })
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
    let mut c = blake3::Hasher::new();
    let mut s = blake3::Hasher::new();
    let mut cursor = node.walk();
    let mut stack = vec![node];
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
    fn renamed_clone_shares_shape_not_content() {
        let a = parse(Lang::Python, b"def f(x):\n    return x + 1\n");
        let b = parse(Lang::Python, b"def g(y):\n    return y + 2\n");
        let c = parse(Lang::Python, b"def h(y):\n    return y * 2\n");
        assert_eq!(a[0].shash, b[0].shash);
        assert_ne!(a[0].chash, b[0].chash);
        assert_ne!(a[0].shash, c[0].shash);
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
