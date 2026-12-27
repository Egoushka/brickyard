//! Lookups asked from inside a linked git worktree are answered from its files: the workspace store holds the main
//! checkout, so it would answer with code the caller is not working on.

use crate::fresh::Background;
use crate::request::Request;
use crate::store::{Store, base_repo, resolve_roots};
use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};

struct Linked {
    top: PathBuf,
    /// `<main>/.git/worktrees/<name>`: git removes it with the worktree.
    gitdir: PathBuf,
    main: PathBuf,
}

/// The checkout `path` is in; the path need not exist yet.
struct Checkout {
    top: PathBuf,
    /// Where git keeps this checkout.
    gitdir: PathBuf,
    /// The repository every checkout of it shares.
    common: PathBuf,
}

/// `path` as it is on disk: what exists of it resolved, the rest appended.
fn real(path: &Path) -> Option<PathBuf> {
    let path = std::path::absolute(path).ok()?;
    path.ancestors().find_map(|dir| {
        let under = path.strip_prefix(dir).ok()?;
        let dir = dir.canonicalize().ok()?;
        // Joining nothing would leave a trailing slash, which shows in every line that names the path.
        Some(if under.as_os_str().is_empty() {
            dir
        } else {
            dir.join(under)
        })
    })
}

fn checkout_of(path: &Path) -> Option<Checkout> {
    let path = real(path)?;
    for top in path.ancestors() {
        let dot = top.join(".git");
        if dot.is_dir() {
            return Some(Checkout {
                top: top.to_path_buf(),
                gitdir: dot.clone(),
                common: dot,
            });
        }
        let Ok(text) = std::fs::read_to_string(&dot) else {
            continue;
        };
        let gitdir = top.join(text.lines().next()?.strip_prefix("gitdir:")?.trim());
        let gitdir = gitdir.canonicalize().ok()?;
        let parent = gitdir.parent()?;
        // A submodule keeps a git directory of its own, with no checkouts beside it.
        let common = if parent.file_name()? == "worktrees" {
            parent.parent()?.to_path_buf()
        } else {
            gitdir.clone()
        };
        return Some(Checkout {
            top: top.to_path_buf(),
            gitdir,
            common,
        });
    }
    None
}

/// The tops of every checkout of a repository that is on disk.
fn checkouts(common: &Path) -> Vec<PathBuf> {
    let main = common
        .parent()
        .filter(|_| common.file_name().is_some_and(|n| n == ".git"));
    let linked = std::fs::read_dir(common.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let dot = std::fs::read_to_string(entry.path().join("gitdir")).ok()?;
            // Git may write it relative to the entry's own folder (worktree.useRelativePaths).
            entry.path().join(dot.trim()).parent()?.canonicalize().ok()
        });
    main.map(Path::to_path_buf)
        .into_iter()
        .chain(linked)
        .collect()
}

/// The linked worktree `dir` is in; None in a main checkout, a submodule or outside git.
fn linked(dir: &Path) -> Option<Linked> {
    let dir = dir.canonicalize().ok()?;
    let found = checkout_of(&dir)?;
    if found.gitdir == found.common || found.gitdir.parent()?.file_name()? != "worktrees" {
        return None;
    }
    Some(Linked {
        top: found.top,
        main: found.common.parent()?.to_path_buf(),
        gitdir: found.gitdir,
    })
}

/// The top of the linked worktree `dir` is in and the main checkout it belongs to.
pub(crate) fn checkout(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    linked(dir).map(|w| (w.top, w.main))
}

/// The checkouts a write may go to: the ones its request names. A repository with one checkout needs no naming.
#[derive(Debug, Default, Clone)]
pub struct Caller {
    named: Vec<PathBuf>,
    /// A worktree was added to the store for this request, which has to read it before anything is looked up.
    pub added: bool,
}

impl Caller {
    fn name(&mut self, path: &Path) {
        if let Some(found) = checkout_of(path) {
            self.named.push(found.top);
        }
    }

