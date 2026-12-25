//! A github.com repo as its public source archive: no git and no credential. The archive is a stranger's input:
//! only plain files and folders are written, into a folder that starts empty, and no link is ever made.

use anyhow::{Context, Result, anyhow, bail};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// Where an archive's bytes come from; tests hand in local ones.
pub type Fetch = Box<dyn Fn(&str) -> Result<Box<dyn Read>>>;

const GITHUB: &str = "https://github.com/";

/// An https URL spelled one way: lower-case scheme and host, no default port, no trailing dot or slash, and for a
/// github.com repo `https://github.com/OWNER/REPO`. `None` when it is not https. Every other `github.com` address
/// is refused, so that none is ever handed to git.
pub fn normalise(source: &str) -> Result<Option<String>> {
    let Some((scheme, rest)) = source.split_once("://") else {
        return Ok(None);
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Ok(None);
    }
    if rest.contains(|c: char| c.is_whitespace() || c.is_control()) {
        bail!("refused: not a usable https URL");
    }
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if authority.contains('@') {
        bail!("refused: a URL with credentials in it");
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, port),
        _ => (authority, ""),
    };
    let port = match port {
        "" => 443,
        p if p.bytes().all(|b| b.is_ascii_digit()) => {
            p.parse::<u16>().context("refused: not a usable port")?
        }
        _ => bail!("refused: not a usable port"),
    };
    let host = host.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    // Anything else (a percent escape, another alphabet's dot, a backslash) may be read as another host by
    // what connects.
    let named = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b));
    let numbered = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .is_some_and(|h| {
            h.bytes()
                .all(|b| b.is_ascii_hexdigit() || b":.".contains(&b))
        });
    if host.is_empty() || host.starts_with('-') || !(named || numbered) {
        bail!("refused: not a usable host in the URL");
    }
    let tail = tail.trim_end_matches('/');
    if host != "github.com" && !host.ends_with(".github.com") {
        let port = if port == 443 {
            String::new()
        } else {
            format!(":{port}")
        };
        return Ok(Some(format!("https://{host}{port}{tail}")));
    }
    let name = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    };
    let path = tail.strip_prefix('/').unwrap_or_default();
    let path = path.strip_suffix(".git").unwrap_or(path);
    match path.split_once('/') {
        Some((owner, repo))
            if port == 443
                && ["github.com", "www.github.com"].contains(&host)
                && name(owner)
                && name(repo) =>
        {
            Ok(Some(format!("{GITHUB}{owner}/{repo}")))
        }
        _ => bail!("refused: give a github.com repo as https://github.com/OWNER/REPO"),
    }
}

pub fn is_github(normalised: &str) -> bool {
    normalised.starts_with(GITHUB)
}

/// The archive address of a github.com repo URL; `None` for any other host.
pub fn url(source: &str) -> Result<Option<String>> {
    Ok(normalise(source)?.and_then(|u| {
        u.strip_prefix(GITHUB)
            .map(|repo| format!("https://codeload.github.com/{repo}/tar.gz/HEAD"))
    }))
}

/// GET over https, with the proxy the environment names and nothing that identifies the user.
pub fn https(url: &str) -> Result<Box<dyn Read>> {
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .build()
        .new_agent();
    let response = agent
        .get(url)
        .call()
        .with_context(|| format!("download {url}"))?;
    Ok(Box::new(response.into_body().into_reader()))
}

/// What an archive may take on the disk it is unpacked to.
#[derive(Clone, Copy)]
pub struct Limit {
    pub bytes: u64,
    pub entries: u64,
}

impl Limit {
    /// Half of what is free where `dir` is: the other half is left for the index of those files.
    pub fn of_free_space(dir: &Path) -> Result<Limit> {
        let disk =
            rustix::fs::statvfs(dir).with_context(|| format!("statvfs {}", dir.display()))?;
        Ok(Limit {
            bytes: disk.f_bavail.saturating_mul(disk.f_frsize) / 2,
            // Some filesystems make inodes on demand and report none.
            entries: if disk.f_files == 0 {
                u64::MAX
            } else {
                disk.f_favail / 2
            },
        })
    }
}

/// Stops a decompression bomb: every unpacked byte, headers too, counts.
struct Capped<R> {
    inner: R,
    read: u64,
    cap: u64,
}

/// Reads `inner` up to `cap` bytes, a share of `Limit::of_free_space`, and fails beyond.
pub(crate) fn capped<R: Read>(inner: R, cap: u64) -> impl Read {
    Capped {
        inner,
        read: 0,
        cap,
    }
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        if self.read > self.cap {
            return Err(io::Error::other(format!(
                "refused: more than {} bytes, half the free disk space",
                self.cap
            )));
        }
        Ok(n)
    }
}

/// The longest record of names an archive may put before an entry: a path and a link target, each within the
/// longest path that can be created (`PATH_MAX`, 4096 bytes on Linux), and a tar block for the rest.
const HEADER_RECORD: u64 = 2 * 4096 + 512;

pub struct Unpacked {
    pub commit: String,
    /// Links that stay inside the repo: left out, as the index would not follow them.
    pub symlinks: usize,
}

/// The `comment` record of a pax header, where `git archive` writes the commit id.
fn commit_id(records: &[u8]) -> Option<String> {
    std::str::from_utf8(records)
        .ok()?
        .lines()
        .find_map(|l| l.split_once(' ')?.1.strip_prefix("comment="))
        .filter(|c| matches!(c.len(), 40 | 64) && c.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_string)
}

