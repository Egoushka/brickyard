//! `brickyard doctor`: one paste-able markdown report for a bug report. Prints to stdout and sends nothing anywhere.
//! Every line goes through [`Redactor`] first: home path, secrets, credentials in URLs, private addresses and host names.

use crate::{indexed, languages, parse, store};
use rusqlite::{Connection, OpenFlags};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

/// Removes what must not appear in a pasted report.
pub struct Redactor {
    home: String,
    literal: Vec<String>,
}

const TOKEN_PREFIXES: [&str; 11] = [
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "sk-",
    "xoxb-",
    "xoxp-",
    "AKIA",
];
const PRIVATE_SUFFIXES: [&str; 8] = [
    ".lab",
    ".ts.net",
    ".local",
    ".lan",
    ".internal",
    ".home.arpa",
    ".corp",
    ".intranet",
];
const MIN_AFTER_PREFIX: usize = 8;
/// A secret-shaped run: long, unbroken, token characters only.
const LONG_RUN: usize = 32;

fn secret_name(k: &str) -> bool {
    let k = k.to_uppercase();
    [
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "PRIVATE",
    ]
    .iter()
    .any(|w| k.contains(w))
        || k.split('_').any(|p| matches!(p, "KEY" | "PAT" | "AUTH"))
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn is_run(c: char) -> bool {
    is_word(c) || matches!(c, '+' | '/' | '=')
}

/// Replace every maximal run of chars matching `in_run` for which `hit(run)` is true.
fn replace_runs(
    s: &str,
    in_run: fn(char) -> bool,
    hit: impl Fn(&str) -> bool,
    with: &str,
) -> String {
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if !run.is_empty() {
            if hit(run) {
                out.push_str(with);
            } else {
                out.push_str(run);
            }
            run.clear();
        }
    };
    for c in s.chars() {
        if in_run(c) {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

fn private_ip(w: &str) -> bool {
    let p: Vec<u32> = w.split('.').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 4 || w.split('.').count() != 4 || p.iter().any(|&x| x > 255) {
        return false;
    }
    match (p[0], p[1]) {
        (10, _) | (192, 168) | (169, 254) => true,
        (172, b) => (16..=31).contains(&b),
        (100, b) => (64..=127).contains(&b),
        _ => false,
    }
}

fn private_host(w: &str) -> bool {
    let w = w.to_ascii_lowercase();
    PRIVATE_SUFFIXES
        .iter()
        .any(|s| w.len() > s.len() && w.ends_with(s))
}

impl Redactor {
    pub fn new(home: Option<&str>, environ: &[(String, String)], extra: &[String]) -> Redactor {
        let mut literal: Vec<String> = environ
            .iter()
            .filter(|(k, v)| !v.is_empty() && secret_name(k))
            .map(|(_, v)| v.clone())
            .collect();
        literal.extend(extra.iter().filter(|v| !v.is_empty()).cloned());
        literal.sort_by_key(|v| std::cmp::Reverse(v.len()));
        Redactor {
            home: home.unwrap_or("").trim_end_matches('/').to_string(),
            literal,
        }
    }

    pub fn redact(&self, s: &str) -> String {
        let mut s = s.to_string();
        if !self.home.is_empty() && self.home != "/" {
            s = s.replace(&self.home, "~");
        }
        for v in &self.literal {
            s = s.replace(v.as_str(), "<redacted>");
        }
        s = pem(&s);
        s = url_credentials(&s);
        s = bearer(&s);
        s = replace_runs(&s, is_word, known_token, "<redacted>");
        s = replace_runs(&s, is_run, long_run, "<redacted>");
        s = replace_runs(
            &s,
            |c| c.is_ascii_digit() || c == '.',
            private_ip,
            "<private-address>",
        );
        s = replace_runs(
            &s,
            |c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'),
            private_host,
            "<private-host>",
        );
        s
    }
}

fn known_token(run: &str) -> bool {
    TOKEN_PREFIXES.iter().any(|p| {
        run.match_indices(p).any(|(i, _)| {
            let boundary = i == 0 || !run.as_bytes()[i - 1].is_ascii_alphanumeric();
            boundary && run.len() >= i + p.len() + MIN_AFTER_PREFIX
        })
    })
}

fn long_run(run: &str) -> bool {
    if run.len() < LONG_RUN {
        return false;
    }
    if !run.contains('/') {
        return true;
    }
    // Slashes join path pieces as well as base64 characters. One long piece mixing digits and letters is a secret;
    // otherwise a run that does not start like a path must show the mix a random secret has.
    let long_piece = run.split('/').any(|p| {
        p.len() >= LONG_RUN
            && p.chars().any(|c| c.is_ascii_digit())
            && p.chars().any(|c| c.is_ascii_alphabetic())
    });
    long_piece
        || (!run.starts_with('/')
            && run.chars().any(|c| c.is_ascii_digit())
            && run.chars().any(|c| c.is_ascii_uppercase())
            && run.chars().any(|c| c.is_ascii_lowercase()))
}

fn pem(s: &str) -> String {
    match s.find("-----BEGIN ") {
        Some(i) => format!("{}<redacted>", &s[..i]),
        None => s.to_string(),
    }
}

/// `scheme://user:pass@host` becomes `scheme://<redacted>@host`.
fn url_credentials(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c.is_whitespace())
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) => {
                out.push_str("<redacted>");
                rest = &tail[at..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

/// `Bearer abcdefgh...`, `Basic ...`, `token ...`: the credential after the scheme word.
fn bearer(s: &str) -> String {
    let mut out = String::new();
    let mut words = s.split_inclusive(char::is_whitespace).peekable();
    while let Some(w) = words.next() {
        out.push_str(w);
        let scheme = w.trim_end().to_ascii_lowercase();
        if matches!(scheme.as_str(), "bearer" | "basic" | "token")
            && w.ends_with(' ')
            && let Some(next) = words.peek()
        {
            let cred = next.trim_end();
            if cred.len() >= MIN_AFTER_PREFIX
                && cred.chars().all(|c| is_run(c) || matches!(c, '.' | '~'))
            {
                out.push_str("<redacted>");
                out.push_str(&next[cred.len()..]);
                words.next();
            }
        }
    }
    out
}

fn hostname() -> Option<String> {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty() && h != "localhost")
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|h| !h.is_empty()))
}

fn check_fts5() -> Check {
    let r = Connection::open_in_memory().and_then(|c| {
        c.execute_batch("CREATE VIRTUAL TABLE t USING fts5(x); INSERT INTO t VALUES('probe');")?;
        c.query_row("SELECT count(*) FROM t WHERE t MATCH 'probe'", [], |r| {
            r.get::<_, i64>(0)
        })
    });
    match r {
        Ok(1) => Check {
            name: "sqlite fts5",
            ok: true,
            detail: format!("sqlite {} answers a full-text query", rusqlite::version()),
        },
        Ok(n) => Check {
            name: "sqlite fts5",
            ok: false,
            detail: format!("probe query matched {n} rows, expected 1"),
        },
        Err(e) => Check {
            name: "sqlite fts5",
            ok: false,
            detail: e.to_string(),
        },
    }
}

fn check_grammars() -> Check {
    let bad: Vec<&str> = parse::Lang::ALL
        .iter()
        .filter(|l| !l.grammar_loads())
        .map(|l| l.name())
        .collect();
    let smoke = parse::parse(parse::Lang::Rust, b"fn probe() {}\n").len();
    if !bad.is_empty() {
        Check {
            name: "tree-sitter grammars",
            ok: false,
            detail: format!("failed to load: {}", bad.join(", ")),
        }
    } else if smoke == 0 {
        Check {
            name: "tree-sitter grammars",
            ok: false,
            detail: "loaded, but a probe file produced no parts".into(),
        }
    } else {
        Check {
            name: "tree-sitter grammars",
            ok: true,
            detail: format!("{} grammars load and parse", parse::Lang::ALL.len()),
        }
    }
}

fn check_languages() -> Check {
    let (source, problems) = languages::source();
    let all = languages::statuses();
    let mut bad = problems.to_vec();
    bad.extend(
        all.iter()
            .filter_map(|s| Some(format!("{}: {}", s.name, s.problem.as_ref()?))),
    );
    let ready: Vec<&str> = all.iter().filter(|s| s.ready).map(|s| s.name).collect();
    Check {
        name: "added languages",
        ok: bad.is_empty(),
        detail: if bad.is_empty() {
            format!(
                "{} of {} fetched and tried on their samples{}{}; configuration: {}",
                ready.len(),
                all.len(),
                if ready.is_empty() { "" } else { ": " },
                ready.join(", "),
                source.map_or("none".into(), |p| p.display().to_string())
            )
        } else {
            bad.join("; ")
        },
    }
}

fn check_root(root: &Path) -> Check {
    let r = root
        .canonicalize()
        .and_then(|p| std::fs::read_dir(&p).map(|_| p));
    match r {
        Ok(p) => Check {
            name: "repo root",
            ok: true,
            detail: format!("{} is readable", p.display()),
        },
        Err(e) => Check {
            name: "repo root",
            ok: false,
            detail: format!("{}: {e}", root.display()),
        },
    }
}

fn check_store(root: &Path, db: Option<&Path>) -> Check {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    // With no place for the index, say so; the default would be a folder made in the current one.
    if db.is_none()
        && let Err(e) = store::require_state_home()
    {
        return Check {
            name: "index location",
            ok: false,
            detail: e.to_string(),
        };
    }
    let db = db
        .map(Path::to_path_buf)
        .unwrap_or_else(|| store::default_db(&root));
    let dir = db.parent().map(Path::to_path_buf).unwrap_or_default();
    let writable = std::fs::create_dir_all(&dir).and_then(|()| {
        let probe = dir.join(format!(".doctor-{}", std::process::id()));
        std::fs::write(&probe, b"")?;
        std::fs::remove_file(&probe)
    });
    if let Err(e) = writable {
        return Check {
            name: "index location",
            ok: false,
            detail: format!("{} is not writable: {e}", dir.display()),
        };
    }
    if !db.exists() {
        return Check {
            name: "index location",
            ok: true,
            detail: format!(
                "{} is writable; no index yet, the first command builds it",
                dir.display()
            ),
        };
    }
    let counts = Connection::open(&db).and_then(|c| {
        let files = c.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))?;
        let parts = c.query_row("SELECT count(*) FROM parts", [], |r| r.get::<_, i64>(0))?;
        Ok((files, parts))
    });
    match counts {
        Ok((f, p)) => Check {
            name: "index location",
            ok: true,
            detail: format!("{} holds {f} files and {p} parts", db.display()),
        },
        Err(e) => Check {
            name: "index location",
            ok: false,
            detail: format!("{} cannot be read as an index: {e}", db.display()),
        },
    }
}

