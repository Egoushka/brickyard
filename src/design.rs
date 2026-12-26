//! Design parts: tokens, components, patterns and rules parsed from DESIGN.md, CSS and TSX.
//!
//! The design domain shares the code store but keeps its own facts in `design_*` tables, so code queries stay
//! unchanged when CSS or DESIGN.md files are indexed. No model is consulted: a token is a declaration, a component
//! is an uppercase TSX/JSX/TS/JS function or a CSS class, and two components are the same shape when the code
//! parser's clone key (`shash`) matches or the CSS selector normalises to the same string.

use crate::store::{PARSER_VERSION, Store};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// One design file the walker saw. `repo` is empty in a per-root store.
pub struct DesignFile {
    pub repo: String,
    pub rel: String,
    pub mtime: i64,
    pub size: i64,
    pub abs: PathBuf,
}

/// A parsed design part before it is written to the store.
#[derive(Debug, Clone)]
struct Part {
    line: usize,
    level: i64,
    kind: &'static str,
    name: String,
    qname: String,
    value: String,
    sig: String,
    doc: String,
    chash: String,
    shape: String,
}

/// One rationale row parsed from DESIGN.md: a stated value, a decision with its category, why and
/// verification, or an external-verification claim.
#[derive(Debug, Clone)]
struct Rationale {
    line: usize,
    kind: &'static str,
    name: String,
    category: String,
    why: String,
    verify: String,
}

/// One design part. Serialized as is by every `design --json` read command.
#[derive(Clone, serde::Serialize)]
pub struct Hit {
    pub repo: String,
    pub path: String,
    pub line: i64,
    /// 1 tokens, 2 components, 3 patterns and rules.
    pub level: i64,
    pub kind: String,
    pub name: String,
    pub qname: String,
    pub value: String,
    #[serde(rename = "signature")]
    pub sig: String,
    pub doc: String,
    #[serde(rename = "shape_hash")]
    pub shape: String,
    #[serde(rename = "content_hash")]
    pub chash: String,
    pub used_by: i64,
    pub approved_by: i64,
}

/// Columns of `design_parts` that `hit_row` reads.
const HIT_COLS: &str = "repo, path, line, level, kind, name, qname, value, sig, doc, shape, chash, used_by, approved_by";

fn hit_row(r: &rusqlite::Row) -> rusqlite::Result<Hit> {
    Ok(Hit {
        repo: r.get(0)?,
        path: r.get(1)?,
        line: r.get(2)?,
        level: r.get(3)?,
        kind: r.get(4)?,
        name: r.get(5)?,
        qname: r.get(6)?,
        value: r.get(7)?,
        sig: r.get(8)?,
        doc: r.get(9)?,
        shape: r.get(10)?,
        chash: r.get(11)?,
        used_by: r.get(12)?,
        approved_by: r.get(13)?,
    })
}

/// Directories never walked for design parts.
fn skip_segment(rel: &str) -> bool {
    rel.split('/').any(|s| {
        matches!(
            s,
            "node_modules" | "target" | "dist" | "dist-bundle" | "dist-e2e" | "build" | ".git"
        )
    })
}

pub fn is_design_file(rel: &str) -> bool {
    if skip_segment(rel) || crate::text::secret(rel) {
        return false;
    }
    let leaf = rel.rsplit('/').next().unwrap_or(rel);
    if leaf.eq_ignore_ascii_case("DESIGN.md") {
        return true;
    }
    if (rel.starts_with("skills/ui-design/") || rel.contains("/skills/ui-design/"))
        && leaf.ends_with(".md")
    {
        return true;
    }
    leaf.ends_with(".css") && !leaf.ends_with(".min.css")
}

pub fn is_unsupported_design_file(rel: &str) -> bool {
    if skip_segment(rel) || is_design_file(rel) {
        return false;
    }
    let leaf = rel.rsplit('/').next().unwrap_or(rel);
    let ext = leaf.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    matches!(ext, "scss" | "sass" | "less")
        || matches!(
            leaf,
            "theme.json" | "tokens.json" | "tailwind.config.js" | "tailwind.config.ts"
        )
}

fn hash(s: &str) -> String {
    blake3::hash(s.as_bytes()).to_hex()[..32].to_string()
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Trim a CSS or frontmatter comment outside quoted strings.
fn strip_comment(s: &str) -> String {
    let mut out = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in s.chars() {
        if escaped {
            out.push(c);
            escaped = false;
            continue;
        }
        if c == '\\' && quote.is_some() {
            out.push(c);
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            out.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                out.push(c);
            }
            '#' => break,
            _ => out.push(c),
        }
    }
    out.trim().to_string()
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    let t = t
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .or_else(|| t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
        .unwrap_or(t);
    t.to_string()
}

fn push_part(
    out: &mut Vec<Part>,
    line: usize,
    level: i64,
    kind: &'static str,
    name: String,
    value: String,
    doc: String,
) {
    let value = collapse(&value);
    let doc = collapse(&doc);
    let shape = if !value.is_empty() {
        value.to_ascii_lowercase()
    } else if !doc.is_empty() {
        doc.to_ascii_lowercase()
    } else {
        name.to_ascii_lowercase()
    };
    let chash = hash(if value.is_empty() { &doc } else { &value });
    out.push(Part {
        line,
        level,
        kind,
        qname: name.clone(),
        name,
        chash,
        shape,
        value,
        sig: String::new(),
        doc,
    });
}

/// Strip block comments and return text with comments replaced by spaces.
fn without_block_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(start) = rest.find("/*") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            if let Some(end) = after.find("*/") {
                out.push(' ');
                rest = &after[end + 2..];
            } else {
                break;
            }
        } else {
            out.push_str(rest);
            break;
        }
    }
    out
}

fn parse_css(text: &str) -> Vec<Part> {
    let mut out = Vec::new();
    let body = without_block_comments(text);
    for (idx, raw) in body.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        // Custom property declarations: one or several per line.
        let mut rest = line;
        while let Some(pos) = rest.find("--") {
            let after = &rest[pos + 2..];
            let name_len = after
                .chars()
                .take_while(|c| css_name_char(*c))
                .map(char::len_utf8)
                .sum::<usize>();
            if name_len == 0 {
                rest = after;
                continue;
            }
            let tail = &after[name_len..];
            let tail = tail.trim_start();
            if !tail.starts_with(':') {
                rest = tail;
                continue;
            }
            let name = format!("--{}", &after[..name_len]);
            let after_colon = &tail[1..];
            let value_end = after_colon.find(';').unwrap_or(after_colon.len());
            let value = after_colon[..value_end].trim();
            if !value.is_empty() {
                push_part(
                    &mut out,
                    line_no,
                    1,
                    "token",
                    name,
                    value.to_string(),
                    String::new(),
                );
            }
            if value_end < after_colon.len() {
                rest = &after_colon[value_end + 1..];
            } else {
                break;
            }
        }
        // Selector lines: `.a, .b {` gives one class part per class.
        if let Some(pos) = line.find('{') {
            let selector = line[..pos].trim();
            if !selector.starts_with('@') && !selector.is_empty() {
                for class in css_classes(selector) {
                    let chash = hash(&class);
                    out.push(Part {
                        line: line_no,
                        level: 2,
                        kind: "class",
                        qname: class.clone(),
                        name: class.clone(),
                        value: selector.to_string(),
                        sig: selector.to_string(),
                        doc: String::new(),
                        chash,
                        shape: class.to_ascii_lowercase(),
                    });
                }
            }
        }
    }
    out
}

/// A character of a style name. CSS allows letters outside ASCII in one, so `.créer` is one name.
fn css_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

