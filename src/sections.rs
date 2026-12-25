//! The structure of a text file no parser reads: headings, keys, tables, shell functions, build stages. Enough to
//! say where a matching line is and to list a long file without printing it.

/// A named block of a file: its first and last line (from 1), how deep it sits and what names it.
pub(crate) struct Section {
    pub start: usize,
    pub end: usize,
    pub depth: usize,
    pub label: String,
}

enum Kind {
    Markdown,
    /// Nesting by indentation: YAML, and JSON printed with one key to a line.
    Indented,
    Tables,
    Shell,
    Stages,
    Targets,
}

fn kind(path: &str, content: &str) -> Option<Kind> {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    if leaf.starts_with("Dockerfile") || leaf.ends_with(".Dockerfile") || leaf == "Containerfile" {
        return Some(Kind::Stages);
    }
    if leaf == "Makefile" || leaf.ends_with(".mk") {
        return Some(Kind::Targets);
    }
    let ext = leaf.rsplit_once('.').map_or("", |(_, e)| e);
    Some(match ext {
        "md" | "markdown" | "mdx" => Kind::Markdown,
        "yml" | "yaml" | "json" => Kind::Indented,
        "toml" | "ini" | "cfg" | "conf" | "service" | "timer" | "socket" | "mount" | "network"
        | "container" => Kind::Tables,
        "sh" | "bash" | "zsh" => Kind::Shell,
        _ => {
            let first = content.lines().next().unwrap_or("");
            (first.starts_with("#!") && first.trim_end().ends_with("sh")).then_some(Kind::Shell)?
        }
    })
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Sections in the order they open; a section inside another follows it with a greater depth.
pub(crate) fn sections(path: &str, content: &str) -> Vec<Section> {
    let Some(kind) = kind(path, content) else {
        return Vec::new();
    };
    let lines: Vec<&str> = content.lines().collect();
    match kind {
        Kind::Markdown => markdown(&lines),
        Kind::Indented => indented(&lines),
        Kind::Tables => flat(&lines, |line| {
            let t = line.trim();
            (t.starts_with('[') && t.ends_with(']')).then(|| t.to_string())
        }),
        Kind::Stages => flat(&lines, |line| {
            let t = line.trim();
            t.get(..5)
                .is_some_and(|w| w.eq_ignore_ascii_case("from "))
                .then(|| t.to_string())
        }),
        Kind::Targets => flat(&lines, |line| {
            let (name, rest) = line.split_once(':')?;
            (!name.is_empty()
                && !name.starts_with([' ', '\t', '#', '.'])
                && !name.contains('=')
                && !rest.starts_with('='))
            .then(|| name.trim().to_string())
        }),
        Kind::Shell => shell(&lines),
    }
}

/// The deepest section holding `line`.
pub(crate) fn around(sections: &[Section], line: usize) -> Option<&Section> {
    sections
        .iter()
        .filter(|s| s.start <= line && line <= s.end)
        .max_by_key(|s| (s.depth, s.start))
}

/// Sections that run to the next one.
fn flat(lines: &[&str], head: impl Fn(&str) -> Option<String>) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if let Some(label) = head(line) {
            if let Some(last) = out.last_mut() {
                last.end = i;
            }
            out.push(Section {
                start: i + 1,
                end: lines.len(),
                depth: 0,
                label,
            });
        }
    }
    out
}

fn markdown(lines: &[&str]) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut fenced = false;
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        let level = line.len() - line.trim_start_matches('#').len();
        if fenced || level == 0 || !line[level..].starts_with(' ') {
            continue;
        }
        while let Some(&(l, at)) = open.last() {
            if l < level {
                break;
            }
            out[at].end = i;
            open.pop();
        }
        open.push((level, out.len()));
        out.push(Section {
            start: i + 1,
            end: lines.len(),
            depth: open.len() - 1,
            label: line.trim_end().to_string(),
        });
    }
    out
}

/// The key a line opens, or what stands for a list item: its `name`, else its first words.
fn key_of(line: &str) -> Option<String> {
    let t = line.trim();
    let item = t.strip_prefix("- ");
    let body = item.unwrap_or(t);
    let (key, value) = body.split_once(':').unwrap_or((body, ""));
    let key = key.trim().trim_matches(['"', '\'']);
    if item.is_some() {
        let value = value.trim().trim_matches(['"', '\'']);
        return Some(if matches!(key, "name" | "id") && !value.is_empty() {
            value.to_string()
        } else {
            format!("- {key}")
        });
    }
    (!key.is_empty() && !matches!(key, "{" | "}" | "[" | "]" | "}," | "],"))
        .then(|| key.to_string())
}