/// The database that is never rebuilt: read only, and not made by asking.
fn check_facts(root: &Path, db: Option<&Path>, facts: Option<&Path>) -> Check {
    let path = facts.map(Path::to_path_buf).unwrap_or_else(|| {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        crate::facts::beside_index(
            &db.map(Path::to_path_buf)
                .unwrap_or_else(|| store::default_db(&root)),
        )
    });
    let check = |ok, detail| Check {
        name: "facts",
        ok,
        detail,
    };
    if !path.exists() {
        return check(true, format!("none yet at {}", path.display()));
    }
    let read = || -> anyhow::Result<String> {
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        crate::facts::summary(&conn, &path)
    };
    match read() {
        Ok(line) => check(true, line),
        Err(e) => check(false, format!("{} cannot be read: {e:#}", path.display())),
    }
}

fn set(v: bool) -> &'static str {
    if v { "set" } else { "unset" }
}

/// What the commands run here would read. Counts only: a pasted report names no repo.
fn check_indexed(roots: &[PathBuf], manifest: Option<&Path>) -> Check {
    let found = store::resolve_roots(roots, manifest);
    let (ok, detail) = match found {
        Err(e) => (false, format!("cannot say what to index: {e:#}")),
        Ok(found) => {
            let n = found.iter().filter(|r| !r.lazy).count();
            let s = if n == 1 { "" } else { "s" };
            let named = !roots.is_empty() || manifest.is_some();
            let detail = match indexed::takeover(named, &found) {
                Some(t) if t.includes_here => format!(
                    "{n} repo{s} from a repos.toml above this folder, this repo among them; `--root .` reads this one only"
                ),
                Some(_) => format!(
                    "{n} repo{s} from a repos.toml above this folder, this repo NOT among them; `--root .` reads this one"
                ),
                None if n == 1 => "one folder".to_string(),
                None => format!("{n} repos"),
            };
            (true, detail)
        }
    };
    Check {
        name: "indexed",
        ok,
        detail,
    }
}