/// The `key=value` records of a per-file pax header, each led by its own length.
fn records(mut data: &[u8]) -> Result<Vec<(&[u8], &[u8])>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let record = || {
            let space = data.iter().position(|&b| b == b' ')?;
            let len: usize = std::str::from_utf8(&data[..space]).ok()?.parse().ok()?;
            let body = data.get(space + 1..len)?.strip_suffix(b"\n")?;
            let eq = body.iter().position(|&b| b == b'=')?;
            Some((&body[..eq], &body[eq + 1..], len))
        };
        let (key, value, len) =
            record().context("refused: a malformed header record in the archive")?;
        out.push((key, value));
        data = &data[len..];
    }
    Ok(out)
}

/// `path` as plain components: nothing absolute, no `..`, nothing that would pass for a repository.
fn plain(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Normal(n) if !n.eq_ignore_ascii_case(".git") => out.push(n),
            Component::CurDir => {}
            _ => bail!("refused: unsafe path {:?} in the archive", path),
        }
    }
    Ok(out)
}

/// Where a link at `at` points, without touching the disk; a link that leaves the folder is refused.
fn resolve(at: &Path, to: &Path) -> Result<PathBuf> {
    let mut out = at.parent().map(Path::to_path_buf).unwrap_or_default();
    for c in to.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            Component::ParentDir if out.pop() => {}
            _ => bail!("refused: link {:?} -> {:?} leaves the repo folder", at, to),
        }
    }
    Ok(out)
}

/// Unpack a `.tar.gz` made by `git archive` into the empty folder `dest`, without its top folder. `None` when
/// its commit is `have`: the id comes first, so nothing else is read. On an error `dest` holds a partial tree.
pub fn unpack(
    body: impl Read,
    dest: &Path,
    have: Option<&str>,
    limit: Limit,
) -> Result<Option<Unpacked>> {
    let mut tar = tar::Archive::new(Capped {
        inner: flate2::read::GzDecoder::new(body),
        read: 0,
        cap: limit.bytes,
    });
    let mut commit = None;
    let mut links = Vec::new();
    let mut entries = 0u64;
    // What a header record said about the entry that follows it.
    let (mut long_path, mut long_link) = (None::<PathBuf>, None::<PathBuf>);
    let os = |bytes: &[u8]| {
        let bytes = bytes.split(|&b| b == 0).next().unwrap_or_default();
        PathBuf::from(OsStr::from_bytes(bytes))
    };
    // tar's own message hides the cause, which is what says why it was refused.
    let cause = |e: io::Error| match e.get_ref().and_then(|c| c.source()) {
        Some(c) => anyhow!("{c}"),
        None => anyhow!("{e}"),
    };
    // Raw: `tar` would otherwise read a header record of any size into memory on its own.
    for entry in tar.entries()?.raw(true) {
        let mut entry = entry.map_err(cause).context("read the archive")?;
        let kind = entry.header().entry_type();
        let global = kind.is_pax_global_extensions();
        if global
            || kind.is_pax_local_extensions()
            || kind.is_gnu_longname()
            || kind.is_gnu_longlink()
        {
            let size = entry.size();
            if size > HEADER_RECORD {
                bail!(
                    "refused: a header record of {size} bytes in the archive, over {HEADER_RECORD}"
                );
            }
            let mut data = Vec::new();
            entry.read_to_end(&mut data).map_err(cause)?;
            if global {
                commit = commit_id(&data);
                if commit.is_some() && commit.as_deref() == have {
                    return Ok(None);
                }
            } else if kind.is_gnu_longname() {
                long_path = Some(os(&data));
            } else if kind.is_gnu_longlink() {
                long_link = Some(os(&data));
            } else {
                for (key, value) in records(&data)? {
                    match key {
                        b"path" => long_path = Some(os(value)),
                        b"linkpath" => long_link = Some(os(value)),
                        // Read raw, the next header would be looked for in the wrong place.
                        b"size" => bail!("refused: a file too large for its tar header"),
                        _ => {}
                    }
                }
            }
            continue;
        }
        if commit.is_none() {
            break;
        }
        entries += 1;
        if entries > limit.entries {
            bail!(
                "refused: more than {} entries, half the free inodes of the disk",
                limit.entries
            );
        }
        let named = match long_path.take() {
            Some(p) => p,
            None => entry.path()?.into_owned(),
        };
        let link = long_link.take();
        let full = plain(&named)?;
        // GitHub puts everything under `repo-<commit>/`.
        let rel: PathBuf = full.components().skip(1).collect();
        if rel.as_os_str().is_empty() {
            continue;
        }
        let at = dest.join(&rel);
        if kind.is_dir() {
            std::fs::create_dir_all(&at)?;
        } else if kind.is_file() || kind.is_contiguous() {
            std::fs::create_dir_all(at.parent().unwrap_or(dest))?;
            // A new file takes no mode from the archive, so nothing arrives executable.
            let mut file = File::create(&at).with_context(|| format!("write {}", at.display()))?;
            io::copy(&mut entry, &mut file).map_err(cause)?;
        } else if kind.is_symlink() {
            let to = match link {
                Some(to) => to,
                None => entry
                    .link_name()?
                    .context("a link without a target")?
                    .into_owned(),
            };
            links.push((rel.clone(), resolve(&rel, &to)?));
        } else {
            bail!("refused: {:?} is a {kind:?} entry", full);
        }
    }
    let commit =
        commit.context("the archive carries no commit id, so nothing says what it holds")?;
    let mut symlinks = 0;
    for (at, to) in links {
        let licence = at
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(crate::references::is_licence_file);
        if !licence {
            symlinks += 1;
            continue;
        }
        // A linked licence file becomes a copy of its target; empty, so `unknown`, when that is no file.
        let at = dest.join(at);
        std::fs::create_dir_all(at.parent().unwrap_or(dest))?;
        if std::fs::copy(dest.join(to), &at).is_err() {
            File::create(&at)?;
        }
    }
    Ok(Some(Unpacked { commit, symlinks }))
}