    /// Err, with the reason, when `file` is not in a checkout this request may write to.
    pub(crate) fn may_write(&self, file: &Path) -> Result<()> {
        let Some(found) = checkout_of(file) else {
            return Ok(());
        };
        if self.named.contains(&found.top) {
            return Ok(());
        }
        let all = checkouts(&found.common);
        if all.len() < 2 {
            return Ok(());
        }
        let shown = all
            .iter()
            .take(4)
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let more = all.len().saturating_sub(4);
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        let said = match self.named.first() {
            Some(named) => format!("the request names {}", named.display()),
            None => "nothing in the request says which one you work in".to_string(),
        };
        anyhow::bail!(
            "this would write {}, and its repository has {} checkouts ({shown}{more}): {said}; pass `dir`, the \
             absolute path of the checkout you work in, or an absolute path",
            found.top.display(),
            all.len()
        )
    }
}

/// The repo an address names before its colon, when it names one of the store's.
fn prefix<'a>(store: &Store, at: &'a str) -> Option<(&'a str, &'a str)> {
    let (repo, rest) = at.split_once(':')?;
    let known = !repo.is_empty()
        && store
            .roots
            .iter()
            .any(|r| base_repo(&r.name) == base_repo(repo));
    known.then_some((repo, rest))
}

/// The file and line of an address written as an absolute path.
fn absolute_at(at: &str) -> (&str, &str) {
    match at.rsplit_once(':') {
        Some((file, line)) if line.parse::<u64>().is_ok() => (file, &at[file.len()..]),
        _ => (at, ""),
    }
}

/// The directory, inside a root of the store, that a write acts in.
struct Aim {
    /// The root's name in the store.
    repo: String,
    dir: PathBuf,
}

/// Which root of the store is the checkout `mine`, adding the root of a worktree the store does not list. Several roots
/// can be folders of one repository: the one the request names wins, else the deepest one holding a place in `spots`,
/// else none is picked and their names come back.
fn aim_at(
    store: &mut Store,
    mine: &Checkout,
    named: &[String],
    spots: &[PathBuf],
    caller: &mut Caller,
) -> std::result::Result<Option<Aim>, Vec<String>> {
    // Each root of this repository, with the folder it is in the checkout at hand.
    let ours: Vec<(String, PathBuf, bool)> = store
        .roots
        .iter()
        .filter(|r| !r.lazy)
        .filter_map(|r| {
            let root = r.path.canonicalize().ok()?;
            let found = checkout_of(&root).filter(|f| f.common == mine.common)?;
            let folder = mine.top.join(root.strip_prefix(&found.top).ok()?);
            Some((r.name.clone(), folder, found.top == mine.top))
        })
        .collect();
    if ours.is_empty() {
        return Ok(None);
    }
    let spots: Vec<PathBuf> = spots.iter().filter_map(|p| real(p)).collect();
    let chosen = ours
        .iter()
        .find(|(name, ..)| named.iter().any(|n| base_repo(n) == name))
        .or_else(|| {
            ours.iter()
                .filter(|(_, folder, _)| spots.iter().any(|spot| spot.starts_with(folder)))
                .max_by_key(|(_, folder, _)| folder.components().count())
        })
        .or_else(|| (ours.len() == 1).then(|| &ours[0]));
    let Some((name, dir, listed)) = chosen.cloned() else {
        return Err(ours.into_iter().map(|(name, ..)| name).collect());
    };
    if listed {
        return Ok(Some(Aim { repo: name, dir }));
    }
    let (repo, added) = store.worktree_root(&name, &dir);
    caller.added |= added;
    Ok(Some(Aim { repo, dir }))
}

