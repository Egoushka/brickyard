//! What `text` and `callers` print of a long answer: every total, the nearest lines, and how to get the rest.

use std::collections::BTreeMap;
use std::fmt::Write;

/// Characters an answer holds before it is cut. Taken from the 24 grep-and-read chains these commands were built to
/// replace, by the characters each had read: three in four read no more than this (the 18th of 24 in rising order;
/// the median was 7,295). `--all` prints everything.
pub(crate) const ANSWER: usize = 14_851;

/// repo -> path -> how many.
pub(crate) type Counts = BTreeMap<String, BTreeMap<String, usize>>;

fn total(files: &BTreeMap<String, usize>) -> usize {
    files.values().sum()
}

/// Repos in the order a reader wants them: the caller's own first, then by count.
fn repos<'a>(
    counts: &'a Counts,
    mine: Option<&str>,
) -> Vec<(&'a str, &'a BTreeMap<String, usize>)> {
    let mut out: Vec<_> = counts.iter().map(|(r, f)| (r.as_str(), f)).collect();
    out.sort_by_key(|(r, f)| (mine != Some(*r), usize::MAX - total(f), *r));
    out
}

/// One line per repo with its count, and its files by count while the block stays within `room` characters. Every
/// repo is listed; files that do not fit are counted.
pub(crate) fn totals(counts: &Counts, mine: Option<&str>, room: usize) -> String {
    let repos = repos(counts, mine);
    let heads: Vec<String> = repos
        .iter()
        .map(|(repo, files)| {
            let name = if repo.is_empty() {
                String::new()
            } else {
                format!("{repo}: ")
            };
            let n = files.len();
            let s = if n == 1 { "" } else { "s" };
            format!("  {name}{} in {n} file{s}", total(files))
        })
        .collect();
    let mut left = room.saturating_sub(heads.iter().map(String::len).sum());
    let mut out = String::from("per repo and file:\n");
    for ((_, files), head) in repos.iter().zip(heads) {
        let mut files: Vec<_> = files.iter().collect();
        files.sort_by_key(|(path, n)| (usize::MAX - **n, path.as_str()));
        let mut named = Vec::new();
        for (path, n) in &files {
            let one = format!("{path} {n}");
            if one.len() + 2 > left {
                break;
            }
            left -= one.len() + 2;
            named.push(one);
        }
        out.push_str(&head);
        if !named.is_empty() {
            let _ = write!(out, ": {}", named.join(", "));
            if named.len() < files.len() {
                let _ = write!(out, ", +{} files", files.len() - named.len());
            }
        }
        out.push('\n');
    }
    out
}

/// What was not printed, per repo, and the commands that print it. `command` is the call without `--all`.
pub(crate) fn rest(left: &Counts, mine: Option<&str>, command: &str, narrow: bool) -> String {
    let repos = repos(left, mine);
    let n: usize = repos.iter().map(|(_, f)| total(f)).sum();
    let named: Vec<String> = repos
        .iter()
        .filter(|(r, _)| !r.is_empty())
        .map(|(r, f)| format!("{r} {}", total(f)))
        .collect();
    let mut out = format!("not printed: {n}");
    if !named.is_empty() {
        let _ = write!(out, " ({})", named.join(", "));
    }
    if narrow && !named.is_empty() {
        let _ = write!(out, ". `{command} --repo NAME --all` prints one repo's,");
    } else {
        out.push('.');
    }
    let _ = writeln!(out, " `{command} --all` prints everything");
    out
}

/// The argument as a shell reads it back.
pub(crate) fn quoted(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_alphanumeric() || "_-./:@".contains(c));
    if plain {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}
