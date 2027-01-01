//! Entry points: where a feature starts (an HTTP route, a CLI command, an MCP tool, a hook, a scheduled job).
//! The patterns are one data table per construct and language; a new framework is a new row, not new code.
//! Scanning is textual and per file at parse time; what an entry reaches is decided later from the call graph.

use crate::parse::Part;

pub const HTTP: &str = "http route";
pub const CLI: &str = "cli command";
pub const MCP: &str = "mcp tool";
pub const HOOK: &str = "hook";
pub const JOB: &str = "scheduled job";

#[derive(Debug, Clone)]
pub struct Entry {
    /// 1-based line of the registration.
    pub line: usize,
    pub kind: &'static str,
    pub label: String,
    /// Indexes (into the file's parts) of parts that are the entry itself: the attributed function, a hook file's functions.
    pub roots: Vec<usize>,
    /// Names the registration or its match arm mentions: handlers and calls, resolved by name against the repo later.
    pub refs: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum How {
    /// A call that registers the entry: its arguments name or contain the handler.
    Call,
    /// An attribute, annotation or decorator on the line above the handler.
    Attr,
}

struct Pat {
    langs: &'static [&'static str],
    kind: &'static str,
    how: How,
    needle: &'static str,
    /// Prefix of the label (the HTTP verb); the first string literal of the registration follows it.
    verb: &'static str,
    /// The first string literal must be a path (starts with `/`): tells `app.get("/x", h)` from `map.get("k")`.
    path_first: bool,
}

const JS: &[&str] = &["typescript", "javascript"];
const PY: &[&str] = &["python"];
const RS: &[&str] = &["rust"];
const CS: &[&str] = &["csharp"];
const GO: &[&str] = &["go"];
const KT: &[&str] = &["kotlin"];

const fn p(
    langs: &'static [&'static str],
    kind: &'static str,
    how: How,
    needle: &'static str,
    verb: &'static str,
    path_first: bool,
) -> Pat {
    Pat {
        langs,
        kind,
        how,
        needle,
        verb,
        path_first,
    }
}

use How::{Attr, Call};