/// Point a write request at the checkout its caller works in, and say which checkouts it may touch. What the request
/// states is `dir` and any absolute path; `standing` is where a command-line caller stands, and counts only for the
/// repo it is a checkout of. A request that states neither is left as it is, and `may_write` refuses it when its
/// repo has more than one checkout.
pub(crate) fn aim(store: &mut Store, req: &mut Request, standing: Option<&Path>) -> Result<Caller> {
    let mut stated: Vec<PathBuf> = Vec::new();
    if let Some(dir) = req.dir.as_deref() {
        anyhow::ensure!(
            Path::new(dir).is_absolute(),
            "`dir` must be an absolute path, not {dir:?}"
        );
        stated.push(PathBuf::from(dir));
    }
    stated.extend(
        req.path
            .iter()
            .filter(|p| p.starts_with('/'))
            .map(PathBuf::from),
    );
    stated.extend(
        [&req.at, &req.after]
            .into_iter()
            .flatten()
            .filter(|a| a.starts_with('/'))
            .map(|a| PathBuf::from(absolute_at(a).0)),
    );
    let mut mine: Option<Checkout> = None;
    for path in &stated {
        let Some(found) = checkout_of(path) else {
            continue;
        };
        if let Some(first) = &mine {
            anyhow::ensure!(
                first.top == found.top,
                "the request names two checkouts, {} and {}",
                first.top.display(),
                found.top.display()
            );
        }
        mine = Some(found);
    }
    let mut caller = Caller::default();
    let named: Vec<String> = req
        .repo
        .iter()
        .filter(|r| !r.is_empty())
        .cloned()
        .chain(
            [&req.at, &req.after]
                .into_iter()
                .flatten()
                .filter_map(|a| prefix(store, a).map(|(r, _)| r.to_string())),
        )
        .collect();
    // A root written as `repo@branch` names its checkout itself.
    for name in named.iter().filter(|n| n.contains('@')) {
        if let Some(root) = store.roots.iter().find(|r| r.name == *name) {
            caller.name(&root.path);
        }
    }
    let said = mine.is_some();
    let Some(mine) = mine.or_else(|| standing.and_then(checkout_of)) else {
        return Ok(caller);
    };
    let one_repo = store.roots.iter().filter(|r| !r.lazy).count() == 1;
    let spots = match standing {
        Some(here) if !said => vec![here.to_path_buf()],
        _ => stated,
    };
    let aim = match aim_at(store, &mine, &named, &spots, &mut caller) {
        Ok(Some(aim)) => aim,
        Ok(None) => {
            anyhow::ensure!(
                !said,
                "{} is not a checkout of an indexed repo",
                mine.top.display()
            );
            return Ok(caller);
        }
        Err(roots) => {
            anyhow::ensure!(
                !said,
                "{} holds {} indexed folders ({}): pass `repo`",
                mine.top.display(),
                roots.len(),
                roots.join(", ")
            );
            caller.named.push(mine.top);
            return Ok(caller);
        }
    };
    let other = named.iter().find(|r| base_repo(r) != base_repo(&aim.repo));
    if let Some(other) = other {
        anyhow::ensure!(
            !said,
            "you name a checkout of {}, the request names {other}",
            base_repo(&aim.repo)
        );
        return Ok(caller);
    }
    anyhow::ensure!(
        caller.named.iter().all(|top| *top == mine.top),
        "the request names two checkouts: {} by its repo and {}",
        caller.named[0].display(),
        mine.top.display()
    );
    caller.named.push(mine.top.clone());
    // Where the caller only stands, a bare part name may belong to another repo: it is left to the lookup.
    let relative = req.path.as_deref().is_some_and(|p| !p.starts_with('/'));
    if !said && named.is_empty() && !relative && !one_repo {
        return Ok(caller);
    }
    let inside = |file: &str| -> Result<String> {
        let dir = real(&aim.dir).context("the checkout is gone")?;
        let under = real(Path::new(file)).and_then(|f| {
            Some(
                f.strip_prefix(&dir)
                    .ok()?
                    .to_string_lossy()
                    .replace('\\', "/"),
            )
        });
        under.with_context(|| format!("{file} is outside {}", dir.display()))
    };
    if let Some(path) = req.path.as_deref().filter(|p| p.starts_with('/')) {
        req.path = Some(inside(path)?);
    }
    for at in [&mut req.at, &mut req.after].into_iter().flatten() {
        let bare = if at.starts_with('/') {
            let (file, line) = absolute_at(at);
            format!("{}{line}", inside(file)?)
        } else {
            prefix(store, at)
                .map_or(at.as_str(), |(_, rest)| rest)
                .to_string()
        };
        *at = if aim.repo.is_empty() {
            bare
        } else {
            format!("{}:{bare}", aim.repo)
        };
    }
    if !aim.repo.is_empty() {
        req.repo = Some(aim.repo);
    }
    Ok(caller)
}