/// A line opens a section when the lines under it are indented further; its label is the path of keys to it.
fn indented(lines: &[&str]) -> Vec<Section> {
    let code: Vec<(usize, &str)> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            let t = l.trim_start();
            !t.is_empty() && !t.starts_with('#')
        })
        .map(|(i, l)| (i, *l))
        .collect();
    let mut out: Vec<Section> = Vec::new();
    // (indent, section, key)
    let mut open: Vec<(usize, usize, String)> = Vec::new();
    let mut last = 0;
    for (k, &(i, line)) in code.iter().enumerate() {
        let at = indent(line);
        while open.last().is_some_and(|o| o.0 >= at) {
            if let Some((_, section, _)) = open.pop() {
                out[section].end = last + 1;
            }
        }
        last = i;
        if code.get(k + 1).is_none_or(|next| indent(next.1) <= at) {
            continue;
        }
        let Some(key) = key_of(line) else { continue };
        let mut path: Vec<&str> = open.iter().map(|o| o.2.as_str()).collect();
        path.push(&key);
        let label = path.join(".");
        out.push(Section {
            start: i + 1,
            end: i + 1,
            depth: open.len(),
            label,
        });
        open.push((at, out.len() - 1, key));
    }
    for (_, section, _) in open {
        out[section].end = last + 1;
    }
    out
}

fn shell(lines: &[&str]) -> Vec<Section> {
    let function = |line: &str| -> Option<String> {
        let t = line.trim_start();
        let (t, keyword) = match t.strip_prefix("function ") {
            Some(rest) => (rest.trim_start(), true),
            None => (t, false),
        };
        let end = t
            .find(|c: char| !(c.is_alphanumeric() || "_-:.".contains(c)))
            .unwrap_or(t.len());
        let (name, rest) = t.split_at(end);
        (!name.is_empty() && (rest.trim_start().starts_with("()") || keyword))
            .then(|| format!("{name}()"))
    };
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(label) = function(line) else {
            continue;
        };
        let at = indent(line);
        let one_line = line.trim_end().ends_with('}');
        let end = if one_line {
            i
        } else {
            (i + 1..lines.len())
                .find(|&j| indent(lines[j]) == at && lines[j].trim_start().starts_with('}'))
                .unwrap_or(i)
        };
        out.push(Section {
            start: i + 1,
            end: end + 1,
            depth: 0,
            label,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &str, content: &str, line: usize) -> String {
        let found = sections(path, content);
        around(&found, line).map_or_else(String::new, |s| {
            format!("{}-{} {}", s.start, s.end, s.label)
        })
    }

    #[test]
    fn a_line_is_placed_under_its_heading_key_table_function_or_stage() {
        let md = "# A\ntext\n```\n# not a heading\n```\n## B\nmore\n# C\n";
        assert_eq!(at("x.md", md, 4), "1-7 # A");
        assert_eq!(at("x.md", md, 7), "6-7 ## B");
        let yaml = "jobs:\n  test:\n    steps:\n      - name: Build\n        run: make\n\n  lint:\n    run: x\n";
        assert_eq!(at("ci.yml", yaml, 5), "4-5 jobs.test.steps.Build");
        assert_eq!(at("ci.yml", yaml, 8), "7-8 jobs.lint");
        let toml = "top = 1\n[a]\nk = 1\n[b.c]\nk = 2\n";
        assert_eq!(at("x.toml", toml, 3), "2-3 [a]");
        assert_eq!(at("x.toml", toml, 1), "");
        let sh = "#!/bin/sh\nrun() {\n  echo hi\n}\necho out\n";
        assert_eq!(at("run", sh, 3), "2-4 run()");
        assert_eq!(at("run.sh", sh, 5), "");
        let docker = "FROM a AS build\nRUN x\nFROM b\nRUN y\n";
        assert_eq!(at("Dockerfile", docker, 2), "1-2 FROM a AS build");
        assert_eq!(at("notes.txt", "a\nb\n", 1), "");
    }
}