const PATTERNS: &[Pat] = &[
    // C#: minimal API and MVC.
    p(CS, HTTP, Call, ".MapGet(", "GET", false),
    p(CS, HTTP, Call, ".MapPost(", "POST", false),
    p(CS, HTTP, Call, ".MapPut(", "PUT", false),
    p(CS, HTTP, Call, ".MapDelete(", "DELETE", false),
    p(CS, HTTP, Call, ".MapPatch(", "PATCH", false),
    p(CS, HTTP, Attr, "[HttpGet", "GET", false),
    p(CS, HTTP, Attr, "[HttpPost", "POST", false),
    p(CS, HTTP, Attr, "[HttpPut", "PUT", false),
    p(CS, HTTP, Attr, "[HttpDelete", "DELETE", false),
    p(CS, HTTP, Attr, "[HttpPatch", "PATCH", false),
    p(CS, CLI, Call, "new Command(", "", false),
    p(CS, JOB, Call, "RecurringJob.AddOrUpdate", "", false),
    p(CS, JOB, Call, ".WithCronSchedule(", "", false),
    // TypeScript and JavaScript: express, fastify, Nest, commander, the MCP SDK, node-cron.
    p(JS, HTTP, Call, ".get(", "GET", true),
    p(JS, HTTP, Call, ".post(", "POST", true),
    p(JS, HTTP, Call, ".put(", "PUT", true),
    p(JS, HTTP, Call, ".delete(", "DELETE", true),
    p(JS, HTTP, Call, ".patch(", "PATCH", true),
    p(JS, HTTP, Call, ".all(", "ANY", true),
    p(JS, HTTP, Attr, "@Get(", "GET", false),
    p(JS, HTTP, Attr, "@Post(", "POST", false),
    p(JS, HTTP, Attr, "@Put(", "PUT", false),
    p(JS, HTTP, Attr, "@Delete(", "DELETE", false),
    p(JS, HTTP, Attr, "@Patch(", "PATCH", false),
    p(JS, CLI, Call, ".command(", "", false),
    p(JS, MCP, Call, ".registerTool(", "", false),
    p(JS, MCP, Call, "server.tool(", "", false),
    p(JS, JOB, Call, "cron.schedule(", "", false),
    // Python: Flask, FastAPI, argparse, click, typer, the MCP SDK, celery, apscheduler.
    p(PY, HTTP, Attr, ".get(", "GET", true),
    p(PY, HTTP, Attr, ".post(", "POST", true),
    p(PY, HTTP, Attr, ".put(", "PUT", true),
    p(PY, HTTP, Attr, ".delete(", "DELETE", true),
    p(PY, HTTP, Attr, ".patch(", "PATCH", true),
    p(PY, HTTP, Attr, ".route(", "ANY", true),
    p(PY, CLI, Attr, ".command", "", false),
    p(PY, CLI, Attr, ".group", "", false),
    p(PY, CLI, Call, ".add_parser(", "", false),
    p(PY, MCP, Attr, ".tool", "", false),
    p(PY, JOB, Attr, ".task", "", false),
    p(PY, JOB, Attr, "@shared_task", "", false),
    p(PY, JOB, Call, ".add_job(", "", false),
    // Rust: rmcp tools, actix and axum routes, tokio intervals. clap subcommands are read from the enum, below.
    p(RS, MCP, Attr, "#[tool", "", false),
    p(RS, HTTP, Attr, "#[get(", "GET", true),
    p(RS, HTTP, Attr, "#[post(", "POST", true),
    p(RS, HTTP, Attr, "#[put(", "PUT", true),
    p(RS, HTTP, Attr, "#[delete(", "DELETE", true),
    p(RS, HTTP, Call, ".route(", "ANY", true),
    p(RS, JOB, Call, "time::interval(", "", false),
    // Go: net/http, gin, cobra.
    p(GO, HTTP, Call, ".HandleFunc(", "ANY", true),
    p(GO, HTTP, Call, ".GET(", "GET", true),
    p(GO, HTTP, Call, ".POST(", "POST", true),
    p(GO, HTTP, Call, ".PUT(", "PUT", true),
    p(GO, HTTP, Call, ".DELETE(", "DELETE", true),
    p(GO, CLI, Call, "cobra.Command{", "", false),
    // Kotlin: Spring.
    p(KT, HTTP, Attr, "@GetMapping", "GET", false),
    p(KT, HTTP, Attr, "@PostMapping", "POST", false),
    p(KT, HTTP, Attr, "@PutMapping", "PUT", false),
    p(KT, HTTP, Attr, "@DeleteMapping", "DELETE", false),
    p(KT, JOB, Attr, "@Scheduled", "", false),
];

fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Index just past the group opened at `open` (`(`, `[` or `{`), skipping strings; the end of the text when unbalanced.
fn group_end(b: &[u8], open: usize) -> usize {
    let mut depth = 0i32;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            q @ (b'"' | b'`') => i = string_end(b, i, q),
            b'\'' => i = char_or_string_end(b, i),
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Index of the closing quote of the string opened at `i` (the last byte when it never closes).
fn string_end(b: &[u8], mut i: usize, q: u8) -> usize {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            c if c == q => return i,
            _ => {}
        }
        i += 1;
    }
    b.len().saturating_sub(1)
}

/// A single quote opens a string in most languages, a char literal or a lifetime in Rust: only a closed
/// `'x'` or `'\n'` is skipped, anything else is left alone.
fn char_or_string_end(b: &[u8], i: usize) -> usize {
    let close = if b.get(i + 1) == Some(&b'\\') {
        i + 3
    } else {
        i + 2
    };
    if b.get(close) == Some(&b'\'') {
        return close;
    }
    // A string on one line (`'/users'`); a lifetime has no closing quote before the line ends.
    let line_end = b[i + 1..]
        .iter()
        .position(|&c| c == b'\n')
        .map_or(b.len(), |p| i + 1 + p);
    match b[i + 1..line_end].iter().position(|&c| c == b'\'') {
        Some(p) if b[i + 1..i + 1 + p].iter().all(|&c| c != b' ') || p > 2 => i + 1 + p,
        _ => i,
    }
}