/// The root a tool that writes across a whole tree works on for `repo`, and what it may write there: the checkout
/// that `dir`, an absolute `path` or the standing directory names, when it is one of this repo's, else the root as
/// listed. A worktree added here is indexed before this returns.
pub(crate) fn tree_for(
    store: &mut Store,
    repo: &str,
    dir: Option<&str>,
    path: Option<&str>,
    standing: Option<&Path>,
) -> Result<(String, Caller)> {
    let mut req = Request {
        repo: (!repo.is_empty()).then(|| repo.to_string()),
        dir: dir.map(str::to_string),
        path: path.map(str::to_string),
        ..Default::default()
    };
    let caller = aim(store, &mut req, standing)?;
    let tree = req.repo.unwrap_or_else(|| repo.to_string());
    if store.activate(&tree) | caller.added {
        store.refresh()?;
    }
    Ok((tree, caller))
}

/// Whether the two paths are checkouts of one repository.
pub(crate) fn same_repo(a: &Path, b: &Path) -> bool {
    matches!((checkout_of(a), checkout_of(b)), (Some(a), Some(b)) if a.common == b.common)
}

/// The store of the worktree a lookup is about, with the line that says so; None to answer from `workspace`.
/// The worktree is the one an absolute target lies in, else the one `here` is in, and only of a repo `workspace`
/// already indexes. Targets naming this repo (`repo:…`) or written absolutely are rewritten to fit the new
/// store; a target or `--repo` naming another repo stays with the workspace.
pub fn answering(
    workspace: &Store,
    here: Option<&Path>,
    targets: &mut [&mut String],
    repo: &mut Option<String>,
    // A target that is just the repo's name means all of it, as `map` reads it.
    whole_repo: bool,
) -> Result<Option<(Store, String)>> {
    let absolute = targets.iter().find_map(|t| {
        let path = Path::new(t.as_str());
        path.is_absolute()
            .then(|| path.ancestors().find(|a| a.exists()).and_then(linked))
            .flatten()
    });
    let Some(worktree) = absolute.or_else(|| here.and_then(linked)) else {
        return Ok(None);
    };
    let roots: Vec<(&str, PathBuf)> = workspace
        .roots
        .iter()
        .filter(|r| !r.lazy)
        .filter_map(|r| Some((r.name.as_str(), r.path.canonicalize().ok()?)))
        .collect();
    let known = roots
        .iter()
        .find(|(_, p)| *p == worktree.main || *p == worktree.top)
        // Without a manifest the only root is the current directory, somewhere inside the worktree.
        .or_else(|| match roots.as_slice() {
            [only @ ("", path)] if path.starts_with(&worktree.top) => Some(only),
            _ => None,
        });
    let Some(&(name, _)) = known else {
        return Ok(None);
    };
    let name = if name.is_empty() {
        worktree
            .main
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    } else {
        name.to_string()
    };
    let this = |r: &str| r == name || r.split_once('@').is_some_and(|(base, _)| base == name);
    if repo.as_deref().is_some_and(|r| !this(r)) {
        return Ok(None);
    }
    let mut rewritten = Vec::new();
    for target in targets.iter() {
        let mut t = target.as_str();
        if let Some((prefix, rest)) = t.split_once(':') {
            if this(prefix) {
                t = rest;
            } else if workspace.roots.iter().any(|r| r.name == prefix) {
                return Ok(None);
            }
        }
        if Path::new(t).is_absolute() {
            let Ok(inside) = Path::new(t).strip_prefix(&worktree.top) else {
                return Ok(None);
            };
            rewritten.push(inside.to_string_lossy().into_owned());
        } else if whole_repo && t == name && !worktree.top.join(t).exists() {
            rewritten.push(String::new());
        } else {
            rewritten.push(t.to_string());
        }
    }
    let roots = resolve_roots(std::slice::from_ref(&worktree.top), None)?;
    let facts = workspace.facts_path().map(Path::to_path_buf);
    let mut store = Store::open_with(
        roots.clone(),
        Some(&worktree.gitdir.join("brickyard.db")),
        facts.clone(),
    )
    .or_else(|_| Store::open_with(roots, None, facts))?;
    store.background = workspace.background.as_ref().map(|_| Background {
        program: None,
        flags: vec!["--root".into(), worktree.top.clone().into_os_string()],
        flags_only: true,
    });
    for (target, new) in targets.iter_mut().zip(rewritten) {
        **target = new;
    }
    *repo = None;
    let head = format!("root: {} (worktree of {name})\n", worktree.top.display());
    Ok(Some((store, head)))
}