fn css_classes(selector: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let bytes = selector.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // `.` is one byte, so the text after it starts on a character boundary.
        if bytes[i] == b'.'
            && selector[i + 1..].starts_with(|c: char| c.is_alphabetic() || c == '_')
        {
            let start = i + 1;
            let end = start
                + selector[start..]
                    .find(|c: char| !css_name_char(c))
                    .unwrap_or(selector.len() - start);
            let class = format!(".{}", &selector[start..end]);
            if seen.insert(class.clone()) {
                out.push(class);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// Parse the `key: { a: "b", c: "d" }` maps DESIGN.md frontmatter uses.
fn inline_map(body: &str) -> Vec<(String, String)> {
    let inner = body
        .trim()
        .strip_prefix('{')
        .and_then(|x| x.strip_suffix('}'))
        .unwrap_or(body)
        .trim();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut pieces = Vec::new();
    for c in inner.chars() {
        if let Some(q) = quote {
            current.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                current.push(c);
            }
            '{' => {
                depth += 1;
                current.push(c);
            }
            '}' => {
                depth -= 1;
                current.push(c);
            }
            ',' if depth == 0 => pieces.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        pieces.push(current);
    }
    for piece in pieces {
        if let Some((k, v)) = piece.split_once(':') {
            let k = k.trim().trim_matches(['"', '\'']).to_string();
            let v = v.trim().to_string();
            if !k.is_empty() && !v.is_empty() {
                out.push((k, v));
            }
        }
    }
    out
}

fn parse_frontmatter(lines: &[&str], out: &mut Vec<Part>) {
    // Stack of (indent, key) for block sections. A line ending in `:` with no value opens a block.
    let mut sections: Vec<(usize, String)> = Vec::new();
    for (offset, raw) in lines.iter().enumerate() {
        let line_no = offset + 2;
        let indent = raw.chars().take_while(|c| *c == ' ').count();
        let cleaned = strip_comment(raw);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        while sections.last().is_some_and(|(i, _)| *i >= indent) {
            sections.pop();
        }
        let Some((key_raw, rest_raw)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key_raw.trim().trim_matches(['"', '\'']).to_string();
        let rest = rest_raw.trim();
        if rest.is_empty() {
            if !key.is_empty() {
                sections.push((indent, key));
            }
            continue;
        }
        let path = if sections.is_empty() {
            key.clone()
        } else {
            format!(
                "{}.{}",
                sections
                    .iter()
                    .map(|(_, k)| k.as_str())
                    .collect::<Vec<_>>()
                    .join("."),
                key
            )
        };
        let top = sections.first().map(|(_, k)| k.as_str()).unwrap_or("");
        if rest.starts_with('{') {
            let pairs = inline_map(rest);
            if top == "components" {
                for (k, v) in pairs {
                    push_part(
                        out,
                        line_no,
                        2,
                        "component",
                        format!("{path}.{k}"),
                        unquote(&v),
                        String::new(),
                    );
                }
            } else if !pairs.is_empty() {
                for (k, v) in pairs {
                    push_part(
                        out,
                        line_no,
                        1,
                        "token",
                        format!("{path}.{k}"),
                        unquote(&v),
                        String::new(),
                    );
                }
            } else {
                emit_scalar(out, line_no, top, &path, unquote(rest));
            }
        } else {
            emit_scalar(out, line_no, top, &path, unquote(rest));
        }
    }
}

fn emit_scalar(out: &mut Vec<Part>, line: usize, top: &str, path: &str, value: String) {
    match top {
        "colors" | "rounded" | "spacing" | "typography" => {
            if top == "typography" {
                // `typography.label.size: 12px` style nested scalars are still tokens.
                push_part(
                    out,
                    line,
                    1,
                    "token",
                    path.to_string(),
                    value,
                    String::new(),
                );
            } else {
                push_part(
                    out,
                    line,
                    1,
                    "token",
                    path.to_string(),
                    value,
                    String::new(),
                );
            }
        }
        "components" => push_part(
            out,
            line,
            2,
            "component",
            path.to_string(),
            value,
            String::new(),
        ),
        "" => {
            // top-level scalars (name, description) are metadata, not design parts
        }
        _ => push_part(
            out,
            line,
            3,
            "pattern",
            path.to_string(),
            value,
            String::new(),
        ),
    }
}

fn parse_markdown(rel: &str, text: &str) -> Vec<Part> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut body_start = 0usize;
    if lines.first().is_some_and(|l| l.trim() == "---")
        && let Some(close) = lines.iter().skip(1).position(|l| l.trim() == "---")
    {
        let end = close + 1;
        parse_frontmatter(&lines[1..end], &mut out);
        body_start = end + 1;
    }
    let rule_file = rel.contains("skills/ui-design/");
    let mut heading: Option<(String, usize)> = None;
    let mut paragraph: Vec<String> = Vec::new();
    let flush = |out: &mut Vec<Part>,
                 heading: &mut Option<(String, usize)>,
                 paragraph: &mut Vec<String>| {
        if let Some((name, line)) = heading.take() {
            let kind = if rule_file { "rule" } else { "pattern" };
            let doc: String = paragraph.join(" ");
            push_part(out, line, 3, kind, name, String::new(), doc);
        }
        paragraph.clear();
    };
    for (idx, raw) in lines.iter().enumerate().skip(body_start) {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.starts_with('#') {
            let hashes = trimmed.chars().take_while(|c| *c == '#').count();
            if hashes > 0 && trimmed[hashes..].starts_with(' ') {
                flush(&mut out, &mut heading, &mut paragraph);
                let name = trimmed[hashes..].trim().to_string();
                heading = Some((name, line_no));
                continue;
            }
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            let cells: Vec<&str> = trimmed
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim())
                .collect();
            if let Some(first) = cells.first() {
                let token = first.trim_matches('`').trim();
                if token.starts_with("--") && token.len() > 2 {
                    let value = cells
                        .iter()
                        .skip(1)
                        .map(|c| c.trim_matches('`').trim())
                        .collect::<Vec<_>>()
                        .join(" | ");
                    push_part(
                        &mut out,
                        line_no,
                        1,
                        "token",
                        token.to_string(),
                        value,
                        String::new(),
                    );
                }
            }
            continue;
        }
        if heading.is_some() && !trimmed.is_empty() {
            paragraph.push(trimmed.to_string());
        }
    }
    flush(&mut out, &mut heading, &mut paragraph);
    out
}

fn strip_md_cell(s: &str) -> String {
    s.trim().trim_matches('`').trim().replace("**", "")
}

/// Split `**Name** — rest` (or `**Name**: rest`) into its name and trailing text.
fn split_bold_lead(s: &str) -> Option<(String, String)> {
    let rest = s.strip_prefix("**")?;
    let end = rest.find("**")?;
    let name = rest[..end].trim().to_string();
    if name.is_empty() {
        return None;
    }
    let tail = rest[end + 2..]
        .trim_start()
        .trim_start_matches([':', '—', '–', '-', '|'])
        .trim()
        .to_string();
    Some((name, tail))
}

/// Parse the explicit values, rationale table and external-verification claims from a markdown
/// design file. Deterministic headings/tables/bullets only; no model.
///
/// - `## Values` bullets: `- **Value** — what it means and what it refuses`
/// - `## Decision rationale` table: `| Decision | Category | Why | Verified by |`
/// - `## External verification` bullets: `- **Source** — what was checked against it`
fn parse_rationale(rel: &str, text: &str) -> Vec<Rationale> {
    let leaf = rel.rsplit('/').next().unwrap_or(rel);
    if !leaf.ends_with(".md") {
        return Vec::new();
    }
    let mut out: Vec<Rationale> = Vec::new();
    let mut section: Option<&'static str> = None;
    let mut last_bullet = false;
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if let Some(head) = trimmed.strip_prefix("## ") {
            let h = head.to_ascii_lowercase();
            section = if h.contains("value") {
                Some("value")
            } else if (h.contains("rationale") && !h.contains("categor"))
                || h.contains("decision rationale")
            {
                Some("decision")
            } else if h.contains("external verif") || h.contains("evidence") {
                Some("evidence")
            } else {
                None
            };
            last_bullet = false;
            continue;
        }
        if trimmed.starts_with("### ") {
            continue;
        }
        let Some(kind) = section else { continue };
        let is_bullet = trimmed.starts_with("- ") || trimmed.starts_with("* ");
        let is_table = trimmed.starts_with('|');
        if !trimmed.is_empty() && !is_bullet && !is_table && last_bullet {
            if let Some(last) = out.last_mut() {
                last.why = format!("{} {}", last.why, trimmed).trim().to_string();
                if last.kind == "evidence" {
                    last.verify = last.why.clone();
                }
            }
            continue;
        }
        if trimmed.is_empty() {
            last_bullet = false;
            continue;
        }
        if !is_table {
            last_bullet = is_bullet;
        }
        if kind == "decision" && trimmed.starts_with('|') {
            let cells: Vec<String> = trimmed
                .trim_matches('|')
                .split('|')
                .map(strip_md_cell)
                .collect();
            if cells.len() < 4 {
                continue;
            }
            let first = cells[0].to_ascii_lowercase();
            if first == "decision"
                || cells
                    .iter()
                    .all(|c| c.is_empty() || c.chars().all(|ch| matches!(ch, '-' | ':')))
            {
                continue;
            }
            let name = cells[0].clone();
            if name.is_empty() {
                continue;
            }
            out.push(Rationale {
                line: line_no,
                kind: "decision",
                name,
                category: cells[1].clone(),
                why: cells[2].clone(),
                verify: cells[3].clone(),
            });
            continue;
        }
        let bullet = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "));
        if let Some(item) = bullet {
            let item = item.trim();
            if kind == "decision" {
                // Bullet fallback: **Decision** [category] — why (verified by ...)
                if let Some((name, tail)) = split_bold_lead(item) {
                    let (why, verify) = match tail.rsplit_once(" (verified") {
                        Some((w, v)) => (
                            w.trim().to_string(),
                            v.trim_end_matches(')').trim().to_string(),
                        ),
                        None => (tail, String::new()),
                    };
                    out.push(Rationale {
                        line: line_no,
                        kind: "decision",
                        name,
                        category: String::new(),
                        why,
                        verify,
                    });
                }
            } else if let Some((name, tail)) = split_bold_lead(item) {
                out.push(Rationale {
                    line: line_no,
                    kind,
                    name,
                    category: String::new(),
                    why: tail.clone(),
                    verify: if kind == "evidence" {
                        tail
                    } else {
                        String::new()
                    },
                });
            }
            continue;
        }
        if kind == "decision" && trimmed.starts_with('|') {
            continue;
        }
        if (kind == "value" || kind == "evidence") && trimmed.starts_with('|') {
            let cells: Vec<String> = trimmed
                .trim_matches('|')
                .split('|')
                .map(strip_md_cell)
                .collect();
            if cells.len() >= 2
                && !cells[0].eq_ignore_ascii_case("value")
                && !cells[0].eq_ignore_ascii_case("source")
                && !cells
                    .iter()
                    .all(|c| c.is_empty() || c.chars().all(|ch| matches!(ch, '-' | ':')))
            {
                let rest = cells[1..].join(" — ");
                out.push(Rationale {
                    line: line_no,
                    kind,
                    name: cells[0].clone(),
                    category: String::new(),
                    why: rest.clone(),
                    verify: if kind == "evidence" {
                        rest
                    } else {
                        String::new()
                    },
                });
            }
        }
    }
    out
}

fn parse_design_file(rel: &str, text: &str) -> Vec<Part> {
    let leaf = rel.rsplit('/').next().unwrap_or(rel);
    if leaf.ends_with(".md") {
        parse_markdown(rel, text)
    } else if leaf.ends_with(".css") {
        parse_css(text)
    } else {
        Vec::new()
    }
}

fn insert_part(tx: &Transaction, repo: &str, path: &str, origin: &str, p: &Part) -> Result<()> {
    tx.execute(
        "INSERT INTO design_parts(repo, path, line, level, kind, name, qname, value, sig, doc, chash, shape, origin)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![
            repo,
            path,
            p.line as i64,
            p.level,
            p.kind,
            p.name,
            p.qname,
            p.value,
            p.sig,
            p.doc,
            p.chash,
            p.shape,
            origin
        ],
    )?;
    Ok(())
}

fn is_component_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

/// File extensions code components are derived from (uppercase TS/JS functions and classes).
pub(crate) fn is_component_source(path: &str) -> bool {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    (leaf.ends_with(".tsx")
        || leaf.ends_with(".jsx")
        || leaf.ends_with(".ts")
        || leaf.ends_with(".js"))
        && !leaf.ends_with(".d.ts")
}

fn rebuild_code_components(tx: &Transaction) -> Result<()> {
    tx.execute("DELETE FROM design_parts WHERE origin='code'", [])?;
    let mut st = tx.prepare(
        "SELECT f.repo, f.path, p.kind, p.name, p.qname, p.sig, p.doc, p.start_line, p.chash, p.shash
         FROM parts p JOIN files f ON f.id = p.file_id",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, String>(9)?,
        ))
    })?;
    for row in rows {
        let (repo, path, kind, name, qname, sig, doc, line, chash, shash) = row?;
        let callable = matches!(kind.as_str(), "fn" | "class");
        if !is_component_source(&path) || !callable || !is_component_name(&name) {
            continue;
        }
        let part = Part {
            line: line as usize,
            level: 2,
            kind: "component",
            qname: qname.clone(),
            name,
            value: sig.clone(),
            sig,
            doc,
            chash,
            shape: shash,
        };
        insert_part(tx, &repo, &path, "code", &part)?;
    }
    Ok(())
}

