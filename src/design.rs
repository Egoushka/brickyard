//! Design parts: tokens, components, patterns and rules parsed from DESIGN.md, CSS and TSX.
//!
//! The design domain shares the code store but keeps its own facts in `design_*` tables, so code queries stay
//! unchanged when CSS or DESIGN.md files are indexed. No model is consulted: a token is a declaration, a component
//! is an uppercase TSX/JSX/TS/JS function or a CSS class, and two components are the same shape when the code
//! parser's clone key (`shash`) matches or the CSS selector normalises to the same string.

use crate::store::Store;
use anyhow::Result;
use rusqlite::{Connection, Transaction, params};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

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

/// A design hit returned by `design find`.
pub struct Hit {
    pub repo: String,
    pub path: String,
    pub line: i64,
    pub kind: String,
    pub name: String,
    pub qname: String,
    pub value: String,
    pub sig: String,
    pub doc: String,
    pub shape: String,
    pub used_by: i64,
    pub approved_by: i64,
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
    if skip_segment(rel) {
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
        || matches!(leaf, "theme.json" | "tokens.json" | "tailwind.config.js" | "tailwind.config.ts")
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
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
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

fn css_classes(selector: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let bytes = selector.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'.'
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
        {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
            {
                end += 1;
            }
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
                push_part(out, line, 1, "token", path.to_string(), value, String::new());
            } else {
                push_part(out, line, 1, "token", path.to_string(), value, String::new());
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
        let leaf = path.rsplit('/').next().unwrap_or(&path);
        let code = (leaf.ends_with(".tsx")
            || leaf.ends_with(".jsx")
            || leaf.ends_with(".ts")
            || leaf.ends_with(".js"))
            && !leaf.ends_with(".d.ts");
        let callable = matches!(kind.as_str(), "fn" | "class");
        if !code || !callable || !is_component_name(&name) {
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
/// code components are re-derived from the code parts table on every refresh (uppercase TSX/JSX/TS/JS parts).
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
            if name.starts_with("--")
                && name.len() > 2
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            {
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
                    && inner
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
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

/// Passing ui-gate records per repo: a record names `repo`/`project`, or its `file` sits under the root.
fn ui_gate_approvals(roots: &[(String, PathBuf)]) -> HashMap<String, i64> {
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
    let mut approvals: HashMap<String, i64> = HashMap::new();
    for dir in dirs {
        let Ok(text) = std::fs::read_to_string(dir.join("records.jsonl")) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(rec) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let pass = rec
                .get("pass")
                .and_then(|v| v.as_bool())
                .or_else(|| {
                    rec.get("judge")
                        .and_then(|j| j.get("pass"))
                        .and_then(|v| v.as_bool())
                })
                .unwrap_or(false);
            if !pass {
                continue;
            }
            let repo = rec
                .get("repo")
                .and_then(|v| v.as_str())
                .filter(|r| roots.iter().any(|(name, _)| name == r))
                .map(str::to_string)
                .or_else(|| {
                    rec.get("project")
                        .and_then(|v| v.as_str())
                        .filter(|p| roots.iter().any(|(name, _)| name == p))
                        .map(str::to_string)
                })
                .or_else(|| {
                    let file = rec.get("file")?.as_str()?;
                    let path = Path::new(file);
                    roots
                        .iter()
                        .find(|(_, root)| path.starts_with(root))
                        .map(|(name, _)| name.clone())
                });
            if let Some(repo) = repo {
                *approvals.entry(repo).or_default() += 1;
            }
        }
    }
    approvals
}

/// Recompute design facts: component users from refs, token users from reference counts, ui-gate approvals per repo.
fn compute_facts(tx: &Transaction, roots: &[(String, PathBuf)]) -> Result<()> {
    tx.execute("UPDATE design_parts SET used_by=0, approved_by=0", [])?;
    let ref_counts: Vec<(String, i64)> = {
        let mut st = tx.prepare("SELECT name, count(DISTINCT part_id) FROM refs GROUP BY name")?;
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
        tx.execute(
            "UPDATE design_parts SET used_by=?1 WHERE kind='token' AND name=?2",
            params![count, name],
        )?;
    }
    for (repo, count) in ui_gate_approvals(roots) {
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
) -> Result<()> {
    type Key = (String, String);
    let known: HashMap<Key, (i64, i64, i64, String)> = {
        let mut st = conn.prepare("SELECT repo, path, id, mtime, size, hash FROM design_files")?;
        let rows = st.query_map([], |r| {
            Ok((
                (r.get(0)?, r.get(1)?),
                (r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?),
            ))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut seen: HashSet<Key> = HashSet::new();
    // (key, file, content hash, kind, parsed parts, token uses)
    let mut parsed: Vec<(Key, &DesignFile, String, &'static str, Vec<Part>, Vec<(String, i64)>)> =
        Vec::new();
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
        let kind = if leaf.ends_with(".css") { "css" } else { "markdown" };
        if let Some((_, _, _, old_hash)) = known.get(&key)
            && *old_hash == h
        {
            parsed.push((key, f, h, kind, Vec::new(), Vec::new()));
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        parsed.push((
            key,
            f,
            h,
            kind,
            parse_design_file(&f.rel, &text),
            collect_token_uses(&f.rel, &text),
        ));
    }
    let tx = conn.transaction()?;
    for (key, f, h, kind, parts, uses) in &parsed {
        let parts = &parts[..];
        if parts.is_empty() && known.contains_key(key) {
            // Same content (or a file with no parsed parts): only metadata moved.
            tx.execute(
                "UPDATE design_files SET mtime=?1, size=?2 WHERE repo=?3 AND path=?4",
                params![f.mtime, f.size, f.repo, f.rel],
            )?;
            continue;
        }
        tx.execute(
            "DELETE FROM design_parts WHERE origin='design' AND repo=?1 AND path=?2",
            params![f.repo, f.rel],
        )?;
        tx.execute(
            "DELETE FROM design_token_uses WHERE repo=?1 AND path=?2",
            params![f.repo, f.rel],
        )?;
        tx.execute(
            "INSERT INTO design_files(repo, path, mtime, size, hash, kind) VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(repo, path) DO UPDATE SET mtime=excluded.mtime, size=excluded.size, hash=excluded.hash, kind=excluded.kind",
            params![f.repo, f.rel, f.mtime, f.size, h, kind],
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
            tx.execute("DELETE FROM design_files WHERE id=?1", [id])?;
        }
    }
    rebuild_code_components(&tx)?;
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
    let mut st = store.conn.prepare(
        "SELECT repo, path, line, kind, name, qname, value, sig, doc, shape, used_by, approved_by
         FROM design_parts ORDER BY level, repo, path, line",
    )?;
    let mapped = st.query_map([], |r| {
        Ok(Hit {
            repo: r.get(0)?,
            path: r.get(1)?,
            line: r.get(2)?,
            kind: r.get(3)?,
            name: r.get(4)?,
            qname: r.get(5)?,
            value: r.get(6)?,
            sig: r.get(7)?,
            doc: r.get(8)?,
            shape: r.get(9)?,
            used_by: r.get(10)?,
            approved_by: r.get(11)?,
        })
    })?;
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

pub fn show(store: &Store, at: &str) -> Result<String> {
    let needle = at.trim();
    let mut st = store.conn.prepare(
        "SELECT repo, path, line, kind, name, qname, value, sig, doc, shape, used_by, approved_by
         FROM design_parts
         WHERE lower(name)=lower(?1) OR lower(qname)=lower(?1)
         ORDER BY level, repo, path, line LIMIT 20",
    )?;
    let rows: Vec<Hit> = st
        .query_map([needle], |r| {
            Ok(Hit {
                repo: r.get(0)?,
                path: r.get(1)?,
                line: r.get(2)?,
                kind: r.get(3)?,
                name: r.get(4)?,
                qname: r.get(5)?,
                value: r.get(6)?,
                sig: r.get(7)?,
                doc: r.get(8)?,
                shape: r.get(9)?,
                used_by: r.get(10)?,
                approved_by: r.get(11)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    if rows.is_empty() {
        return Ok(format!("no design part matches {needle}\n"));
    }
    let mut out = String::new();
    for h in &rows {
        let copies: i64 = store.conn.query_row(
            "SELECT count(*) FROM design_parts WHERE kind=?1 AND shape=?2",
            params![h.kind, h.shape],
            |r| r.get(0),
        )?;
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
        writeln!(out, "  shape: {} ({copies} copies)", h.shape)?;
    }
    Ok(out)
}

pub fn map(store: &Store, target: Option<&str>) -> Result<String> {
    let mut st = store.conn.prepare(
        "SELECT repo, path, line, level, kind, name, qname, value, sig, doc, shape FROM design_parts ORDER BY level, repo, path, line",
    )?;
    let all = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let rows: Vec<_> = all
        .into_iter()
        .filter(|(repo, path, _, _, _, _, _, _, _, _, _)| match target {
            None => true,
            Some(t) => repo == t || path.starts_with(t) || place(repo, path).starts_with(t),
        })
        .collect();
    if rows.is_empty() {
        return Ok(match target {
            Some(t) => format!("no design parts for {t}\n"),
            None => "no design parts\n".into(),
        });
    }
    let mut out = String::new();
    let mut repos: BTreeMap<String, usize> = BTreeMap::new();
    for (repo, ..) in &rows {
        *repos.entry(repo.clone()).or_default() += 1;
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
        let group: Vec<_> = rows.iter().filter(|r| r.3 == level).collect();
        if group.is_empty() {
            continue;
        }
        writeln!(out, "{label} ({}):", group.len())?;
        for (repo, path, line, _, kind, name, _, value, sig, _, _) in group {
            let text = collapse(if !sig.is_empty() { sig } else { value });
            let text = if text.chars().count() > 80 {
                format!("{}…", text.chars().take(79).collect::<String>())
            } else {
                text
            };
            writeln!(
                out,
                "  {} {}  {}:{}  {}",
                kind,
                name,
                place(repo, path),
                line,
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
    let mut st = store.conn.prepare(
        "SELECT repo, path, line, kind, name, qname, value, sig, doc, shape, used_by, approved_by
         FROM design_parts ORDER BY repo, path, line",
    )?;
    let rows: Vec<Hit> = st
        .query_map([], |r| {
            Ok(Hit {
                repo: r.get(0)?,
                path: r.get(1)?,
                line: r.get(2)?,
                kind: r.get(3)?,
                name: r.get(4)?,
                qname: r.get(5)?,
                value: r.get(6)?,
                sig: r.get(7)?,
                doc: r.get(8)?,
                shape: r.get(9)?,
                used_by: r.get(10)?,
                approved_by: r.get(11)?,
            })
        })?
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
            (h.kind.clone(), h.repo.clone(), h.path.clone(), h.name.clone(), 0)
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
        .filter(|(_, members)| members.len() > 1 && (words.is_empty() || members.iter().any(matches)))
        .collect();
    out.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    Ok(out)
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
            let text = collapse(if !h.value.is_empty() { &h.value } else { &h.sig });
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