fn first_literal(span: &str) -> Option<String> {
    let b = span.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            q @ (b'"' | b'`') => {
                let end = string_end(b, i, q);
                return Some(span[i + 1..end.max(i + 1)].to_string());
            }
            b'\'' => {
                let end = char_or_string_end(b, i);
                if end > i {
                    return Some(span[i + 1..end].to_string());
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Identifiers outside string literals; with `calls_only`, only those followed by `(`.
fn idents(span: &str, calls_only: bool) -> Vec<String> {
    let b = span.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            q @ (b'"' | b'`') => i = string_end(b, i, q),
            b'\'' => i = char_or_string_end(b, i),
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let s = i;
                while i < b.len() && ident_byte(b[i]) {
                    i += 1;
                }
                let mut j = i;
                while j < b.len() && b[j] == b' ' {
                    j += 1;
                }
                if (!calls_only || b.get(j) == Some(&b'(')) && !out.iter().any(|o| o == &span[s..i])
                {
                    out.push(span[s..i].to_string());
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn is_comment(t: &str) -> bool {
    t.starts_with("//")
        || t.starts_with("/*")
        || t.starts_with("* ")
        || (t.starts_with('#') && !t.starts_with("#["))
}

/// Part an attribute on `line` belongs to: the function whose own span holds it (C# and Kotlin keep attributes
/// inside the declaration), else the first part after it with nothing but attributes and comments in between.
fn attr_root(parts: &[Part], lines: &[&str], line: usize) -> Option<usize> {
    let holder = parts
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            matches!(p.kind, "fn" | "method") && p.start_line <= line && line <= p.end_line
        })
        .min_by_key(|(_, p)| p.end_line - p.start_line)
        .map(|(i, _)| i);
    if holder.is_some() {
        return holder;
    }
    let next = parts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.start_line > line)
        .min_by_key(|(_, p)| p.start_line)
        .map(|(i, _)| i)?;
    let mut depth = 0i32;
    for l in line..parts[next].start_line {
        let t = lines.get(l - 1)?.trim();
        if depth <= 0 && !t.is_empty() && !is_comment(t) && !t.starts_with(['#', '[', '@']) {
            return None;
        }
        let mut quoted = false;
        for c in t.chars() {
            match c {
                '"' => quoted = !quoted,
                '(' | '[' if !quoted => depth += 1,
                ')' | ']' if !quoted => depth -= 1,
                _ => {}
            }
        }
    }
    Some(next)
}

fn owner(parts: &[Part], line: usize) -> Option<usize> {
    parts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.start_line <= line && line <= p.end_line)
        .min_by_key(|(_, p)| p.end_line - p.start_line)
        .map(|(i, _)| i)
}

fn join_label(verb: &str, rest: &str) -> String {
    [verb, rest]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Entry points of one file. `path` is repo-relative; a file under a `hooks` directory is a hook as a whole.
pub fn scan(lang: &str, path: &str, text: &str, parts: &[Part]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let bytes = text.as_bytes();
    let mut offset = 0usize;
    for (n, raw) in text.split_inclusive('\n').enumerate() {
        let line = n + 1;
        let start = offset;
        offset += raw.len();
        let t = raw.trim();
        if t.is_empty() || is_comment(t) {
            continue;
        }
        for pat in PATTERNS.iter().filter(|x| x.langs.contains(&lang)) {
            let Some(at) = raw.find(pat.needle) else {
                continue;
            };
            let end = at + pat.needle.len();
            let attr = pat.how == Attr;
            if attr && !t.starts_with(['#', '[', '@']) {
                continue;
            }
            // `#[tool_router]` is not `#[tool]`.
            if !pat.needle.ends_with(['(', '{'])
                && raw.as_bytes().get(end).is_some_and(|&c| ident_byte(c))
            {
                continue;
            }
            let open = if pat.needle.ends_with(['(', '{']) {
                Some(start + end - 1)
            } else {
                raw[end..].find('(').map(|p| start + end + p)
            };
            let from = open.unwrap_or(start + end);
            let span_end = open.map_or(start + raw.len(), |o| group_end(bytes, o));
            let span = &text[from..span_end.max(from)];
            let lit = first_literal(span);
            if pat.path_first && !lit.as_deref().is_some_and(|l| l.starts_with('/')) {
                continue;
            }
            let roots: Vec<usize> = if attr {
                attr_root(parts, &lines, line).into_iter().collect()
            } else {
                Vec::new()
            };
            let fallback = if attr {
                roots.first().map(|&i| parts[i].name.clone())
            } else {
                owner(parts, line).map(|i| parts[i].name.clone())
            }
            .unwrap_or_default();
            let label = join_label(pat.verb, &lit.unwrap_or(fallback));
            let words: Vec<&str> = pat
                .needle
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .collect();
            let refs = if attr {
                Vec::new()
            } else {
                idents(span, false)
                    .into_iter()
                    .filter(|i| !words.contains(&i.as_str()))
                    .collect()
            };
            if label.is_empty() {
                continue;
            }
            out.push(Entry {
                line,
                kind: pat.kind,
                label,
                roots,
                refs,
            });
        }
    }
    if lang == "rust" {
        out.extend(clap_subcommands(text));
    }
    if path.split('/').rev().skip(1).any(|s| s == "hooks") {
        let stem = path.rsplit('/').next().unwrap_or(path);
        let stem = stem.split('.').next().unwrap_or(stem);
        let top: Vec<usize> = (0..parts.len())
            .filter(|&i| {
                !parts.iter().enumerate().any(|(j, q)| {
                    j != i
                        && q.start_byte <= parts[i].start_byte
                        && parts[i].end_byte <= q.end_byte
                        && (q.start_byte, q.end_byte) != (parts[i].start_byte, parts[i].end_byte)
                })
            })
            .collect();
        out.push(Entry {
            line: 1,
            kind: HOOK,
            label: stem.to_string(),
            roots: top,
            refs: Vec::new(),
        });
    }
    out
}

fn kebab(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// A clap `#[derive(Subcommand)]` enum: each variant is a command, its handler is the `match` arm naming it.
fn clap_subcommands(text: &str) -> Vec<Entry> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut offset = 0usize;
    let lines: Vec<(usize, &str)> = text
        .split_inclusive('\n')
        .map(|l| {
            let s = offset;
            offset += l.len();
            (s, l)
        })
        .collect();
    for (i, (_, l)) in lines.iter().enumerate() {
        let t = l.trim();
        if !(t.starts_with("#[derive(") && t.contains("Subcommand")) {
            continue;
        }
        let Some(j) = (i + 1..lines.len()).find(|&j| {
            let t = lines[j].1.trim();
            t.contains("enum ") && !t.starts_with(['#', '/'])
        }) else {
            continue;
        };
        let head = lines[j].1;
        let after = head.split("enum ").nth(1).unwrap_or("");
        let enum_name: String = after
            .chars()
            .take_while(|c| ident_byte(*c as u8) && c.is_ascii())
            .collect();
        let Some(open) = head.find('{').map(|p| lines[j].0 + p) else {
            continue;
        };
        let close = group_end(b, open);
        let mut variants: Vec<(String, usize)> = Vec::new();
        let mut depth = 1i32;
        for (k, (_, l)) in lines.iter().enumerate().skip(j + 1) {
            if lines[k].0 >= close {
                break;
            }
            let t = l.trim();
            if t.starts_with("#[") || t.starts_with("//") {
                continue;
            }
            if depth == 1 && t.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                let name: String = t
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                variants.push((name, k + 1));
            }
            for c in t.chars() {
                match c {
                    '{' | '(' => depth += 1,
                    '}' | ')' => depth -= 1,
                    _ => {}
                }
            }
        }
        for (variant, line) in variants {
            let pat = format!("{enum_name}::{variant}");
            let refs = match_arm(text, &pat, open, close).unwrap_or_default();
            out.push(Entry {
                line,
                kind: CLI,
                label: kebab(&variant),
                roots: Vec::new(),
                refs,
            });
        }
    }
    out
}

/// Names called in the arm that matches `pat` (`Cmd::Find`), outside the enum's own span.
fn match_arm(text: &str, pat: &str, skip_from: usize, skip_to: usize) -> Option<Vec<String>> {
    let b = text.as_bytes();
    let mut from = 0;
    while let Some(p) = text[from..].find(pat) {
        let at = from + p;
        let end = at + pat.len();
        from = end;
        if (at >= skip_from && at < skip_to) || b.get(end).is_some_and(|&c| ident_byte(c)) {
            continue;
        }
        // Find `=>` at depth 0 before the statement ends: otherwise this is a construction, not a pattern.
        let mut i = end;
        let mut depth = 0i32;
        let arrow = loop {
            let Some(&c) = b.get(i) else { break None };
            match c {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth < 0 {
                        break None;
                    }
                }
                b';' if depth == 0 => break None,
                b'=' if depth == 0 && b.get(i + 1) == Some(&b'>') => break Some(i + 2),
                b'"' => i = string_end(b, i, b'"'),
                _ => {}
            }
            i += 1;
        };
        let Some(mut s) = arrow else { continue };
        while b.get(s).is_some_and(|c| c.is_ascii_whitespace()) {
            s += 1;
        }
        let e = if b.get(s) == Some(&b'{') {
            group_end(b, s)
        } else {
            let mut i = s;
            let mut depth = 0i32;
            while let Some(&c) = b.get(i) {
                match c {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => {
                        depth -= 1;
                        if depth < 0 {
                            break;
                        }
                    }
                    b',' if depth == 0 => break,
                    b'"' => i = string_end(b, i, b'"'),
                    _ => {}
                }
                i += 1;
            }
            i
        };
        return Some(idents(&text[s..e.min(text.len())], true));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_and_idents_skip_strings() {
        assert_eq!(first_literal("(\"/x\", h)").as_deref(), Some("/x"));
        assert_eq!(
            idents("(\"/users\", list_users, |r| go(r))", false),
            ["list_users", "r", "go"]
        );
        assert_eq!(idents("a(b) + c", true), ["a"]);
    }

    #[test]
    fn kebab_splits_variants() {
        assert_eq!(kebab("WriteBaseline"), "write-baseline");
        assert_eq!(kebab("Find"), "find");
    }

    fn has(got: &[Entry], kind: &str, label: &str) -> bool {
        got.iter().any(|e| e.kind == kind && e.label == label)
    }

    #[test]
    fn scans_csharp_routes_cli_and_jobs() {
        let src = b"public class PricingController {\n    [HttpGet(\"/cs/items\")]\n    public IActionResult CsGet() { return Ok(); }\n    public void Setup(IEndpointRouteBuilder app) {\n        app.MapPost(\"/cs/post\", CsPost);\n        var cmd = new Command(\"cs-cli\");\n        RecurringJob.AddOrUpdate(\"cs-job\", () => {});\n    }\n}\n";
        let parts = crate::parse::parse(crate::parse::Lang::CSharp, src);
        let got = scan(
            "csharp",
            "Controller.cs",
            std::str::from_utf8(src).unwrap(),
            &parts,
        );
        assert!(has(&got, HTTP, "GET /cs/items"), "{got:?}");
        assert!(has(&got, HTTP, "POST /cs/post"), "{got:?}");
        assert!(has(&got, CLI, "cs-cli"), "{got:?}");
        assert!(has(&got, JOB, "cs-job"), "{got:?}");
    }

    #[test]
    fn scans_javascript_routes_cli_mcp_and_jobs() {
        let src = b"const app = require('express')();\nfunction handler(req, res) {}\napp.get('/js/get', handler);\nprogram.command('js-cli');\nserver.registerTool('js-mcp', handler);\ncron.schedule('0 * * * *', handler);\n";
        let parts = crate::parse::parse(crate::parse::Lang::JavaScript, src);
        let got = scan(
            "javascript",
            "server.js",
            std::str::from_utf8(src).unwrap(),
            &parts,
        );
        assert!(has(&got, HTTP, "GET /js/get"), "{got:?}");
        assert!(has(&got, CLI, "js-cli"), "{got:?}");
        assert!(has(&got, MCP, "js-mcp"), "{got:?}");
        assert!(has(&got, JOB, "0 * * * *"), "{got:?}");
    }

    #[test]
    fn scans_python_routes_cli_mcp_and_jobs() {
        let src = b"@app.get('/py/get')\ndef py_get():\n    return 1\n@cli.command('py-cli')\ndef py_cli():\n    return 1\n@mcp.tool('py-mcp')\ndef py_mcp():\n    return 1\n@celery.task('py-job')\ndef py_job():\n    return 1\nparser.add_parser('py-add')\n";
        let parts = crate::parse::parse(crate::parse::Lang::Python, src);
        let got = scan(
            "python",
            "app.py",
            std::str::from_utf8(src).unwrap(),
            &parts,
        );
        assert!(has(&got, HTTP, "GET /py/get"), "{got:?}");
        assert!(has(&got, CLI, "py-cli"), "{got:?}");
        assert!(has(&got, CLI, "py-add"), "{got:?}");
        assert!(has(&got, MCP, "py-mcp"), "{got:?}");
        assert!(has(&got, JOB, "py-job"), "{got:?}");
    }

    #[test]
    fn scans_rust_attrs_and_clap_subcommands() {
        let src = b"#[get(\"/rs/items\")]\nfn rs_get() {}\n#[tool(name = \"rs-mcp\")]\nfn rs_mcp() {}\nfn setup() {\n    time::interval(Duration::from_secs(60));\n}\n#[derive(Subcommand)]\nenum Cmd {\n    BuildAll,\n}\nfn run(cmd: Cmd) {\n    match cmd {\n        Cmd::BuildAll => build_all(),\n    }\n}\nfn build_all() {}\n";
        let parts = crate::parse::parse(crate::parse::Lang::Rust, src);
        let got = scan("rust", "main.rs", std::str::from_utf8(src).unwrap(), &parts);
        assert!(has(&got, HTTP, "GET /rs/items"), "{got:?}");
        assert!(has(&got, MCP, "rs-mcp"), "{got:?}");
        assert!(has(&got, JOB, "setup"), "{got:?}");
        assert!(has(&got, CLI, "build-all"), "{got:?}");
        let clap = got.iter().find(|e| e.label == "build-all").unwrap();
        assert_eq!(clap.refs, ["build_all"]);
    }

    #[test]
    fn scans_go_routes_and_cobra_commands() {
        let src = b"package main\nfunc main() {\n    r.GET(\"/go/get\", handler)\n    r.HandleFunc(\"/go/handle\", handler)\n    cmd := &cobra.Command{Use: \"go-cli\"}\n}\nfunc handler() {}\n";
        let parts = crate::parse::parse(crate::parse::Lang::Go, src);
        let got = scan("go", "main.go", std::str::from_utf8(src).unwrap(), &parts);
        assert!(has(&got, HTTP, "GET /go/get"), "{got:?}");
        assert!(has(&got, HTTP, "ANY /go/handle"), "{got:?}");
        assert!(has(&got, CLI, "go-cli"), "{got:?}");
    }

    #[test]
    fn scans_kotlin_spring_routes_and_scheduled_jobs() {
        let src = "@GetMapping(\"/kt/items\")\nfun items() {}\n@Scheduled(cron = \"0 * * * * *\")\nfun tick() {}\n";
        let got = scan("kotlin", "Controller.kt", src, &[]);
        assert!(has(&got, HTTP, "GET /kt/items"), "{got:?}");
        assert!(has(&got, JOB, "0 * * * * *"), "{got:?}");
    }

    #[test]
    fn a_hooks_file_is_one_hook_with_its_top_functions_as_roots() {
        let src = b"def check_push():\n    return 1\n";
        let parts = crate::parse::parse(crate::parse::Lang::Python, src);
        let got = scan(
            "python",
            "hooks/pre_push.py",
            std::str::from_utf8(src).unwrap(),
            &parts,
        );
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(has(&got, HOOK, "pre_push"), "{got:?}");
        assert!(!got[0].roots.is_empty());
    }
}