/// Build the report. Returns the markdown and whether every check passed.
pub fn report(
    roots: &[PathBuf],
    db: Option<&Path>,
    facts: Option<&Path>,
    manifest: Option<&Path>,
) -> (String, bool) {
    let root = roots.first().map_or(Path::new("."), PathBuf::as_path);
    // The index the other commands would open here, not the one of the current folder alone.
    let store_file = db.map(Path::to_path_buf).or_else(|| {
        // None with no place for the index, so `check_store` says that.
        store::require_state_home().ok()?;
        let found = store::resolve_roots(roots, manifest).ok()?;
        Some(store::default_db_roots(&found))
    });
    let environ: Vec<(String, String)> = std::env::vars().collect();
    let home = std::env::var("HOME").ok();
    let redactor = Redactor::new(
        home.as_deref(),
        &environ,
        &hostname().into_iter().collect::<Vec<_>>(),
    );

    let checks = [
        check_fts5(),
        check_grammars(),
        check_languages(),
        check_root(root),
        check_indexed(roots, manifest),
        check_store(root, store_file.as_deref()),
        check_facts(root, db, facts),
    ];
    let mut md = String::new();
    let _ = writeln!(md, "## Tool");
    let _ = writeln!(md, "- name: brickyard");
    let _ = writeln!(md, "- version: {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(md, "- commit: {}", env!("BRICKYARD_BUILD_COMMIT"));
    let _ = writeln!(md, "\n## Platform");
    let _ = writeln!(md, "- os: {}", std::env::consts::OS);
    let _ = writeln!(md, "- arch: {}", std::env::consts::ARCH);
    let _ = writeln!(
        md,
        "- runtime: {}; sqlite {}",
        env!("BRICKYARD_BUILD_RUSTC"),
        rusqlite::version()
    );
    let _ = writeln!(md, "\n## Configuration");
    let _ = writeln!(md, "- HOME: {}", set(home.is_some()));
    let _ = writeln!(
        md,
        "- XDG_STATE_HOME: {}",
        set(std::env::var_os("XDG_STATE_HOME").is_some())
    );
    let _ = writeln!(md, "- --db: {}", set(db.is_some()));
    let _ = writeln!(md, "\n## Checks");
    for c in &checks {
        let _ = writeln!(
            md,
            "- {}: {}: {}",
            c.name,
            if c.ok { "ok" } else { "fail" },
            c.detail
        );
    }
    let ok = checks.iter().all(|c| c.ok);
    (redactor.redact(&md), ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> Redactor {
        Redactor::new(
            Some("/home/alice"),
            &[("API_TOKEN".into(), "hunter2hunter2".into())],
            &["myhost".into()],
        )
    }

    #[test]
    fn home_becomes_tilde() {
        assert_eq!(r().redact("/home/alice/.local/state"), "~/.local/state");
    }

    #[test]
    fn secret_env_values_and_hostname_go() {
        let out = r().redact("x hunter2hunter2 on myhost");
        assert!(!out.contains("hunter2") && !out.contains("myhost"), "{out}");
    }

    #[test]
    fn token_shapes_go() {
        for t in [
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "github_pat_11ABCDEFG0abcdefghijkl",
            "sk-abcdefghijklmnop",
            "AKIAABCDEFGHIJKLMNOP",
            "0123456789abcdef0123456789abcdef0123",
        ] {
            let out = r().redact(&format!("at /var/{t}/x and {t}"));
            assert!(
                out.matches("<redacted>").count() >= 1 && !out.contains(&t[t.len() - 8..]),
                "{t} -> {out}"
            );
        }
    }

    #[test]
    fn bearer_credentials_go() {
        let out = r().redact("Authorization: Bearer abcdef.ghijkl-mnop done");
        assert_eq!(out, "Authorization: Bearer <redacted> done");
    }

    #[test]
    fn url_credentials_go_but_the_host_stays() {
        let out = r().redact("fetch https://user:pw@example.com/a and https://example.org/b@c");
        assert!(
            !out.contains("pw")
                && out.contains("example.com")
                && out.contains("https://example.org/b@c"),
            "{out}"
        );
    }

    #[test]
    fn private_addresses_and_hosts_go_public_stay() {
        let out = r().redact("100.64.0.4 10.1.2.3 192.168.0.9 172.20.0.1 8.8.8.8 box.lab node.tail1.ts.net github.com");
        assert!(
            out.contains("8.8.8.8") && out.contains("github.com"),
            "{out}"
        );
        for gone in [
            "100.64.0.4",
            "10.1.2.3",
            "192.168.0.9",
            "172.20.0.1",
            "box.lab",
            "ts.net",
        ] {
            assert!(!out.contains(gone), "{gone} in {out}");
        }
    }

    #[test]
    fn plain_paths_and_words_survive() {
        let s = "/usr/local/lib/some/very/long/path/that/keeps/going/and/going/forever/ok brickyard 0.1.0";
        assert_eq!(r().redact(s), s);
    }

    #[test]
    fn pem_goes() {
        let out = r().redact("k -----BEGIN PRIVATE KEY-----\nMIIabc\n-----END PRIVATE KEY-----");
        assert!(!out.contains("MIIabc"), "{out}");
    }
}