/// Update the design tables for the design files the walker saw. Incremental by file mtime, size and content hash;
/// code components are re-derived from the code parts table when a TS/JS file changed (uppercase TSX/JSX/TS/JS parts).
/// `notes` are `(repo, path, note)` rows about design-looking files the parsers do not read.
/// Token references a design file makes: `var(--name)` in CSS and `{token.name}` in markdown.
fn collect_token_uses(rel: &str, text: &str) -> Vec<(String, i64)> {
    let leaf = rel.rsplit('/').next().unwrap_or(rel);
    let mut counts: HashMap<String, i64> = HashMap::new();
    if leaf.ends_with(".css") {
        let body = without_block_comments(text);
        let mut rest = body.as_str();
        while let Some(pos) = rest.find("var(") {
            let after = &rest[pos + 4..];
            let end = after.find(')').unwrap_or(after.len());
            let inner = after[..end].trim();
            let name = inner.split(',').next().unwrap_or("").trim();
            if name.starts_with("--") && name.len() > 2 && name.chars().all(css_name_char) {
                *counts.entry(name.to_string()).or_default() += 1;
            }
            rest = &after[end.min(after.len())..];
        }
    } else if leaf.ends_with(".md") {
        let mut rest = text;
        while let Some(pos) = rest.find('{') {
            let after = &rest[pos + 1..];
            if let Some(end) = after.find('}') {
                let inner = after[..end].trim();
                if !inner.is_empty()
                    && inner.len() < 80
                    && inner.chars().all(|c| css_name_char(c) || c == '.')
                {
                    *counts.entry(inner.to_string()).or_default() += 1;
                }
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
    }
    counts.into_iter().collect()
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

/// Parse `YYYY-MM-DD[THH:MM:SS[.fff][Z]]` to Unix milliseconds (UTC). The date-only form is midnight UTC.
fn parse_iso_millis(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 10 {
        return None;
    }
    let year = s.get(0..4)?.parse::<i64>().ok()?;
    let month = s.get(5..7)?.parse::<i64>().ok()?;
    let day = s.get(8..10)?.parse::<i64>().ok()?;
    let mut hour = 0i64;
    let mut min = 0i64;
    let mut sec = 0i64;
    let mut milli = 0i64;
    if s.len() >= 19 && matches!(s.as_bytes()[10], b'T' | b' ') {
        hour = s.get(11..13)?.parse().ok()?;
        min = s.get(14..16)?.parse().ok()?;
        sec = s.get(17..19)?.parse().ok()?;
        if let Some(frac) = s.get(19..).and_then(|r| r.strip_prefix('.')) {
            let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                let padded = format!("{:0<3}", &digits[..digits.len().min(3)]);
                milli = padded.parse().ok()?;
            }
        }
    }
    let days = days_from_civil(year, month, day);
    Some(((days * 24 + hour) * 60 + min) * 60_000 + sec * 1000 + milli)
}

fn format_iso_millis(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let secs = rem / 1000;
    let milli = rem % 1000;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{milli:03}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// Every ui-gate state dir that applies to these roots: $UI_GATE_HOME, the workspace's own, ancestors' `.devbox/state/ui-gate`, and `~/.local/state/ui-gate`.
fn ui_gate_dirs(roots: &[(String, PathBuf)]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(h) = std::env::var_os("UI_GATE_HOME") {
        let dir = PathBuf::from(h);
        if dir.is_dir() {
            dirs.push(dir);
        }
    }
    for (_, root) in roots {
        for ancestor in root.ancestors() {
            let cand = ancestor.join(".devbox/state/ui-gate");
            if cand.is_dir() && !dirs.contains(&cand) {
                dirs.push(cand);
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let cand = PathBuf::from(home).join(".local/state/ui-gate");
        if cand.is_dir() && !dirs.contains(&cand) {
            dirs.push(cand);
        }
    }
    dirs
}

fn evidence_repo(roots: &[(String, PathBuf)], named: &str, project: &str, file: &str) -> String {
    let matches_name = |v: &str| {
        roots
            .iter()
            .find(|(name, _)| name == v)
            .map(|(n, _)| n.clone())
    };
    if let Some(repo) = matches_name(named) {
        return repo;
    }
    if let Some(repo) = matches_name(project) {
        return repo;
    }
    if !file.is_empty() {
        let path = Path::new(file);
        if let Some((name, _)) = roots.iter().find(|(_, root)| path.starts_with(root)) {
            return name.clone();
        }
    }
    // A per-root store has an empty repo name: still map a record that names the root directory.
    if let [(name, root)] = roots
        && name.is_empty()
    {
        let leaf = root.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if (!named.is_empty() && named == leaf) || (!project.is_empty() && project == leaf) {
            return String::new();
        }
    }
    if !named.is_empty() {
        named.to_string()
    } else {
        project.to_string()
    }
}

fn desc_str<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

/// Ingest ui-gate records/verdicts/shot paths into design_evidence (read-only on the ui-gate store).
fn ingest_evidence(tx: &Transaction, roots: &[(String, PathBuf)]) -> Result<()> {
    tx.execute("DELETE FROM design_evidence", [])?;
    for dir in ui_gate_dirs(roots) {
        let dir_text = dir.to_string_lossy().to_string();
        if let Ok(text) = std::fs::read_to_string(dir.join("records.jsonl")) {
            for (idx, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(rec) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                let id = desc_str(&rec, "id");
                let file = desc_str(&rec, "file");
                let feature = desc_str(&rec, "feature");
                let named = desc_str(&rec, "repo");
                let project = desc_str(&rec, "project");
                let repo = evidence_repo(roots, named, project, file);
                let at_text = desc_str(&rec, "at");
                let at = parse_iso_millis(at_text).unwrap_or(0);
                let pass = rec
                    .get("pass")
                    .and_then(|v| v.as_bool())
                    .or_else(|| {
                        rec.get("judge")
                            .and_then(|j| j.get("pass"))
                            .and_then(|v| v.as_bool())
                    })
                    .unwrap_or(false);
                let mech = rec
                    .get("mechanical")
                    .and_then(|m| m.get("pass"))
                    .and_then(|v| v.as_bool());
                let judge = rec
                    .get("judge")
                    .and_then(|m| m.get("pass"))
                    .and_then(|v| v.as_bool());
                let key = hash(&format!(
                    "record|{dir_text}|{idx}|{id}|{at_text}|{feature}|{repo}|{file}"
                ));
                tx.execute(
                    "INSERT OR REPLACE INTO design_evidence(key,id,kind,dir,repo,project,feature,pass,at,at_text,file,words,label,app,model,mechanical_pass,judge_pass)
                     VALUES(?1,?2,'record',?3,?4,?5,?6,?7,?8,?9,?10,'','','',?11,?12,?13)",
                    params![
                        key,
                        id,
                        dir_text,
                        repo,
                        project,
                        feature,
                        pass as i64,
                        at,
                        at_text,
                        file,
                        desc_str(&rec, "model"),
                        mech.map(|b| b as i64),
                        judge.map(|b| b as i64),
                    ],
                )?;
            }
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("verdicts.jsonl")) {
            for (idx, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(rec) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                let id = desc_str(&rec, "id");
                let label = desc_str(&rec, "label");
                let project = desc_str(&rec, "project");
                let app = desc_str(&rec, "app");
                let words = desc_str(&rec, "words");
                let file = desc_str(&rec, "source");
                // A verdict's project names the product; its screenshot source can sit in another repo's worktree.
                let repo = evidence_repo(roots, "", project, "");
                let at_text = rec
                    .get("at")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .or_else(|| rec.get("date").and_then(|v| v.as_str()).map(str::to_string))
                    .unwrap_or_default();
                let at = parse_iso_millis(&at_text).unwrap_or(0);
                let pass = rec
                    .get("pass")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(matches!(label, "liked" | "ref"));
                let key = hash(&format!(
                    "verdict|{dir_text}|{idx}|{id}|{at_text}|{label}|{project}|{words}"
                ));
                tx.execute(
                    "INSERT OR REPLACE INTO design_evidence(key,id,kind,dir,repo,project,feature,pass,at,at_text,file,words,label,app,model,mechanical_pass,judge_pass)
                     VALUES(?1,?2,'verdict',?3,?4,?5,'',?6,?7,?8,?9,?10,?11,?12,'',NULL,NULL)",
                    params![
                        key,
                        id,
                        dir_text,
                        repo,
                        project,
                        pass as i64,
                        at,
                        at_text,
                        file,
                        words,
                        label,
                        app,
                    ],
                )?;
            }
        }
    }
    Ok(())
}

/// Recompute design facts: component users from refs, token users from reference counts, ui-gate approvals per repo.
fn compute_facts(tx: &Transaction, roots: &[(String, PathBuf)]) -> Result<()> {
    tx.execute("UPDATE design_parts SET used_by=0, approved_by=0", [])?;
    let ref_counts: Vec<(String, i64)> = {
        let mut st = tx.prepare(
            "SELECT r.name, count(DISTINCT r.part_id) FROM refs r
             JOIN (SELECT DISTINCT name FROM design_parts WHERE origin='code') d ON d.name=r.name
             GROUP BY r.name",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (name, count) in ref_counts {
        tx.execute(
            "UPDATE design_parts SET used_by=?1 WHERE origin='code' AND name=?2",
            params![count, name],
        )?;
    }
    let token_counts: Vec<(String, i64)> = {
        let mut st = tx.prepare("SELECT name, sum(count) FROM design_token_uses GROUP BY name")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (name, count) in token_counts {
        // `+kind` keeps SQLite on the selective name index instead of scanning every token part.
        tx.execute(
            "UPDATE design_parts SET used_by=?1 WHERE +kind='token' AND name=?2",
            params![count, name],
        )?;
    }
    ingest_evidence(tx, roots)?;
    let approvals: Vec<(String, i64)> = {
        let mut st =
            tx.prepare("SELECT repo, count(*) FROM design_evidence WHERE pass=1 GROUP BY repo")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (repo, count) in approvals {
        tx.execute(
            "UPDATE design_parts SET approved_by=?1 WHERE repo=?2",
            params![count, repo],
        )?;
    }
    Ok(())
}

pub fn refresh(
    conn: &mut Connection,
    roots: &[(String, PathBuf)],
    files: &[DesignFile],
    notes: &[(String, String, String)],
    components_changed: bool,
) -> Result<()> {
    type Key = (String, String);
    let known: HashMap<Key, (i64, i64, i64, String)> = {
        // One read by another parser version has a stamp and hash that no file has, so it is read again.
        let mut st = conn.prepare(
            "SELECT f.repo, f.path, f.id, f.mtime, f.size, f.hash, p.version FROM design_files f
             LEFT JOIN parsed_by p ON p.repo=f.repo AND p.path=f.path AND p.design=1 AND p.hash=f.hash",
        )?;
        let rows = st.query_map([], |r| {
            let held = if r.get::<_, Option<i64>>(6)? == Some(PARSER_VERSION) {
                (r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)
            } else {
                (r.get(2)?, -1, -1, String::new())
            };
            Ok(((r.get(0)?, r.get(1)?), held))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut seen: HashSet<Key> = HashSet::new();
    // Parsed parts, token uses and rationale rows; none for a file whose content is what was read before.
    type Read = (Vec<Part>, Vec<(String, i64)>, Vec<Rationale>);
    // (key, file, content hash, kind, what was read)
    type ParsedRow<'a> = (Key, &'a DesignFile, String, &'static str, Option<Read>);
    let mut parsed: Vec<ParsedRow<'_>> = Vec::new();
    for f in files {
        let key = (f.repo.clone(), f.rel.clone());
        seen.insert(key.clone());
        if let Some((_, mtime, size, _)) = known.get(&key)
            && *mtime == f.mtime
            && *size == f.size
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(&f.abs) else {
            continue;
        };
        let h = blake3::hash(&bytes).to_hex()[..32].to_string();
        let leaf = f.rel.rsplit('/').next().unwrap_or(&f.rel);
        let kind = if leaf.ends_with(".css") {
            "css"
        } else {
            "markdown"
        };
        if let Some((_, _, _, old_hash)) = known.get(&key)
            && *old_hash == h
        {
            parsed.push((key, f, h, kind, None));
            continue;
        }
        let text = crate::parse::readable(&bytes);
        let read = (
            parse_design_file(&f.rel, &text),
            collect_token_uses(&f.rel, &text),
            parse_rationale(&f.rel, &text),
        );
        parsed.push((key, f, h, kind, Some(read)));
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for (key, f, h, kind, read) in &parsed {
        let Some((parts, uses, rationale)) = read else {
            // Same content: only metadata moved.
            tx.execute(
                "UPDATE design_files SET mtime=?1, size=?2 WHERE repo=?3 AND path=?4",
                params![f.mtime, f.size, f.repo, f.rel],
            )?;
            continue;
        };
        tx.execute(
            "DELETE FROM design_parts WHERE origin='design' AND repo=?1 AND path=?2",
            params![f.repo, f.rel],
        )?;
        tx.execute(
            "DELETE FROM design_token_uses WHERE repo=?1 AND path=?2",
            params![f.repo, f.rel],
        )?;
        tx.execute(
            "DELETE FROM design_rationale WHERE repo=?1 AND path=?2",
            params![f.repo, f.rel],
        )?;
        tx.execute(
            "INSERT INTO design_files(repo, path, mtime, size, hash, kind) VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(repo, path) DO UPDATE SET mtime=excluded.mtime, size=excluded.size, hash=excluded.hash, kind=excluded.kind",
            params![f.repo, f.rel, f.mtime, f.size, h, kind],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO parsed_by(repo, path, design, hash, version) VALUES(?1,?2,1,?3,?4)",
            params![f.repo, f.rel, h, PARSER_VERSION],
        )?;
        for part in parts {
            insert_part(&tx, &f.repo, &f.rel, "design", part)?;
        }
        for (name, count) in uses {
            tx.execute(
                "INSERT INTO design_token_uses(repo, path, name, count) VALUES(?1,?2,?3,?4)",
                params![f.repo, f.rel, name, count],
            )?;
        }
        for r in rationale {
            tx.execute(
                "INSERT INTO design_rationale(repo, path, line, kind, name, category, why, verify)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    f.repo,
                    f.rel,
                    r.line as i64,
                    r.kind,
                    r.name,
                    r.category,
                    r.why,
                    r.verify
                ],
            )?;
        }
        let _ = key;
    }
    for (key, (id, _, _, _)) in &known {
        if !seen.contains(key) {
            tx.execute(
                "DELETE FROM design_parts WHERE origin='design' AND repo=?1 AND path=?2",
                params![key.0, key.1],
            )?;
            tx.execute(
                "DELETE FROM design_token_uses WHERE repo=?1 AND path=?2",
                params![key.0, key.1],
            )?;
            tx.execute(
                "DELETE FROM design_rationale WHERE repo=?1 AND path=?2",
                params![key.0, key.1],
            )?;
            tx.execute(
                "DELETE FROM parsed_by WHERE repo=?1 AND path=?2 AND design=1",
                params![key.0, key.1],
            )?;
            tx.execute("DELETE FROM design_files WHERE id=?1", [id])?;
        }
    }
    if components_changed {
        rebuild_code_components(&tx)?;
    }
    compute_facts(&tx, roots)?;
    tx.execute("DELETE FROM design_notes", [])?;
    for (repo, path, note) in notes {
        tx.execute(
            "INSERT INTO design_notes(repo, path, note) VALUES(?1,?2,?3)",
            params![repo, path, note],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn place(repo: &str, path: &str) -> String {
    if repo.is_empty() {
        path.to_string()
    } else {
        format!("{repo}:{path}")
    }
}

fn haystack(name: &str, qname: &str, value: &str, sig: &str, doc: &str, path: &str) -> String {
    format!("{name} {qname} {value} {sig} {doc} {path}").to_ascii_lowercase()
}

fn query_words(query: &str) -> Vec<String> {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_lowercase())
        .collect()
}

#[derive(serde::Serialize)]
pub struct PassInfo {
    id: String,
    #[serde(skip)]
    at: i64,
    #[serde(rename = "at")]
    at_text: String,
    kind: String,
}

/// An indexed file that changed after a passing shot.
#[derive(serde::Serialize)]
pub struct Changed {
    path: String,
    at: String,
    hash: String,
}

impl Changed {
    fn stale_text(&self, repo: &str) -> String {
        format!(
            "shot stale since {} ({} changed; hash {})",
            self.at,
            place(repo, &self.path),
            self.hash
        )
    }
}

/// The latest passing ui-gate shot of a repo and whether anything changed after it.
#[derive(serde::Serialize)]
pub struct Shot {
    /// `fresh`, `stale` or `unknown` (no passing shot).
    state: &'static str,
    pass: Option<PassInfo>,
    changed: Option<Changed>,
}

impl Shot {
    /// `changed_since` gives the (path, mtime ms, hash) that outdates a pass at the given time, if any.
    fn new(
        pass: Option<PassInfo>,
        changed_since: impl FnOnce(i64) -> Result<Option<(String, i64, String)>>,
    ) -> Result<Shot> {
        let changed = match &pass {
            Some(p) => changed_since(p.at)?.map(|(path, ms, hash)| Changed {
                path,
                at: format_iso_millis(ms),
                hash,
            }),
            None => None,
        };
        let state = match (&pass, &changed) {
            (None, _) => "unknown",
            (_, Some(_)) => "stale",
            _ => "fresh",
        };
        Ok(Shot {
            state,
            pass,
            changed,
        })
    }

    /// Any indexed design or code file of the repo counts as a change.
    fn of_repo(store: &Store, repo: &str) -> Result<Shot> {
        Shot::new(latest_pass(store, repo)?, |since| {
            repo_changed_since(store, repo, since)
        })
    }
}

fn latest_pass(store: &Store, repo: &str) -> Result<Option<PassInfo>> {
    Ok(store
        .conn
        .query_row(
            "SELECT id, at, at_text, kind FROM design_evidence
             WHERE repo=?1 AND pass=1 ORDER BY at DESC, at_text DESC LIMIT 1",
            params![repo],
            |r| {
                Ok(PassInfo {
                    id: r.get(0)?,
                    at: r.get(1)?,
                    at_text: r.get(2)?,
                    kind: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// Nanosecond mtime and content hash of one indexed file (code or design file).
fn file_mtime_hash(store: &Store, repo: &str, path: &str) -> Result<Option<(i64, String)>> {
    if let Some((mtime, hash)) = store
        .conn
        .query_row(
            "SELECT mtime, hash FROM files WHERE repo=?1 AND path=?2",
            params![repo, path],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        return Ok(Some((mtime / 1_000_000, hash)));
    }
    Ok(store
        .conn
        .query_row(
            "SELECT mtime, hash FROM design_files WHERE repo=?1 AND path=?2",
            params![repo, path],
            |r| Ok((r.get::<_, i64>(0)? / 1_000_000, r.get::<_, String>(1)?)),
        )
        .optional()?)
}

/// Newest indexed file of a repo that changed after `since_ms`, if any.
fn repo_changed_since(
    store: &Store,
    repo: &str,
    since_ms: i64,
) -> Result<Option<(String, i64, String)>> {
    let mut best: Option<(String, i64, String)> = None;
    for sql in [
        "SELECT path, mtime, hash FROM files WHERE repo=?1",
        "SELECT path, mtime, hash FROM design_files WHERE repo=?1",
    ] {
        let mut st = store.conn.prepare(sql)?;
        let rows = st.query_map(params![repo], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? / 1_000_000,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (path, ms, hash) = row?;
            if ms > since_ms && best.as_ref().is_none_or(|(_, b, _)| ms > *b) {
                best = Some((path, ms, hash));
            }
        }
    }
    Ok(best)
}

fn surface_name(store: &Store, repo: &str) -> String {
    if !repo.is_empty() {
        return repo.to_string();
    }
    store
        .root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "(root)".to_string())
}

/// Latest shot per repo with design parts, or per root when there are none.
fn surfaces(store: &Store) -> Result<Vec<(String, Shot)>> {
    let mut repos: Vec<String> = {
        let mut st = store
            .conn
            .prepare("SELECT DISTINCT repo FROM design_parts ORDER BY repo")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    if repos.is_empty() {
        repos = store.roots.iter().map(|r| r.name.clone()).collect();
    }
    repos
        .into_iter()
        .map(|repo| {
            let shot = Shot::of_repo(store, &repo)?;
            Ok((repo, shot))
        })
        .collect()
}

fn surface_lines(store: &Store, out: &mut String) -> Result<()> {
    let all = surfaces(store)?;
    let count = |state: &str| all.iter().filter(|(_, s)| s.state == state).count();
    writeln!(
        out,
        "surfaces: verified={} stale={} unknown={}",
        count("fresh"),
        count("stale"),
        count("unknown")
    )?;
    for (repo, shot) in &all {
        let name = surface_name(store, repo);
        match (&shot.pass, &shot.changed) {
            (Some(_), Some(c)) => {
                writeln!(out, "  surface {name}: stale — {}", c.stale_text(repo))?
            }
            (Some(p), None) => writeln!(
                out,
                "  surface {name}: verified — pass {} at {}",
                p.id, p.at_text
            )?,
            (None, _) => writeln!(out, "  surface {name}: unknown — no passing ui-gate shot")?,
        }
    }
    Ok(())
}

/// Query the explicit values, decision rationale and external verification parsed from DESIGN.md.
pub fn rationale(store: &Store, query: Option<&str>, kind: Option<&str>) -> Result<String> {
    type Row = (String, String, i64, String, String, String, String, String);
    let mut st = store.conn.prepare(
        "SELECT repo, path, line, kind, name, category, why, verify FROM design_rationale
         ORDER BY CASE kind WHEN 'value' THEN 0 WHEN 'decision' THEN 1 ELSE 2 END, repo, path, line",
    )?;
    let rows: Vec<Row> = st
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let needle = query.map(|q| q.to_ascii_lowercase());
    let mut out = String::new();
    let mut shown = 0usize;
    for (repo, path, line, k, name, category, why, verify) in rows {
        if let Some(want) = kind
            && k != want
        {
            continue;
        }
        if let Some(q) = &needle {
            let hay = format!("{name} {category} {why} {verify}").to_ascii_lowercase();
            if !q.split_whitespace().all(|w| hay.contains(w)) {
                continue;
            }
        }
        if shown == 0 {
            writeln!(out, "design rationale:")?;
        }
        shown += 1;
        let at = place(&repo, &path);
        match k.as_str() {
            "decision" => {
                writeln!(
                    out,
                    "  decision {name} [{}] ({at}:{line})",
                    if category.is_empty() {
                        "uncategorised"
                    } else {
                        &category
                    }
                )?;
                if !why.is_empty() {
                    writeln!(out, "    why: {why}")?;
                }
                if !verify.is_empty() {
                    writeln!(out, "    verified by: {verify}")?;
                }
            }
            "evidence" => {
                writeln!(out, "  evidence {name} ({at}:{line})")?;
                if !why.is_empty() {
                    writeln!(out, "    checked: {why}")?;
                }
            }
            _ => {
                writeln!(out, "  value {name} ({at}:{line})")?;
                if !why.is_empty() {
                    writeln!(out, "    means: {why}")?;
                }
            }
        }
    }
    if shown == 0 {
        let q = query.unwrap_or("");
        let k = kind.unwrap_or("rationale");
        writeln!(out, "no {k} matches \"{q}\"")?;
    }
    Ok(out)
}

/// `stats` as data.
pub fn stats_json(store: &Store) -> Result<serde_json::Value> {
    use serde_json::{Value, json};
    // Rows of a query as objects, one key per selected column.
    let rows_in = |conn: &rusqlite::Connection, sql: &str| -> Result<Vec<Value>> {
        let mut st = conn.prepare(sql)?;
        let names: Vec<String> = st.column_names().map(str::to_string).collect();
        let mapped = st.query_map([], |r| {
            let mut o = serde_json::Map::new();
            for (i, name) in names.iter().enumerate() {
                let v = match r.get_ref(i)? {
                    rusqlite::types::ValueRef::Integer(n) => json!(n),
                    rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                    _ => Value::Null,
                };
                o.insert(name.clone(), v);
            }
            Ok(Value::Object(o))
        })?;
        Ok(mapped.collect::<rusqlite::Result<_>>()?)
    };
    let rows = |sql: &str| rows_in(&store.conn, sql);
    let one = |sql: &str| -> Result<Value> { Ok(rows(sql)?.pop().unwrap_or(Value::Null)) };
    let facts = store.facts()?;
    let surfaces: Vec<Value> = surfaces(store)?
        .into_iter()
        .map(|(repo, shot)| json!({"name": surface_name(store, &repo), "repo": repo, "shot": shot}))
        .collect();
    Ok(json!({
        "facts": one("SELECT count(*) AS parts, coalesce(sum(used_by > 0),0) AS used,
                             coalesce(sum(approved_by > 0),0) AS approved FROM design_parts")?,
        "by_kind": rows("SELECT kind, count(*) AS parts FROM design_parts GROUP BY kind ORDER BY kind")?,
        "by_level": rows("SELECT level, count(*) AS parts FROM design_parts GROUP BY level ORDER BY level")?,
        "rationale": one("SELECT coalesce(sum(kind='value'),0) AS \"values\", coalesce(sum(kind='decision'),0) AS decisions,
                                 coalesce(sum(kind='evidence'),0) AS evidence FROM design_rationale")?,
        "evidence": one("SELECT coalesce(sum(kind='record'),0) AS records, coalesce(sum(kind='verdict'),0) AS verdicts,
                                count(DISTINCT CASE WHEN id<>'' THEN id END) AS shots,
                                coalesce(sum(pass=1),0) AS pass, coalesce(sum(pass=0),0) AS fail FROM design_evidence")?,
        "surfaces": surfaces,
        "taken": rows_in(facts, "SELECT repo, path, source_repo, source_path, source_chash AS source_content_hash, part
                       FROM design_taken ORDER BY repo, path")?,
        "miss_receipts": facts.query_row("SELECT count(*) FROM design_misses", [], |r| r.get::<_, i64>(0))?,
        "paths": rows("SELECT repo, path, count(*) AS parts FROM design_parts GROUP BY repo, path ORDER BY repo, path")?,
        "files": rows("SELECT repo, path, kind FROM design_files ORDER BY repo, path")?,
        "notes": rows("SELECT repo, path, note FROM design_notes ORDER BY repo, path, note")?,
    }))
}

pub fn stats(store: &Store) -> Result<String> {
    let total: i64 = store
        .conn
        .query_row("SELECT count(*) FROM design_parts", [], |r| r.get(0))?;
    let mut out = String::new();
    writeln!(out, "design parts: {total}")?;
    let mut kst = store
        .conn
        .prepare("SELECT kind, count(*) FROM design_parts GROUP BY kind ORDER BY kind")?;
    let kinds: Vec<(String, i64)> = kst
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    write!(out, "by kind:")?;
    for (k, n) in &kinds {
        write!(out, " {k}={n}")?;
    }
    writeln!(out)?;
    let mut lst = store
        .conn
        .prepare("SELECT level, count(*) FROM design_parts GROUP BY level ORDER BY level")?;
    let levels: Vec<(i64, i64)> = lst
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    write!(out, "by level:")?;
    for (l, n) in &levels {
        write!(out, " {l}={n}")?;
    }
    writeln!(out)?;
    let (used, approved): (i64, i64) = store.conn.query_row(
        "SELECT sum(CASE WHEN used_by > 0 THEN 1 ELSE 0 END), sum(CASE WHEN approved_by > 0 THEN 1 ELSE 0 END) FROM design_parts",
        [],
        |r| Ok((r.get::<_, Option<i64>>(0)?.unwrap_or(0), r.get::<_, Option<i64>>(1)?.unwrap_or(0))),
    )?;
    writeln!(out, "facts: used={used} approved={approved}")?;
    let (values, decisions, evidence_rows): (i64, i64, i64) = store.conn.query_row(
        "SELECT coalesce(sum(kind='value'),0), coalesce(sum(kind='decision'),0), coalesce(sum(kind='evidence'),0) FROM design_rationale",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    writeln!(
        out,
        "rationale: values={values} decisions={decisions} evidence={evidence_rows}"
    )?;
    let (records, verdicts): (i64, i64) = store.conn.query_row(
        "SELECT coalesce(sum(kind='record'),0), coalesce(sum(kind='verdict'),0) FROM design_evidence",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (passed, failed, shots): (i64, i64, i64) = store.conn.query_row(
        "SELECT coalesce(sum(pass=1),0), coalesce(sum(pass=0),0), count(DISTINCT CASE WHEN id<>'' THEN id END) FROM design_evidence",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    writeln!(
        out,
        "evidence: records={records} verdicts={verdicts} shots={shots} pass={passed} fail={failed}"
    )?;
    surface_lines(store, &mut out)?;
    let taken: i64 = store
        .facts()?
        .query_row("SELECT count(*) FROM design_taken", [], |r| r.get(0))?;
    let misses: i64 = store
        .facts()?
        .query_row("SELECT count(*) FROM design_misses", [], |r| r.get(0))?;
    writeln!(out, "taken: {taken} (miss receipts: {misses})")?;
    if taken > 0 {
        let mut tst = store.facts()?.prepare(
            "SELECT repo, path, source_repo, source_path, source_chash, part FROM design_taken ORDER BY repo, path",
        )?;
        let rows = tst.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (repo, path, srepo, spath, chash, part) = row?;
            writeln!(
                out,
                "  taken {} {} from {} @ {chash}",
                part,
                place(&repo, &path),
                place(&srepo, &spath)
            )?;
        }
    }
    let mut pst = store.conn.prepare(
        "SELECT repo, path, count(*) FROM design_parts GROUP BY repo, path ORDER BY repo, path",
    )?;
    let paths: Vec<(String, String, i64)> = pst
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if paths.is_empty() {
        writeln!(out, "paths: none")?;
    } else {
        writeln!(out, "paths:")?;
        for (repo, path, n) in paths {
            writeln!(out, "  {} {}", place(&repo, &path), n)?;
        }
    }
    let mut fst = store
        .conn
        .prepare("SELECT repo, path, kind FROM design_files ORDER BY repo, path")?;
    let files: Vec<(String, String, String)> = fst
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if files.is_empty() {
        writeln!(out, "files: none")?;
    } else {
        writeln!(out, "files: {}", files.len())?;
        for (repo, path, kind) in files {
            writeln!(out, "  {} [{kind}]", place(&repo, &path))?;
        }
    }
    let mut nst = store
        .conn
        .prepare("SELECT repo, path, note FROM design_notes ORDER BY repo, path, note")?;
    let notes: Vec<(String, String, String)> = nst
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if notes.is_empty() {
        writeln!(out, "notes: none")?;
    } else {
        writeln!(out, "notes:")?;
        for (repo, path, note) in notes {
            let where_ = if path.is_empty() {
                repo.clone()
            } else {
                place(&repo, &path)
            };
            writeln!(out, "  {where_}: {note}")?;
        }
    }
    Ok(out)
}

pub fn find(
    store: &Store,
    query: &str,
    kind: Option<&str>,
    repo: Option<&str>,
    limit: Option<usize>,
) -> Result<(Vec<Hit>, String)> {
    let words = query_words(query);
    if words.is_empty() {
        return Ok((Vec::new(), "no match\n".into()));
    }
    let mut st = store.conn.prepare(&format!(
        "SELECT {HIT_COLS}
         FROM design_parts ORDER BY level, repo, path, line",
    ))?;
    let mapped = st.query_map([], hit_row)?;
    let mut rows: Vec<Hit> = Vec::new();
    for hit in mapped {
        let hit = hit?;
        if let Some(k) = kind
            && hit.kind != k
        {
            continue;
        }
        if let Some(r) = repo
            && hit.repo != r
        {
            continue;
        }
        let hay = haystack(
            &hit.name, &hit.qname, &hit.value, &hit.sig, &hit.doc, &hit.path,
        );
        if words.iter().all(|w| hay.contains(w)) {
            rows.push(hit);
        }
    }
    rows.sort_by(|a, b| {
        text_score(b, &words)
            .cmp(&text_score(a, &words))
            .then_with(|| {
                (b.approved_by * 4 + b.used_by * 2).cmp(&(a.approved_by * 4 + a.used_by * 2))
            })
            .then_with(|| a.repo.cmp(&b.repo))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
    });
    rows.truncate(limit.unwrap_or(20));
    let mut out = String::new();
    if rows.is_empty() {
        out.push_str("no match\n");
    }
    for h in &rows {
        let text = if !h.sig.is_empty() {
            &h.sig
        } else if !h.value.is_empty() {
            &h.value
        } else {
            &h.doc
        };
        let text = collapse(text);
        let text = if text.chars().count() > 100 {
            format!("{}…", text.chars().take(99).collect::<String>())
        } else {
            text
        };
        writeln!(
            out,
            "{}:{} {} {}  {}{}",
            place(&h.repo, &h.path),
            h.line,
            h.kind,
            h.name,
            text,
            facts_suffix(h)
        )?;
    }
    Ok((rows, out))
}

/// `find` as data, with the text score the order starts from.
pub fn find_json(
    store: &Store,
    query: &str,
    kind: Option<&str>,
    repo: Option<&str>,
    limit: Option<usize>,
) -> Result<serde_json::Value> {
    let (hits, _) = find(store, query, kind, repo, limit)?;
    let words = query_words(query);
    let ranked: Vec<_> = hits
        .iter()
        .enumerate()
        .map(|(i, part)| crate::query::Ranked {
            rank: i + 1,
            score: text_score(part, &words) as f64,
            part,
        })
        .collect();
    Ok(serde_json::to_value(ranked)?)
}

fn text_score(h: &Hit, words: &[String]) -> i64 {
    let name = h.name.to_ascii_lowercase();
    let qname = h.qname.to_ascii_lowercase();
    let path = h.path.to_ascii_lowercase();
    let value = h.value.to_ascii_lowercase();
    let sig = h.sig.to_ascii_lowercase();
    let doc = h.doc.to_ascii_lowercase();
    let mut score = 0;
    for w in words {
        if name == *w {
            score += 12;
        } else if name.contains(w) {
            score += 8;
        }
        if qname.contains(w) {
            score += 4;
        }
        if path.contains(w) {
            score += 2;
        }
        if value.contains(w) {
            score += 3;
        }
        if sig.contains(w) {
            score += 2;
        }
        if doc.contains(w) {
            score += 1;
        }
    }
    score
}

fn facts_suffix(h: &Hit) -> String {
    if h.used_by == 0 && h.approved_by == 0 {
        return String::new();
    }
    let mut parts = Vec::new();
    if h.used_by > 0 {
        parts.push(format!("used_by={}", h.used_by));
    }
    if h.approved_by > 0 {
        parts.push(format!("approved_by={}", h.approved_by));
    }
    format!("  [{}]", parts.join(" "))
}

fn named(store: &Store, needle: &str) -> Result<Vec<Hit>> {
    let mut st = store.conn.prepare(&format!(
        "SELECT {HIT_COLS}
         FROM design_parts
         WHERE lower(name)=lower(?1) OR lower(qname)=lower(?1)
         ORDER BY level, repo, path, line LIMIT 20",
    ))?;
    let rows = st.query_map([needle], hit_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A design part with the facts `show` adds to it.
#[derive(serde::Serialize)]
pub struct Shown {
    #[serde(flatten)]
    pub part: Hit,
    /// Parts of this kind with this shape, itself included.
    pub copies: i64,
    pub shot: Shot,
    pub taken_from: Option<Taken>,
}

#[derive(serde::Serialize)]
pub struct Taken {
    pub repo: String,
    pub path: String,
    pub content_hash: String,
    pub part: String,
    pub rules: String,
    pub evidence: String,
    pub at: String,
}

pub fn show_parts(store: &Store, at: &str) -> Result<Vec<Shown>> {
    let mut out = Vec::new();
    for part in named(store, at.trim())? {
        let copies = store.conn.query_row(
            "SELECT count(*) FROM design_parts WHERE kind=?1 AND shape=?2",
            params![part.kind, part.shape],
            |r| r.get(0),
        )?;
        let changed = file_mtime_hash(store, &part.repo, &part.path)?
            .map(|(ms, hash)| (part.path.clone(), ms, hash));
        let shot = Shot::new(latest_pass(store, &part.repo)?, |since| {
            Ok(changed.filter(|(_, ms, _)| *ms > since))
        })?;
        let taken_from = store
            .facts()?
            .query_row(
                "SELECT source_repo, source_path, source_chash, part, rules, evidence, at
                 FROM design_taken WHERE repo=?1 AND path=?2",
                params![part.repo, part.path],
                |r| {
                    Ok(Taken {
                        repo: r.get(0)?,
                        path: r.get(1)?,
                        content_hash: r.get(2)?,
                        part: r.get(3)?,
                        rules: r.get(4)?,
                        evidence: r.get(5)?,
                        at: format_iso_millis(r.get(6)?),
                    })
                },
            )
            .optional()?;
        out.push(Shown {
            part,
            copies,
            shot,
            taken_from,
        });
    }
    Ok(out)
}

pub fn show(store: &Store, at: &str) -> Result<String> {
    let rows = show_parts(store, at)?;
    if rows.is_empty() {
        return Ok(format!("no design part matches {}\n", at.trim()));
    }
    let mut out = String::new();
    for s in &rows {
        let h = &s.part;
        writeln!(
            out,
            "{} {}  {}:{}",
            h.kind,
            h.name,
            place(&h.repo, &h.path),
            h.line
        )?;
        if !h.value.is_empty() {
            writeln!(out, "  value: {}", h.value)?;
        }
        if !h.sig.is_empty() {
            writeln!(out, "  sig: {}", h.sig)?;
        }
        if !h.doc.is_empty() {
            let doc = collapse(&h.doc);
            let doc = if doc.chars().count() > 300 {
                format!("{}…", doc.chars().take(299).collect::<String>())
            } else {
                doc
            };
            writeln!(out, "  doc: {doc}")?;
        }
        writeln!(
            out,
            "  facts: used_by={} approved_by={}",
            h.used_by, h.approved_by
        )?;
        writeln!(out, "  shape: {} ({} copies)", h.shape, s.copies)?;
        match (&s.shot.pass, &s.shot.changed) {
            (Some(_), Some(c)) => writeln!(out, "  {}", c.stale_text(&h.repo))?,
            (Some(pass), None) => {
                writeln!(out, "  shot: pass {} at {} (fresh)", pass.id, pass.at_text)?
            }
            (None, _) => writeln!(out, "  shot: none (unknown)")?,
        }
        if let Some(t) = &s.taken_from {
            writeln!(
                out,
                "  taken_from: {} @ {} (part {}, {})",
                place(&t.repo, &t.path),
                t.content_hash,
                t.part,
                t.at
            )?;
            if !t.rules.is_empty() {
                writeln!(out, "  taken_rules: {}", t.rules)?;
            }
            if !t.evidence.is_empty() {
                writeln!(out, "  taken_evidence: {}", t.evidence)?;
            }
        }
    }
    Ok(out)
}

/// Design parts under a repo or path prefix, by level.
pub fn map_parts(store: &Store, target: Option<&str>) -> Result<Vec<Hit>> {
    let mut st = store.conn.prepare(&format!(
        "SELECT {HIT_COLS} FROM design_parts ORDER BY level, repo, path, line"
    ))?;
    let mut rows: Vec<Hit> = st
        .query_map([], hit_row)?
        .collect::<rusqlite::Result<_>>()?;
    if let Some(t) = target {
        rows.retain(|h| {
            h.repo == t || h.path.starts_with(t) || place(&h.repo, &h.path).starts_with(t)
        });
    }
    Ok(rows)
}

pub fn map(store: &Store, target: Option<&str>) -> Result<String> {
    let rows = map_parts(store, target)?;
    if rows.is_empty() {
        return Ok(match target {
            Some(t) => format!("no design parts for {t}\n"),
            None => "no design parts\n".into(),
        });
    }
    let mut out = String::new();
    let mut repos: BTreeMap<String, usize> = BTreeMap::new();
    for h in &rows {
        *repos.entry(h.repo.clone()).or_default() += 1;
    }
    if let Some(t) = target {
        writeln!(out, "design map {t}: {} parts", rows.len())?;
    } else {
        write!(out, "design map: {} parts", rows.len())?;
        for (repo, n) in &repos {
            if !repo.is_empty() {
                write!(out, " {repo}={n}")?;
            }
        }
        writeln!(out)?;
    }
    for (level, label) in [
        (1i64, "tokens"),
        (2, "components"),
        (3, "patterns and rules"),
    ] {
        let group: Vec<_> = rows.iter().filter(|h| h.level == level).collect();
        if group.is_empty() {
            continue;
        }
        writeln!(out, "{label} ({}):", group.len())?;
        for h in group {
            let text = collapse(if !h.sig.is_empty() { &h.sig } else { &h.value });
            let text = if text.chars().count() > 80 {
                format!("{}…", text.chars().take(79).collect::<String>())
            } else {
                text
            };
            writeln!(
                out,
                "  {} {}  {}:{}  {}",
                h.kind,
                h.name,
                place(&h.repo, &h.path),
                h.line,
                text
            )?;
        }
    }
    Ok(out)
}

fn group_key(kind: &str, name: &str, shape: &str) -> String {
    if kind == "token" {
        format!("token:{}", name.to_ascii_lowercase())
    } else if shape.is_empty() {
        format!("{kind}:name:{}", name.to_ascii_lowercase())
    } else {
        format!("{kind}:shape:{shape}")
    }
}

fn duplicate_groups(
    store: &Store,
    filter: Option<&str>,
    kind: Option<&str>,
) -> Result<Vec<(String, Vec<Hit>)>> {
    let mut st = store.conn.prepare(&format!(
        "SELECT {HIT_COLS}
         FROM design_parts ORDER BY repo, path, line",
    ))?;
    let rows: Vec<Hit> = st
        .query_map([], hit_row)?
        .collect::<rusqlite::Result<_>>()?;
    let words = filter.map(query_words).unwrap_or_default();
    let matches = |h: &Hit| -> bool {
        if words.is_empty() {
            return true;
        }
        let hay = haystack(&h.name, &h.qname, &h.value, &h.sig, &h.doc, &h.path);
        words.iter().all(|w| hay.contains(w))
    };
    let mut seen: HashSet<(String, String, String, String, i64)> = HashSet::new();
    let mut groups: BTreeMap<String, Vec<Hit>> = BTreeMap::new();
    for h in rows {
        // Shared class names (active/on/field) are CSS state noise unless explicitly asked for.
        match kind {
            Some(k) if h.kind != k => continue,
            None if h.kind == "class" => continue,
            _ => {}
        }
        // A token or class repeated in one file is one definition, not several copies.
        let dedupe_key = if matches!(h.kind.as_str(), "class" | "token") {
            (
                h.kind.clone(),
                h.repo.clone(),
                h.path.clone(),
                h.name.clone(),
                0,
            )
        } else {
            (
                h.kind.clone(),
                h.repo.clone(),
                h.path.clone(),
                h.name.clone(),
                h.line,
            )
        };
        if !seen.insert(dedupe_key) {
            continue;
        }
        groups
            .entry(group_key(&h.kind, &h.name, &h.shape))
            .or_default()
            .push(h);
    }
    let mut out: Vec<(String, Vec<Hit>)> = groups
        .into_iter()
        .filter(|(_, members)| {
            members.len() > 1 && (words.is_empty() || members.iter().any(matches))
        })
        .collect();
    out.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    Ok(out)
}

/// `dups` as data.
pub fn dups_json(store: &Store, kind: Option<&str>) -> Result<serde_json::Value> {
    Ok(duplicate_groups(store, None, kind)?
        .into_iter()
        .map(|(key, parts)| serde_json::json!({"key": key, "parts": parts}))
        .collect())
}

pub fn dups(store: &Store, kind: Option<&str>) -> Result<String> {
    render_groups(duplicate_groups(store, None, kind)?)
}

pub fn same(store: &Store, query: &str, kind: Option<&str>) -> Result<String> {
    let groups = duplicate_groups(store, Some(query), kind)?;
    if groups.is_empty() {
        return Ok(format!("no duplicates match {query}\n"));
    }
    render_groups(groups)
}

fn render_groups(groups: Vec<(String, Vec<Hit>)>) -> Result<String> {
    let mut out = String::new();
    if groups.is_empty() {
        out.push_str("no duplicates\n");
        return Ok(out);
    }
    for (key, members) in groups {
        writeln!(out, "{} ({}):", key, members.len())?;
        for h in &members {
            let text = collapse(if !h.value.is_empty() {
                &h.value
            } else {
                &h.sig
            });
            writeln!(
                out,
                "  {} {}  {}:{}  {}{}",
                h.kind,
                h.name,
                place(&h.repo, &h.path),
                h.line,
                text,
                facts_suffix(h)
            )?;
        }
    }
    Ok(out)
}

// ---------- D4: guard with miss receipts ----------

fn resolve_candidate_file(store: &Store, raw: &Path) -> Result<Option<(String, String, PathBuf)>> {
    let abs = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir()?.join(raw)
    };
    let Ok(abs) = abs.canonicalize() else {
        return Ok(None);
    };
    for root in &store.roots {
        let rp = root
            .path
            .canonicalize()
            .unwrap_or_else(|_| root.path.clone());
        if let Ok(rel) = abs.strip_prefix(&rp) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if crate::design::is_design_file(&rel)
                || crate::design::is_unsupported_design_file(&rel)
                || is_code_file(&rel)
            {
                return Ok(Some((root.name.clone(), rel, abs)));
            }
        }
    }
    Ok(None)
}

fn is_code_file(rel: &str) -> bool {
    let leaf = rel.rsplit('/').next().unwrap_or(rel);
    leaf.ends_with(".tsx")
        || leaf.ends_with(".jsx")
        || leaf.ends_with(".ts")
        || leaf.ends_with(".js")
}

fn staged_design_files() -> Result<Vec<PathBuf>> {
    let out = std::process::Command::new("git")
        .args(["diff", "--cached", "--name-only", "--diff-filter=ACMR"])
        .output()
        .map_err(|e| anyhow::anyhow!("guard: no --file given and git could not run: {e}"))?;
    if !out.status.success() {
        bail!(
            "guard: git diff --cached failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect())
}

/// Check changed/staged files for new design parts that copy an existing token, component or pattern.
/// A recorded miss receipt (`--receipt "why this is different"`) lets the same candidate pass later.
pub fn guard(
    store: &Store,
    files: &[PathBuf],
    staged: bool,
    receipt: Option<&str>,
) -> Result<(String, bool)> {
    let _ = staged;
    let raw_paths: Vec<PathBuf> = if !files.is_empty() {
        files.to_vec()
    } else {
        let git_paths = staged_design_files()?;
        if git_paths.is_empty() {
            return Ok(("guard: ok (no staged design files)\n".into(), true));
        }
        git_paths
    };
    let mut locations: Vec<(String, String, PathBuf)> = Vec::new();
    for raw in &raw_paths {
        if let Some(loc) = resolve_candidate_file(store, raw)?
            && !locations.iter().any(|(r, p, _)| r == &loc.0 && p == &loc.1)
        {
            locations.push(loc);
        }
    }
    if locations.is_empty() {
        return Ok((
            "guard: ok (no indexed design files to check)\n".into(),
            true,
        ));
    }
    let all: Vec<Hit> = {
        let mut st = store.conn.prepare(&format!(
            "SELECT {HIT_COLS}
             FROM design_parts WHERE kind IN ('token','component','pattern')
             ORDER BY level, repo, path, line",
        ))?;
        let rows = st.query_map([], hit_row)?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut ok = String::new();
    let mut refused_out = String::new();
    let mut refused = false;
    for (repo, path, _abs) in &locations {
        let cands: Vec<&Hit> = all
            .iter()
            .filter(|h| &h.repo == repo && &h.path == path)
            .collect();
        for c in cands {
            let key = group_key(&c.kind, &c.name, &c.shape);
            let mut others: Vec<&Hit> = all
                .iter()
                .filter(|h| {
                    !(h.repo == c.repo && h.path == c.path)
                        && group_key(&h.kind, &h.name, &h.shape) == key
                        && !(c.kind == "token"
                            && h.repo == c.repo
                            && ((c.path.ends_with("DESIGN.md") && h.path.ends_with(".css"))
                                || (c.path.ends_with(".css") && h.path.ends_with("DESIGN.md"))))
                })
                .collect();
            if others.is_empty() {
                continue;
            }
            others.sort_by(|a, b| {
                (b.approved_by * 4 + b.used_by * 2)
                    .cmp(&(a.approved_by * 4 + a.used_by * 2))
                    .then_with(|| a.repo.cmp(&b.repo))
                    .then_with(|| a.path.cmp(&b.path))
                    .then_with(|| a.line.cmp(&b.line))
            });
            let chash: String = store.conn.query_row(
                "SELECT chash FROM design_parts WHERE repo=?1 AND path=?2 AND kind=?3 AND name=?4 AND line=?5 LIMIT 1",
                params![c.repo, c.path, c.kind, c.name, c.line],
                |r| r.get(0),
            )?;
            if let Some(reason) = receipt {
                store.facts()?.execute(
                    "INSERT INTO design_misses(candidate_chash, shape, reason, path, at)
                     VALUES(?1,?2,?3,?4,?5)
                     ON CONFLICT(candidate_chash, shape) DO UPDATE SET reason=excluded.reason, path=excluded.path, at=excluded.at",
                    params![chash, c.shape, reason, place(&c.repo, &c.path), now_millis()],
                )?;
                writeln!(
                    ok,
                    "guard: miss receipt recorded for {} {} ({}) — {}",
                    c.kind,
                    c.name,
                    place(&c.repo, &c.path),
                    reason
                )?;
                continue;
            }
            let existing: Option<String> = store
                .facts()?
                .query_row(
                    "SELECT reason FROM design_misses WHERE candidate_chash=?1 AND shape=?2",
                    params![chash, c.shape],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(reason) = existing {
                writeln!(
                    ok,
                    "guard: passes with miss receipt — {} {} ({}): {}",
                    c.kind,
                    c.name,
                    place(&c.repo, &c.path),
                    reason
                )?;
                continue;
            }
            refused = true;
            let orig = others[0];
            let into = if c.repo.is_empty() { "." } else { &c.repo };
            writeln!(
                refused_out,
                "guard: refused — {} {} at {}:{} copies {}:{} ({} copies, used_by={} approved_by={})",
                c.kind,
                c.name,
                place(&c.repo, &c.path),
                c.line,
                place(&orig.repo, &orig.path),
                orig.line,
                others.len() + 1,
                orig.used_by,
                orig.approved_by
            )?;
            writeln!(
                refused_out,
                "  take: brickyard design take {} --into {into}",
                c.name
            )?;
            writeln!(
                refused_out,
                "  or record a miss: brickyard design guard --file {} --receipt \"why this is different\"",
                place(&c.repo, &c.path)
            )?;
        }
    }
    if refused {
        let mut out = String::new();
        out.push_str(&ok);
        out.push_str(&refused_out);
        return Ok((out, false));
    }
    if ok.is_empty() {
        ok.push_str("guard: ok (no design copies)\n");
    }
    Ok((ok, true))
}

// ---------- D4: take with closure, rules, verdicts and provenance ----------

struct TakePart {
    repo: String,
    path: String,
    line: i64,
    kind: String,
    name: String,
    value: String,
    sig: String,
    doc: String,
    chash: String,
}

struct TokenDef {
    name: String,
    value: String,
    repo: String,
    path: String,
    line: i64,
}

struct RuleRow {
    name: String,
    repo: String,
    path: String,
    line: i64,
    doc: String,
}

struct Target {
    repo: String,
    path: PathBuf,
}

fn lookup_part(store: &Store, at: &str) -> Result<Option<TakePart>> {
    let needle = at.trim();
    Ok(store
        .conn
        .query_row(
            "SELECT repo, path, line, kind, name, value, sig, doc, chash
             FROM design_parts
             WHERE lower(name)=lower(?1) OR lower(qname)=lower(?1) OR lower(qname) LIKE '%.' || lower(?1)
             ORDER BY CASE kind WHEN 'component' THEN 0 WHEN 'token' THEN 1 WHEN 'pattern' THEN 2 ELSE 3 END,
               (approved_by*4 + used_by*2) DESC, repo, path, line LIMIT 1",
            params![needle],
            |r| {
                Ok(TakePart {
                    repo: r.get(0)?,
                    path: r.get(1)?,
                    line: r.get(2)?,
                    kind: r.get(3)?,
                    name: r.get(4)?,
                    value: r.get(5)?,
                    sig: r.get(6)?,
                    doc: r.get(7)?,
                    chash: r.get(8)?,
                })
            },
        )
        .optional()?)
}

fn resolve_target(store: &Store, into: &str) -> Result<Target> {
    if let Some(root) = store
        .roots
        .iter()
        .find(|r| !r.name.is_empty() && r.name == into)
    {
        return Ok(Target {
            repo: root.name.clone(),
            path: root.path.clone(),
        });
    }
    let p = PathBuf::from(into);
    let p = if p.is_absolute() {
        p
    } else {
        std::env::current_dir()?.join(p)
    };
    let canon = p.canonicalize().map_err(|_| {
        anyhow::anyhow!("unknown product `{into}` (no indexed root or directory by that name)")
    })?;
    if !canon.is_dir() {
        bail!("take --into needs a directory: {}", canon.display());
    }
    for root in &store.roots {
        let Ok(rcanon) = root.path.canonicalize() else {
            continue;
        };
        if !canon.starts_with(&rcanon) {
            continue;
        }
        if canon != rcanon {
            let rel = canon
                .strip_prefix(&rcanon)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            crate::change::check_root(root, &rel)?;
            crate::change::ensure_inside(&rcanon, &canon)?;
        }
        return Ok(Target {
            repo: root.name.clone(),
            path: canon,
        });
    }
    bail!(
        "take --into needs a directory inside an indexed product root: {}",
        canon.display()
    )
}

fn target_lang(store: &Store, target: &Target) -> Result<String> {
    if let Some(kind) = store
        .conn
        .query_row(
            "SELECT kind FROM modules WHERE repo=?1 ORDER BY kind LIMIT 1",
            params![target.repo],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(match kind.as_str() {
            "npm" => "js".into(),
            "cargo" => "rust".into(),
            "python" => "python".into(),
            "dotnet" => "dotnet".into(),
            other => other.into(),
        });
    }
    for (name, lang) in [
        ("Cargo.toml", "rust"),
        ("pyproject.toml", "python"),
        ("package.json", "js"),
        ("tsconfig.json", "js"),
    ] {
        if target.path.join(name).is_file() {
            return Ok(lang.to_string());
        }
    }
    let js_code: Option<i64> = store
        .conn
        .query_row(
            "SELECT count(*) FROM files WHERE repo=?1 AND (path LIKE '%.tsx' OR path LIKE '%.jsx' OR path LIKE '%.ts' OR path LIKE '%.js')",
            params![target.repo],
            |r| r.get(0),
        )
        .optional()?;
    if js_code.unwrap_or(0) > 0 {
        return Ok("js".into());
    }
    if let Ok(entries) = std::fs::read_dir(&target.path) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".csproj") {
                return Ok("dotnet".into());
            }
        }
    }
    Ok("unknown".into())
}

fn source_lang(part: &TakePart) -> &'static str {
    let leaf = part.path.rsplit('/').next().unwrap_or(&part.path);
    if leaf.ends_with(".tsx")
        || leaf.ends_with(".jsx")
        || leaf.ends_with(".ts")
        || leaf.ends_with(".js")
    {
        "js"
    } else {
        "unknown"
    }
}

fn root_for<'a>(store: &'a Store, repo: &str) -> &'a Path {
    store
        .roots
        .iter()
        .find(|r| r.name == repo)
        .map_or(store.root.as_path(), |r| r.path.as_path())
}

fn component_snippet(store: &Store, part: &TakePart) -> Result<String> {
    let root = root_for(store, &part.repo);
    let abs = root.join(&part.path);
    crate::change::ensure_inside(root, &abs)?;
    let text = std::fs::read_to_string(&abs)?;
    let lines: Vec<&str> = text.lines().collect();
    let bounds: Option<(i64, i64)> = store
        .conn
        .query_row(
            "SELECT p.start_line, p.end_line FROM parts p JOIN files f ON f.id=p.file_id
             WHERE f.repo=?1 AND f.path=?2 AND p.name=?3
             ORDER BY abs(p.start_line-?4) LIMIT 1",
            params![part.repo, part.path, part.name, part.line],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (start, end) = bounds.unwrap_or((part.line, part.line));
    let start = (start.max(1) as usize).min(lines.len().max(1));
    let end = (end.max(start as i64) as usize).min(lines.len());
    if lines.is_empty() {
        return Ok(if part.sig.is_empty() {
            part.value.clone()
        } else {
            part.sig.clone()
        });
    }
    Ok(lines[start - 1..end].join("\n"))
}

fn token_defs(store: &Store, part: &TakePart, snippet: &str) -> Result<Vec<TokenDef>> {
    let mut names: Vec<String> = {
        let mut st = store.conn.prepare(
            "SELECT DISTINCT name FROM design_token_uses WHERE repo=?1 AND path=?2 ORDER BY name",
        )?;
        let rows = st.query_map(params![part.repo, part.path], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut rest = snippet;
    while let Some(pos) = rest.find("var(--") {
        let after = &rest[pos + 4..];
        let len = after
            .chars()
            .take_while(|c| css_name_char(*c))
            .map(char::len_utf8)
            .sum::<usize>();
        if len > 2 {
            let name = after[..len].to_string();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        rest = &after[len.max(1)..];
    }
    let mut out = Vec::new();
    for name in names {
        let found: Option<(String, String, i64, String)> = store
            .conn
            .query_row(
                "SELECT repo, path, line, value FROM design_parts WHERE kind='token' AND name=?1
                 ORDER BY CASE WHEN repo=?2 THEN 0 ELSE 1 END, CASE WHEN path=?3 THEN 0 ELSE 1 END,
                   approved_by DESC, used_by DESC, repo, path, line LIMIT 1",
                params![name, part.repo, part.path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((repo, path, line, value)) = found {
            out.push(TokenDef {
                name,
                value,
                repo,
                path,
                line,
            });
        }
    }
    Ok(out)
}

fn rules_for(store: &Store, part: &TakePart, limit: usize) -> Result<Vec<RuleRow>> {
    let mut words: Vec<String> = query_words(&part.name);
    words.extend(query_words(&part.kind));
    let mut st = store.conn.prepare(
        "SELECT name, repo, path, line, doc FROM design_parts WHERE kind='rule' ORDER BY repo, path, line",
    )?;
    let rows = st.query_map([], |r| {
        Ok(RuleRow {
            name: r.get(0)?,
            repo: r.get(1)?,
            path: r.get(2)?,
            line: r.get(3)?,
            doc: r.get(4)?,
        })
    })?;
    let mut scored: Vec<(usize, RuleRow)> = Vec::new();
    for row in rows {
        let rule = row?;
        let hay = format!("{} {}", rule.name, rule.doc).to_ascii_lowercase();
        let score = words
            .iter()
            .filter(|w| w.len() >= 3 && hay.contains(w.as_str()))
            .count();
        scored.push((score, rule));
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.repo.cmp(&b.1.repo))
            .then_with(|| a.1.path.cmp(&b.1.path))
            .then_with(|| a.1.line.cmp(&b.1.line))
    });
    Ok(scored.into_iter().take(limit).map(|(_, r)| r).collect())
}

type EvidenceRow = (String, String, String);
type TestMatch = (String, String, String, i64);

fn evidence_for(store: &Store, repo: &str) -> Result<(i64, Vec<EvidenceRow>)> {
    let count: i64 = store.conn.query_row(
        "SELECT count(*) FROM design_evidence WHERE repo=?1 AND pass=1",
        params![repo],
        |r| r.get(0),
    )?;
    let mut st = store.conn.prepare(
        "SELECT id, at_text, file FROM design_evidence WHERE repo=?1 AND pass=1
         ORDER BY at DESC, at_text DESC LIMIT 3",
    )?;
    let rows = st.query_map(params![repo], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let list = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((count, list))
}

fn tests_for(store: &Store, part: &TakePart) -> Result<Vec<TestMatch>> {
    let mut st = store.conn.prepare(
        "SELECT DISTINCT f.repo, f.path, p.name, p.start_line
         FROM refs r JOIN parts p ON p.id=r.part_id JOIN files f ON f.id=p.file_id
         WHERE r.name=?1 AND (lower(f.path) LIKE '%test%' OR lower(p.name) LIKE '%test%')
         ORDER BY f.repo, f.path LIMIT 5",
    )?;
    let rows = st.query_map(params![part.name], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn ensure_design_token(
    root: &Path,
    target_root: &Path,
    name: &str,
    value: &str,
) -> Result<Option<String>> {
    let path = target_root.join("DESIGN.md");
    crate::change::ensure_inside(root, &path)?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    if text.contains(name) {
        return Ok(None);
    }
    let row = format!("| `{name}` | `{value}` |");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if lines.is_empty() {
        lines = vec![
            "# Design".into(),
            String::new(),
            "## Tokens".into(),
            String::new(),
            "| Token | Value |".into(),
            "|---|---|".into(),
            row,
        ];
    } else if let Some(head) = lines.iter().position(|l| l.trim() == "## Tokens") {
        let mut last_table = None;
        let mut i = head + 1;
        while i < lines.len() && !lines[i].trim_start().starts_with("## ") {
            if lines[i].trim_start().starts_with('|') {
                last_table = Some(i);
            }
            i += 1;
        }
        let insert_at = if let Some(t) = last_table {
            t + 1
        } else {
            lines.insert(head + 1, String::new());
            lines.insert(head + 2, "| Token | Value |".into());
            lines.insert(head + 3, "|---|---|".into());
            head + 4
        };
        lines.insert(insert_at, row);
    } else {
        lines.extend([
            String::new(),
            "## Tokens".into(),
            String::new(),
            "| Token | Value |".into(),
            "|---|---|".into(),
            row,
        ]);
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    std::fs::write(&path, out)?;
    Ok(Some("DESIGN.md".into()))
}

fn ensure_css_token(
    root: &Path,
    target_root: &Path,
    existing_rel: Option<&str>,
    name: &str,
    value: &str,
) -> Result<Option<String>> {
    let rel = existing_rel.unwrap_or("styles/tokens.css").to_string();
    let path = target_root.join(&rel);
    crate::change::ensure_inside(root, &path)?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    if text.contains(name) {
        return Ok(None);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let block = if text.trim().is_empty() {
        format!(":root {{\n  {name}: {value};\n}}\n")
    } else {
        format!("{}\n:root {{\n  {name}: {value};\n}}\n", text.trim_end())
    };
    std::fs::write(&path, block)?;
    Ok(Some(rel))
}

fn place_tokens(store: &Store, target: &Target, tokens: &[TokenDef]) -> Result<Vec<String>> {
    let existing_css: Option<String> = store
        .conn
        .query_row(
            "SELECT path FROM design_files WHERE repo=?1 AND path LIKE '%.css' ORDER BY path LIMIT 1",
            params![target.repo],
            |r| r.get(0),
        )
        .optional()?;
    let mut placed = Vec::new();
    let root = root_for(store, &target.repo);
    for t in tokens {
        let wrote = if t.name.starts_with("--") {
            ensure_css_token(
                root,
                &target.path,
                existing_css.as_deref(),
                &t.name,
                &t.value,
            )?
        } else {
            ensure_design_token(root, &target.path, &t.name, &t.value)?
        };
        if let Some(rel) = wrote {
            placed.push(format!(
                "{} -> {} (from {}:{})",
                t.name,
                rel,
                place(&t.repo, &t.path),
                t.line
            ));
        }
    }
    Ok(placed)
}

struct BriefInput<'a> {
    part: &'a TakePart,
    target: &'a Target,
    source_lang: &'a str,
    target_lang: &'a str,
    tokens: &'a [TokenDef],
    rules: &'a [RuleRow],
    approved: i64,
    evidence: &'a [EvidenceRow],
    tests: &'a [TestMatch],
}

fn render_brief(input: BriefInput<'_>) -> Result<String> {
    let BriefInput {
        part,
        target,
        source_lang,
        target_lang,
        tokens,
        rules,
        approved,
        evidence,
        tests,
    } = input;
    let mut out = String::new();
    writeln!(
        out,
        "porting brief: {} ({}) -> {} ({target_lang}; source {source_lang})",
        part.name, part.kind, target.repo
    )?;
    writeln!(
        out,
        "source: {}:{}",
        place(&part.repo, &part.path),
        part.line
    )?;
    if !part.sig.is_empty() {
        writeln!(out, "sig: {}", collapse(&part.sig))?;
    } else if !part.value.is_empty() {
        writeln!(out, "value: {}", collapse(&part.value))?;
    }
    if !part.doc.is_empty() {
        writeln!(out, "doc: {}", collapse(&part.doc))?;
    }
    if !tokens.is_empty() {
        writeln!(out, "tokens ({}):", tokens.len())?;
        for t in tokens {
            writeln!(
                out,
                "  {} = {}  {}:{}",
                t.name,
                collapse(&t.value),
                place(&t.repo, &t.path),
                t.line
            )?;
        }
    }
    if !rules.is_empty() {
        writeln!(out, "taste rules ({}):", rules.len())?;
        for r in rules {
            let doc = collapse(&r.doc);
            let doc = if doc.chars().count() > 120 {
                format!("{}…", doc.chars().take(119).collect::<String>())
            } else {
                doc
            };
            writeln!(
                out,
                "  {}  {}:{}  {}",
                r.name,
                place(&r.repo, &r.path),
                r.line,
                doc
            )?;
        }
    }
    writeln!(out, "verdicts: approved_by={approved}")?;
    for (id, at, file) in evidence {
        writeln!(
            out,
            "  pass {id} at {at} {}",
            if file.is_empty() { "" } else { file }
        )?;
    }
    if tests.is_empty() {
        writeln!(out, "tests: none indexed")?;
    } else {
        writeln!(out, "tests:")?;
        for (repo, path, name, line) in tests {
            writeln!(out, "  {name}  {}:{line}", place(repo, path))?;
        }
    }
    Ok(out)
}

/// Take a design part into `into`. Files are written in the caller's own checkout of that repo, named by `dir`, an
/// absolute `into` or where a command line stands, or not at all.
pub fn take(
    store: &mut Store,
    at: &str,
    into: &str,
    brief: bool,
    dir: Option<&str>,
    standing: Option<&Path>,
) -> Result<String> {
    let part =
        lookup_part(store, at)?.ok_or_else(|| anyhow::anyhow!("no design part matches {at}"))?;
    let mut target = resolve_target(store, into)?;
    let absolute = Path::new(into).is_absolute().then_some(into);
    let (tree, caller) = crate::worktree::tree_for(store, &target.repo, dir, absolute, standing)?;
    let tree_root = root_for(store, &tree).canonicalize().ok();
    let moved = match (
        &tree_root,
        root_for(store, &target.repo).canonicalize(),
        target.path.canonicalize(),
    ) {
        (Some(new), Ok(old), Ok(path)) if !path.starts_with(new) => {
            path.strip_prefix(&old).ok().map(|rest| new.join(rest))
        }
        _ => None,
    };
    if let Some(path) = moved {
        target = Target { repo: tree, path };
    }
    if !brief {
        caller.may_write(&target.path)?;
    }
    let store: &Store = store;
    let tlang = target_lang(store, &target)?;
    let slang = source_lang(&part);
    let rules = rules_for(store, &part, 8)?;
    let (approved, evidence) = evidence_for(store, &part.repo)?;
    let tests = tests_for(store, &part)?;
    let snippet = if part.kind == "component" && slang == "js" {
        component_snippet(store, &part)?
    } else {
        part.sig.clone()
    };
    let tokens = token_defs(store, &part, &snippet)?;

    let same_language = part.kind == "component" && slang == "js" && tlang == "js";
    let write_component = same_language && !brief;
    let write_token = part.kind == "token" && !brief;

    if !write_component && !write_token {
        return render_brief(BriefInput {
            part: &part,
            target: &target,
            source_lang: slang,
            target_lang: &tlang,
            tokens: &tokens,
            rules: &rules,
            approved,
            evidence: &evidence,
            tests: &tests,
        });
    }

    let rules_text = rules
        .iter()
        .map(|r| format!("{} ({})", r.name, place(&r.repo, &r.path)))
        .collect::<Vec<_>>()
        .join("; ");
    let evidence_text = if evidence.is_empty() {
        format!("approved_by={approved}")
    } else {
        format!(
            "approved_by={approved}; latest pass {} at {}",
            evidence[0].0, evidence[0].1
        )
    };
    let mut placed_tokens: Vec<String> = Vec::new();
    let record_path;
    let mut out = String::new();
    if write_component {
        let leaf = part.name.rsplit('.').next().unwrap_or(&part.name);
        let safe: String = leaf
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let ext = part
            .path
            .rsplit_once('.')
            .map(|(_, e)| e)
            .filter(|e| matches!(*e, "tsx" | "jsx" | "ts" | "js"))
            .unwrap_or("tsx");
        let rel = format!("src/components/{safe}.{ext}");
        let dest = target.path.join(&rel);
        let root = root_for(store, &target.repo);
        crate::change::ensure_inside(root, &dest)?;
        let content = format!(
            "// taken_from {} @ {}\n{}\n",
            place(&part.repo, &part.path),
            part.chash,
            snippet.trim_end()
        );
        if dest.exists() {
            let old = std::fs::read_to_string(&dest).unwrap_or_default();
            if old.trim() != content.trim() {
                bail!(
                    "take: target file already exists and differs: {}",
                    dest.display()
                );
            }
        } else {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&dest, &content)?;
        }
        placed_tokens = place_tokens(store, &target, &tokens)?;
        record_path = rel;
        writeln!(
            out,
            "take: {} (component) -> {} ({tlang})\n  wrote: {}",
            part.name, target.repo, record_path
        )?;
    } else {
        let wrote = if part.name.starts_with("--") {
            let existing_css: Option<String> = store
                .conn
                .query_row(
                    "SELECT path FROM design_files WHERE repo=?1 AND path LIKE '%.css' ORDER BY path LIMIT 1",
                    params![target.repo],
                    |r| r.get(0),
                )
                .optional()?;
            let root = root_for(store, &target.repo);
            ensure_css_token(
                root,
                &target.path,
                existing_css.as_deref(),
                &part.name,
                &part.value,
            )?
        } else {
            let root = root_for(store, &target.repo);
            ensure_design_token(root, &target.path, &part.name, &part.value)?
        };
        let Some(rel) = wrote else {
            return Ok(format!(
                "take: {} ({}) already present in {}\n",
                part.name, part.kind, target.repo
            ));
        };
        record_path = rel;
        writeln!(
            out,
            "take: {} ({}) -> {} ({tlang})\n  wrote: {}",
            part.name, part.kind, target.repo, record_path
        )?;
    }
    for line in &placed_tokens {
        writeln!(out, "  token: {line}")?;
    }
    writeln!(
        out,
        "  rules: {}",
        if rules_text.is_empty() {
            "none indexed"
        } else {
            &rules_text
        }
    )?;
    writeln!(out, "  verdicts: {evidence_text}")?;
    store.facts()?.execute(
        "INSERT INTO design_taken(repo, path, source_repo, source_path, source_chash, part, rules, evidence, at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(repo, path) DO UPDATE SET source_repo=excluded.source_repo, source_path=excluded.source_path,
           source_chash=excluded.source_chash, part=excluded.part, rules=excluded.rules, evidence=excluded.evidence, at=excluded.at",
        params![
            target.repo,
            record_path,
            part.repo,
            part.path,
            part.chash,
            part.name,
            rules_text,
            evidence_text,
            now_millis(),
        ],
    )?;
    writeln!(
        out,
        "  taken_from: {} @ {} recorded",
        place(&part.repo, &part.path),
        part.chash
    )?;
    Ok(out)
}

// ---------- D5: evidence and verdicts ----------

pub fn verdict(store: &Store, target: Option<&str>, all: bool) -> Result<String> {
    let (records, verdicts, shots, passed, failed): (i64, i64, i64, i64, i64) =
        store.conn.query_row(
            "SELECT coalesce(sum(kind='record'),0), coalesce(sum(kind='verdict'),0),
                    count(DISTINCT CASE WHEN id<>'' THEN id END),
                    coalesce(sum(pass=1),0), coalesce(sum(pass=0),0)
             FROM design_evidence",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
    let mut out = String::new();
    writeln!(
        out,
        "evidence: records={records} verdicts={verdicts} shots={shots} pass={passed} fail={failed}"
    )?;
    for v in verdicts_of(store, target, all)? {
        let name = &v.name;
        writeln!(out, "repo {name}: pass={} fail={}", v.pass, v.fail)?;
        match (&v.shot.pass, &v.shot.changed) {
            (Some(pass), changed) => {
                writeln!(
                    out,
                    "  latest pass: {} at {} ({})",
                    pass.id, pass.at_text, pass.kind
                )?;
                match changed {
                    Some(c) => writeln!(out, "  {}", c.stale_text(&v.repo))?,
                    None => writeln!(out, "  shot: fresh")?,
                }
            }
            (None, _) => writeln!(out, "  shot: none (unknown)")?,
        }
        for e in &v.evidence {
            let status = if e.pass { "pass" } else { "fail" };
            let (id, at, file) = (&e.id, &e.at, &e.file);
            if e.kind == "record" {
                writeln!(
                    out,
                    "  {status} record {id} {at} repo={name} feature={} model={} file={file}",
                    e.feature, e.model
                )?;
            } else {
                let w: String = e.words.chars().take(60).collect();
                writeln!(
                    out,
                    "  {status} verdict {id} {at} label={} project={} app={} words=\"{w}\" file={file}",
                    e.label, e.project, e.app
                )?;
            }
        }
    }
    Ok(out)
}

/// One ui-gate record or owner verdict.
#[derive(serde::Serialize)]
pub struct Evidence {
    id: String,
    kind: String,
    at: String,
    pass: bool,
    feature: String,
    file: String,
    words: String,
    label: String,
    app: String,
    project: String,
    model: String,
}

/// Evidence of one repo, newest first.
#[derive(serde::Serialize)]
pub struct RepoVerdict {
    repo: String,
    /// Repo name, or the directory name of an unnamed root.
    name: String,
    pass: i64,
    fail: i64,
    shot: Shot,
    evidence: Vec<Evidence>,
}

pub fn verdicts_of(store: &Store, target: Option<&str>, all: bool) -> Result<Vec<RepoVerdict>> {
    let targets: Vec<String> = if let Some(t) = target {
        let repo = if store
            .roots
            .iter()
            .any(|r| !r.name.is_empty() && r.name == t)
        {
            t.to_string()
        } else if let [only] = &store.roots[..]
            && only.name.is_empty()
            && only.path.file_name().and_then(|n| n.to_str()) == Some(t)
        {
            String::new()
        } else {
            t.to_string()
        };
        vec![repo]
    } else {
        let mut repos: Vec<String> = {
            let mut st = store.conn.prepare(
                "SELECT repo FROM design_parts UNION SELECT repo FROM design_evidence ORDER BY repo",
            )?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        repos.retain(|r| !r.is_empty() || store.roots.iter().any(|root| root.name == *r));
        repos
    };
    let limit = if all || target.is_some() { 1000 } else { 3 };
    let mut out = Vec::new();
    for repo in targets {
        let (pass, fail) = store.conn.query_row(
            "SELECT coalesce(sum(pass=1),0), coalesce(sum(pass=0),0) FROM design_evidence WHERE repo=?1",
            params![repo],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut st = store.conn.prepare(
            "SELECT id, kind, at_text, pass, feature, file, words, label, app, project, model
             FROM design_evidence WHERE repo=?1 ORDER BY at DESC, at_text DESC LIMIT ?2",
        )?;
        let evidence = st
            .query_map(params![repo, limit], |r| {
                Ok(Evidence {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    at: r.get(2)?,
                    pass: r.get::<_, i64>(3)? == 1,
                    feature: r.get(4)?,
                    file: r.get(5)?,
                    words: r.get(6)?,
                    label: r.get(7)?,
                    app: r.get(8)?,
                    project: r.get(9)?,
                    model: r.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        out.push(RepoVerdict {
            name: surface_name(store, &repo),
            pass,
            fail,
            shot: Shot::of_repo(store, &repo)?,
            evidence,
            repo,
        });
    }
    Ok(out)
}
