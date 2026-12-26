//! What a long answer prints. `text` and `callers`: every total, the nearest lines, and how to get the rest. `dups` and
//! `audit`: every total and one page of the listing.

use std::collections::BTreeMap;
use std::fmt::Write;

/// Characters an answer holds before it is cut. Taken from the 24 grep-and-read chains these commands were built to
/// replace, by the characters each had read: three in four read no more than this (the 18th of 24 in rising order;
/// the median was 7,295). `--all` prints everything.
pub(crate) const ANSWER: usize = 14_851;

/// Characters one page of a listing holds. An agent's shell keeps a short preview of a longer output and drops the rest
/// from what the agent reads (seen on an 8.8 KB output, 2026-12-25), so a longer answer is mostly not read.
pub(crate) const PAGE: usize = 8_000;

/// Room kept on a page for the line that names it.
const NAV: usize = 80;

/// Lines under one heading. A heading is printed again at the top of a page its lines run on to.
pub(crate) struct Block {
    pub head: String,
    pub lines: Vec<String>,
}

/// `line` in pieces of at most `max` bytes, cut between characters.
fn pieces(mut line: &str, max: usize) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if line.is_empty() {
            return None;
        }
        let mut at = line.len().min(max);
        while !line.is_char_boundary(at) {
            at -= 1;
        }
        let (piece, rest) = line.split_at(at);
        line = rest;
        Some(piece)
    })
}

/// `summary` and page `page` (from 1) of the listing, at most `PAGE` characters. A listing that fits is printed whole,
/// with no word about pages.
pub(crate) fn paged(summary: &str, blocks: &[Block], page: usize) -> String {
    let room = PAGE.saturating_sub(summary.len() + NAV).max(PAGE / 2);
    let mut pages = vec![String::new()];
    for block in blocks {
        let (mut headed, mut begun) = (false, false);
        for line in block.lines.iter().flat_map(|l| pieces(l, PAGE / 4)) {
            let head = if headed || block.head.is_empty() {
                0
            } else {
                block.head.len() + " (continued)\n".len()
            };
            let used = pages.last().map_or(0, String::len);
            if used > 0 && used + head + line.len() + 1 > room {
                pages.push(String::new());
                headed = false;
            }
            if let Some(last) = pages.last_mut() {
                if !headed && !block.head.is_empty() {
                    last.push_str(&block.head);
                    if begun {
                        last.push_str(" (continued)");
                    }
                    last.push('\n');
                }
                last.push_str(line);
                last.push('\n');
            }
            (headed, begun) = (true, true);
        }
    }
    let n = pages.len();
    let page = page.max(1);
    match pages.get(page - 1) {
        Some(body) if n == 1 => format!("{summary}{body}"),
        Some(body) if page < n => {
            let next = page + 1;
            format!("{summary}page {page} of {n}; next: --page {next} (MCP page: {next})\n{body}")
        }
        Some(body) => format!("{summary}page {page} of {n}, the last\n{body}"),
        None => format!("{summary}page {page} of {n}: there is no such page\n"),
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn block(head: &str, lines: usize) -> Block {
        Block {
            head: head.to_string(),
            lines: (0..lines)
                .map(|i| format!("  {head} line {i:05} {}", "x".repeat(60)))
                .collect(),
        }
    }

    /// Every page from the first until one names no next page.
    fn all_pages(summary: &str, blocks: &[Block]) -> Vec<String> {
        let mut pages = vec![paged(summary, blocks, 1)];
        while pages[pages.len() - 1].contains("; next: --page ") {
            pages.push(paged(summary, blocks, pages.len() + 1));
        }
        pages
    }

    #[test]
    fn an_answer_that_fits_is_printed_as_before() {
        let said = paged("audit: 2 finding(s)\n", &[block("", 2)], 1);
        assert!(!said.contains("page "), "{said}");
        assert_eq!(said.lines().count(), 3, "{said}");
    }

    #[test]
    fn a_long_answer_is_cut_into_pages_that_hold_every_line_once() {
        let blocks = [block("first", 100), block("second", 300)];
        let pages = all_pages("summary\n", &blocks);
        assert!(pages.len() > 1);
        for (i, page) in pages.iter().enumerate() {
            assert!(page.len() <= PAGE, "page {} is {}", i + 1, page.len());
            assert!(page.starts_with("summary\n"), "{page}");
            assert!(page.contains(&format!("page {} of {}", i + 1, pages.len())));
        }
        let printed: Vec<&str> = pages
            .iter()
            .flat_map(|p| p.lines())
            .filter(|l| l.starts_with("  "))
            .collect();
        let held: Vec<&str> = blocks
            .iter()
            .flat_map(|b| b.lines.iter().map(String::as_str))
            .collect();
        assert_eq!(printed, held);
    }

    #[test]
    fn a_heading_is_said_again_on_the_page_its_lines_run_on_to() {
        let pages = all_pages("summary\n", &[block("group", 300)]);
        assert!(pages[0].contains("\ngroup\n"), "{}", pages[0]);
        assert!(pages[1].contains("\ngroup (continued)\n"), "{}", pages[1]);
    }

    #[test]
    fn a_line_longer_than_a_page_is_split_and_none_of_it_is_lost() {
        let long = Block {
            head: String::new(),
            lines: vec!["é".repeat(PAGE)],
        };
        let pages = all_pages("s\n", &[long]);
        assert!(pages.iter().all(|p| p.len() <= PAGE));
        let kept: usize = pages.iter().map(|p| p.matches('é').count()).sum();
        assert_eq!(kept, PAGE);
    }

    #[test]
    fn a_page_past_the_end_says_so() {
        let said = paged("summary\n", &[block("", 3)], 4);
        assert_eq!(said, "summary\npage 4 of 1: there is no such page\n");
    }
}
