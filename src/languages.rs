//! Languages added by configuration: an entry names the files, a WebAssembly grammar pinned by its SHA-256 and a
//! tree-sitter query for its parts, calls and imports. A grammar runs inside a WebAssembly sandbox, so a new
//! language needs neither a new brickyard nor trust in someone's native library.

use crate::archive::capped;
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tree_sitter::{Language, Parser, Query, Tree, WasmStore, wasmtime};

/// Languages that work once their grammar is fetched.
const CATALOGUE: &str = include_str!("languages.toml");
pub const CONFIG_NAME: &str = "brickyard-languages.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    #[serde(default)]
    extensions: Vec<String>,
    /// Whole file names, for files without an extension.
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    comments: Vec<String>,
    grammar: Option<Grammar>,
    query: Option<String>,
    sample: Option<Sample>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grammar {
    /// What the grammar's `tree_sitter_*` function is called; the language's name when left out.
    symbol: Option<String>,
    sha256: String,
    /// An https address of the `.wasm` file or of a `.tgz` that holds it as `member`.
    url: Option<String>,
    member: Option<String>,
    /// A file next to the configuration, instead of a download.
    path: Option<PathBuf>,
}

/// Code in the language and what must come out of it: the proof that query and grammar fit each other.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    code: String,
    /// `kind qualified.name`, in source order.
    parts: Vec<String>,
    #[serde(default)]
    calls: Vec<String>,
    #[serde(default)]
    imports: Vec<String>,
}

/// One configured language. Lives as long as the process, so `parse::Lang` stays a small copyable value.
pub struct Def {
    pub name: &'static str,
    pub comments: Vec<String>,
    extensions: Vec<String>,
    files: Vec<String>,
    grammar: Grammar,
    query: String,
    sample: Sample,
    /// Changes when anything that shapes the parts does; files parsed under another revision are parsed again.
    pub revision: String,
    wasm: PathBuf,
}

impl std::fmt::Debug for Def {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

impl PartialEq for Def {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for Def {}

#[derive(Default)]
struct Registry {
    defs: Vec<&'static Def>,
    extensions: HashMap<String, crate::parse::Lang>,
    files: HashMap<String, crate::parse::Lang>,
    source: Option<PathBuf>,
    /// What was left out of the configuration, and why.
    problems: Vec<String>,
}

static CONFIG: OnceLock<Option<PathBuf>> = OnceLock::new();
static REGISTRY: OnceLock<Registry> = OnceLock::new();

/// Name the configuration before the first file is looked at. A later call changes nothing.
pub fn configure(path: Option<PathBuf>) {
    let _ = CONFIG.set(path);
}

/// The configuration in use: `$BRICKYARD_LANGUAGES`, the file beside a manifest the user named, or the user's own.
/// A manifest found on the way up from the current directory does not count: it can belong to a cloned repo, whose
/// author would then choose the grammars that run here.
pub fn config_path(manifest: Option<&Path>) -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("BRICKYARD_LANGUAGES").filter(|v| !v.is_empty()) {
        return Some(named.into());
    }
    let beside = manifest
        .and_then(Path::parent)
        .map(|dir| dir.join(CONFIG_NAME));
    let own = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))
        .map(|dir| dir.join("brickyard/languages.toml"));
    beside.into_iter().chain(own).find(|p| p.is_file())
}

/// Where fetched grammars live, each under its own hash.
fn grammar_dir() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."));
    state.join("brickyard/grammars")
}

fn registry() -> &'static Registry {
    REGISTRY.get_or_init(|| {
        let source = CONFIG.get_or_init(|| config_path(None)).clone();
        let mut r = load(source.as_deref());
        for problem in &r.problems {
            eprintln!("brickyard: left out: {problem}");
        }
        r.source = source;
        r
    })
}

/// The entries of a configuration, each read on its own: a bad one costs only itself.
fn entries(text: &str, problems: &mut Vec<String>) -> Vec<Entry> {
    let table: toml::Table = match toml::from_str(text) {
        Ok(table) => table,
        Err(e) => {
            problems.push(format!("the whole file: {e}"));
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for (key, value) in table {
        let toml::Value::Array(rows) = value else {
            problems.push(format!("{key}: only [[language]] entries belong here"));
            continue;
        };
        if key != "language" {
            problems.push(format!("[[{key}]]: only [[language]] entries belong here"));
            continue;
        }
        for (i, row) in rows.into_iter().enumerate() {
            let name = match row.get("name").and_then(|n| n.as_str()) {
                Some(name) => name.to_string(),
                None => format!("number {}", i + 1),
            };
            match row.try_into() {
                Ok(entry) => out.push(entry),
                Err(e) => problems.push(format!("language {name}: {e}")),
            }
        }
    }
    out
}

fn load(config: Option<&Path>) -> Registry {
    let mut r = Registry::default();
    let mut own = Vec::new();
    if let Some(path) = config {
        let mut problems = Vec::new();
        let dir = path.parent().unwrap_or(Path::new(""));
        match std::fs::read_to_string(path) {
            Ok(text) => {
                for entry in entries(&text, &mut problems) {
                    let name = entry.name.clone();
                    match prepare(entry, dir) {
                        Ok(ready) => own.push(ready),
                        Err(e) => problems.push(format!("language {name}: {e:#}")),
                    }
                }
            }
            Err(e) => problems.push(e.to_string()),
        }
        r.problems = problems
            .into_iter()
            .map(|p| format!("{}: {p}", path.display()))
            .collect();
    }
    for entry in entries(CATALOGUE, &mut r.problems) {
        // The user's entry replaces the catalogue's.
        if own.iter().any(|o| o.name() == entry.name) {
            continue;
        }
        let name = entry.name.clone();
        if let Err(e) = prepare(entry, Path::new("")).and_then(|ready| add(&mut r, ready)) {
            r.problems
                .push(format!("catalogue, language {name}: {e:#}"));
        }
    }
    for ready in own {
        let name = ready.name();
        if let Err(e) = add(&mut r, ready) {
            r.problems.push(format!("language {name}: {e:#}"));
        }
    }
    r
}

/// An entry that is right by itself; it can still clash with another.
struct Ready {
    lang: crate::parse::Lang,
    extensions: Vec<String>,
    files: Vec<String>,
}

impl Ready {
    fn name(&self) -> &'static str {
        self.lang.name()
    }
}

fn prepare(entry: Entry, dir: &Path) -> Result<Ready> {
    use crate::parse::Lang;
    let (extensions, files) = (entry.extensions.clone(), entry.files.clone());
    ensure!(
        !extensions.is_empty() || !files.is_empty(),
        "names no extensions and no files"
    );
    for ext in &extensions {
        ensure!(
            !ext.contains(['.', '/']),
            "extension {ext:?} must be written without a dot"
        );
        ensure!(
            Lang::built_in_for(ext).is_none(),
            "extension {ext} belongs to a built-in language"
        );
    }
    let lang = match (Lang::built_in(&entry.name), entry.grammar) {
        (Some(lang), None) => {
            ensure!(
                entry.query.is_none() && entry.sample.is_none(),
                "is built in: an entry can only add extensions and files to it"
            );
            lang
        }
        (Some(_), Some(_)) => bail!("is built in: it cannot get another grammar"),
        (None, None) => bail!("needs a grammar"),
        (None, Some(grammar)) => {
            ensure!(
                grammar.sha256.len() == 64 && grammar.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
                "sha256 is not 64 hex digits"
            );
            let query = entry.query.context("needs a query")?;
            let sample = entry.sample.context("needs a sample")?;
            let wasm = match &grammar.path {
                Some(p) => dir.join(p),
                None => grammar_dir().join(format!("{}.wasm", grammar.sha256.to_lowercase())),
            };
            let mut revision = blake3::Hasher::new();
            let symbol = grammar.symbol.as_ref().unwrap_or(&entry.name);
            for field in [&entry.name, &grammar.sha256, &query, symbol]
                .into_iter()
                .chain(&entry.comments)
            {
                revision.update(field.as_bytes()).update(b"\0");
            }
            Lang::Added(Box::leak(Box::new(Def {
                name: Box::leak(entry.name.into_boxed_str()),
                comments: entry.comments,
                extensions: extensions.clone(),
                files: files.clone(),
                grammar,
                query,
                sample,
                revision: revision.finalize().to_hex()[..16].to_string(),
                wasm,
            })))
        }
    };
    Ok(Ready {
        lang,
        extensions,
        files,
    })
}

/// Takes an entry in whole or not at all.
fn add(r: &mut Registry, entry: Ready) -> Result<()> {
    let lang = entry.lang;
    if let crate::parse::Lang::Added(def) = lang {
        ensure!(
            !r.defs.iter().any(|d| d.name == def.name),
            "is defined twice"
        );
        // Without its grammar a language is text, like any file no entry names.
        if !def.wasm.is_file() {
            r.defs.push(def);
            return Ok(());
        }
    }
    let taken = |held: &HashMap<String, crate::parse::Lang>, name: &str| {
        held.get(name).copied().filter(|other| *other != lang)
    };
    for ext in &entry.extensions {
        if let Some(other) = taken(&r.extensions, ext) {
            bail!("extension {ext} is already {}", other.name());
        }
    }
    for file in &entry.files {
        if let Some(other) = taken(&r.files, file) {
            bail!("file {file} is already {}", other.name());
        }
    }
    if let crate::parse::Lang::Added(def) = lang {
        r.defs.push(def);
    }
    let with_lang = |names: Vec<String>| names.into_iter().map(move |n| (n, lang));
    r.extensions.extend(with_lang(entry.extensions));
    r.files.extend(with_lang(entry.files));
    Ok(())
}

/// The added language of a path, or the built-in one its name was given to.
pub(crate) fn of(path: &str) -> Option<crate::parse::Lang> {
    let r = registry();
    let leaf = path.rsplit(['/', '\\']).next().unwrap_or(path);
    r.files.get(leaf).copied().or_else(|| {
        let ext = leaf.rsplit_once('.')?.1;
        r.extensions.get(ext).copied()
    })
}

struct Loaded {
    language: Language,
    query: Arc<Query>,
}

/// One sandbox for the process: compiling a grammar costs far more than parsing a file with it.
#[derive(Default)]
struct Sandbox {
    parser: Option<Parser>,
    loaded: HashMap<&'static str, std::result::Result<Loaded, String>>,
}

static SANDBOX: OnceLock<Mutex<Sandbox>> = OnceLock::new();

/// The grammar's bytes when they are the ones the entry pins.
fn pinned(def: &Def) -> Result<Vec<u8>> {
    let bytes = std::fs::read(&def.wasm).with_context(|| format!("read {}", def.wasm.display()))?;
    check_hash(Sha256::new_with_prefix(&bytes), &def.grammar.sha256)?;
    Ok(bytes)
}

fn check_hash(content: Sha256, expected: &str) -> Result<()> {
    let found: String = content
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ensure!(
        found.eq_ignore_ascii_case(expected),
        "the grammar's sha256 is {found}, the entry pins {expected}"
    );
    Ok(())
}

fn load_grammar(def: &'static Def, parser: &mut Parser) -> Result<Loaded> {
    let bytes = pinned(def)?;
    let mut store = match parser.take_wasm_store() {
        Some(store) => store,
        None => WasmStore::new(&wasmtime::Engine::default()).map_err(|e| anyhow!("{e}"))?,
    };
    let symbol = def.grammar.symbol.as_deref().unwrap_or(def.name);
    let language = store.load_language(symbol, &bytes);
    parser
        .set_wasm_store(store)
        .map_err(|e| anyhow!("sandbox: {e}"))?;
    let language = language.map_err(|e| anyhow!("grammar: {e}"))?;
    let query = Query::new(&language, &def.query).map_err(|e| anyhow!("query: {e}"))?;
    Ok(Loaded {
        language,
        query: Arc::new(query),
    })
}

/// Parse with an added language and hand its tree and query over; the error of a grammar that does not load.
pub(crate) fn with_tree<T>(
    def: &'static Def,
    src: &[u8],
    read: impl FnOnce(&Tree, &Query) -> T,
) -> Result<T> {
    let mut sandbox = SANDBOX
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Sandbox { parser, loaded } = &mut *sandbox;
    let parser = parser.get_or_insert_with(Parser::new);
    if !loaded.contains_key(def.name) {
        let grammar = load_grammar(def, parser).map_err(|e| format!("{e:#}"));
        if let Err(e) = &grammar {
            eprintln!("brickyard: {} files are not read again: {e}", def.name);
        }
        loaded.insert(def.name, grammar);
    }
    let grammar = match &loaded[def.name] {
        Ok(grammar) => grammar,
        Err(e) => bail!("{e}"),
    };
    parser.set_language(&grammar.language)?;
    let tree = parser.parse(src, None).context("the parser gave up")?;
    let query = Arc::clone(&grammar.query);
    // Only the parser is shared.
    drop(sandbox);
    Ok(read(&tree, &query))
}

/// A part kind as the store keeps it: the entry's own words, held for as long as the entry.
pub(crate) fn kind(def: &'static Def, kind: &str) -> &'static str {
    const COMMON: [&str; 3] = ["fn", "class", "method"];
    COMMON
        .into_iter()
        .find(|k| *k == kind)
        .or_else(|| {
            let at = def.query.find(&format!("@definition.{kind}"))? + "@definition.".len();
            def.query.get(at..at + kind.len())
        })
        .unwrap_or("part")
}

/// What is wrong with an entry, tried on its own sample.
fn check(def: &'static Def) -> Result<()> {
    let sample = &def.sample;
    with_tree(def, sample.code.as_bytes(), |tree, _| {
        ensure!(
            !tree.root_node().has_error(),
            "the sample has syntax errors in this grammar"
        );
        Ok(())
    })??;
    let got = crate::parse::parse_file(crate::parse::Lang::Added(def), sample.code.as_bytes());
    let parts: Vec<String> = got
        .parts
        .iter()
        .map(|p| format!("{} {}", p.kind, p.qname))
        .collect();
    let calls: Vec<String> = got
        .parts
        .iter()
        .flat_map(|p| p.calls.iter().map(|c| c.name.clone()))
        .collect();
    let imports: Vec<String> = got
        .imports
        .iter()
        .map(|i| i.split_once(':').map_or(i.as_str(), |x| x.1).to_string())
        .collect();
    for (what, got, want) in [
        ("parts", parts, &sample.parts),
        ("calls", calls, &sample.calls),
        ("imports", imports, &sample.imports),
    ] {
        ensure!(
            &got == want,
            "the sample gives {what} {got:?}, the entry expects {want:?}"
        );
    }
    Ok(())
}

pub struct Status {
    pub name: &'static str,
    pub covers: String,
    /// Whether its grammar is on this machine.
    pub ready: bool,
    pub problem: Option<String>,
}

/// Every added language, each with a grammar tried on its sample.
pub fn statuses() -> Vec<Status> {
    registry()
        .defs
        .iter()
        .map(|def| {
            let ready = def.wasm.is_file();
            Status {
                name: def.name,
                covers: def
                    .extensions
                    .iter()
                    .map(|e| format!(".{e}"))
                    .chain(def.files.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(" "),
                ready,
                problem: match (ready, &def.grammar.path) {
                    (true, _) => check(def).err().map(|e| format!("{e:#}")),
                    (false, Some(p)) => Some(format!("no grammar at {}", p.display())),
                    (false, None) => None,
                },
            }
        })
        .collect()
}

/// The configuration read and what was left out of it.
pub fn source() -> (Option<&'static Path>, &'static [String]) {
    let r = registry();
    (r.source.as_deref(), &r.problems)
}

/// Download the grammars of `names` (all when empty) that are not here yet. Nothing is kept unless its hash is the
/// pinned one and the sample parses.
pub fn fetch(names: &[String]) -> Result<Vec<(String, Result<bool>)>> {
    let defs = &registry().defs;
    for n in names {
        ensure!(
            defs.iter().any(|d| d.name == n),
            "no language {n}; known: {}",
            defs.iter().map(|d| d.name).collect::<Vec<_>>().join(", ")
        );
    }
    let mut downloads = None;
    let mut out = Vec::new();
    for def in defs {
        if !(names.is_empty() || names.iter().any(|n| n == def.name)) {
            continue;
        }
        if def.wasm.is_file() && pinned(def).is_ok() {
            out.push((def.name.to_string(), Ok(false)));
            continue;
        }
        let downloads = match &mut downloads {
            Some(downloads) => downloads,
            none => none.insert(Downloads::new(&grammar_dir(), agent(true, PATIENCE))?),
        };
        let got = fetch_one(def, downloads).map(|()| true);
        out.push((def.name.to_string(), got));
    }
    Ok(out)
}

fn fetch_one(def: &'static Def, downloads: &mut Downloads) -> Result<()> {
    let url = def
        .grammar
        .url
        .as_deref()
        .context("the entry has no url to fetch from")?;
    downloads
        .keep(url, &def.grammar, &def.wasm)
        .with_context(|| format!("from {url}"))?;
    if let Err(e) = check(def) {
        let _ = std::fs::remove_file(&def.wasm);
        return Err(e);
    }
    Ok(())
}

/// How long a download may take: until the server answers, and in all.
#[derive(Clone, Copy)]
struct Patience {
    reply: Duration,
    whole: Duration,
}

/// A server that says nothing for half a minute is down. Ten minutes carry 75 MB over a line of 1 Mbit/s.
const PATIENCE: Patience = Patience {
    reply: Duration::from_secs(30),
    whole: Duration::from_secs(600),
};

fn agent(https_only: bool, patience: Patience) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(https_only)
        .timeout_connect(Some(patience.reply))
        .timeout_recv_response(Some(patience.reply))
        .timeout_global(Some(patience.whole))
        .build()
        .new_agent()
}

/// What one `fetch` downloads, on disk so that its size costs no memory, and gone when it ends.
struct Downloads {
    dir: PathBuf,
    agent: ureq::Agent,
    /// The most bytes one file may take, packed or unpacked.
    most: u64,
    /// By address: several languages can come from one archive.
    here: HashMap<String, PathBuf>,
}

impl Drop for Downloads {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Downloads {
    fn new(beside: &Path, agent: ureq::Agent) -> Result<Downloads> {
        let dir = beside.join(format!("fetch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        let most = crate::archive::Limit::of_free_space(&dir)?.bytes;
        Ok(Downloads {
            dir,
            agent,
            most,
            here: HashMap::new(),
        })
    }

    fn get(&mut self, url: &str) -> Result<PathBuf> {
        if let Some(file) = self.here.get(url) {
            return Ok(file.clone());
        }
        let to = self.dir.join(self.here.len().to_string());
        let body = self.agent.get(url).call()?.into_body().into_reader();
        std::io::copy(&mut capped(body, self.most), &mut File::create(&to)?)?;
        self.here.insert(url.to_string(), to.clone());
        Ok(to)
    }

    /// Put the grammar an address holds at `to`, if it is the pinned one.
    fn keep(&mut self, url: &str, grammar: &Grammar, to: &Path) -> Result<()> {
        let file = File::open(self.get(url)?)?;
        let Some(member) = &grammar.member else {
            return write_pinned(file, &grammar.sha256, to);
        };
        let unpacked = capped(flate2::read::GzDecoder::new(file), self.most);
        for entry in tar::Archive::new(unpacked).entries()? {
            let entry = entry?;
            if entry.path()?.to_str() == Some(member) {
                return write_pinned(entry, &grammar.sha256, to);
            }
        }
        bail!("it holds no {member}")
    }
}

/// Written beside `to` and renamed into place whole: another process may be looking for it.
fn write_pinned(mut from: impl Read, sha256: &str, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to.parent().context("grammar path has no directory")?)?;
    let part = to.with_extension(format!("{}.part", std::process::id()));
    let written = (|| {
        let mut file = File::create(&part)?;
        let mut content = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let n = from.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            content.update(&buffer[..n]);
            file.write_all(&buffer[..n])?;
        }
        check_hash(content, sha256)?;
        Ok(std::fs::rename(&part, to)?)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_loads() {
        let r = load(None);
        assert!(!r.defs.is_empty() && r.problems.is_empty());
    }

    fn loaded(toml: &str) -> Registry {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("l.toml");
        std::fs::write(&file, toml).unwrap();
        load(Some(&file))
    }

    const BAD: [(&str, &str); 8] = [
        ("[[language]]\nname='x'\n", "names no extensions"),
        (
            "[[language]]\nname='x'\nextensions=['x']\n",
            "needs a grammar",
        ),
        (
            "[[language]]\nname='x'\nextensions=['x']\ngrammar={sha256='12'}\n",
            "64 hex digits",
        ),
        (
            "[[language]]\nname='rust'\nextensions=['py']\n",
            "belongs to a built-in",
        ),
        (
            "[[language]]\nname='rust'\nextensions=['.rx']\n",
            "without a dot",
        ),
        (
            "[[language]]\nname='rust'\nfiles=['Taken']\n",
            "already python",
        ),
        ("[[language]]\nname='x'\ntypo=1\n", "typo"),
        ("[[langauge]]\nname='x'\n", "only [[language]]"),
    ];

    /// The bad entry is named with its reason; the good one beside it and the catalogue stay.
    #[test]
    fn a_bad_entry_costs_only_itself() {
        let good = "[[language]]\nname='python'\nextensions=['snek']\nfiles=['Taken']\n";
        for (bad, says) in BAD {
            let r = loaded(&format!("{good}{bad}"));
            assert!(
                r.problems.len() == 1 && r.problems[0].contains(says),
                "{bad}: {:?}",
                r.problems
            );
            assert_eq!(r.extensions["snek"].name(), "python", "{bad}");
            assert!(!r.extensions.contains_key("rx"), "{bad}");
            assert_eq!(r.defs.len(), load(None).defs.len(), "{bad}");
        }
    }

    #[test]
    fn a_bad_replacement_leaves_the_catalogue_entry() {
        let r = loaded("[[language]]\nname='kotlin'\ntypo=1\n");
        assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
        assert!(r.defs.iter().any(|d| d.name == "kotlin"));
    }

    #[test]
    fn a_file_that_is_no_toml_is_reported() {
        let r = loaded("[[language\n");
        assert!(r.problems[0].contains("the whole file"), "{:?}", r.problems);
        assert_eq!(r.defs.len(), load(None).defs.len());
    }

    #[test]
    fn a_changed_grammar_file_is_refused() {
        let e = check_hash(Sha256::new_with_prefix(b"other bytes"), &"0".repeat(64)).unwrap_err();
        assert!(e.to_string().contains("pins"), "{e}");
    }

    const WHOLE: &[u8] = b"the grammar";

    /// A server that sends `reply` to one request and then keeps the line open for as long as the test runs when
    /// `silent`, or hangs up.
    fn serve(reply: Vec<u8>, silent: bool) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/g", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut line, _) = listener.accept().unwrap();
            let mut asked = Vec::new();
            let mut byte = [0];
            while !asked.ends_with(b"\r\n\r\n") && line.read(&mut byte).unwrap() == 1 {
                asked.push(byte[0]);
            }
            line.write_all(&reply).unwrap();
            if silent {
                // Until the client gives up.
                let _ = line.read(&mut byte);
            }
        });
        url
    }

    fn reply(length: usize, body: &[u8]) -> Vec<u8> {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
        [head.as_bytes(), body].concat()
    }

    /// Fetches from `url` as `fetch` does; the error, and the names left in the grammar directory.
    fn fetched(url: &str, sha256: &str, most: Option<u64>) -> (Result<()>, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let patience = Patience {
            reply: Duration::from_secs(1),
            whole: Duration::from_secs(2),
        };
        let grammar = Grammar {
            symbol: None,
            sha256: sha256.into(),
            url: None,
            member: None,
            path: None,
        };
        let mut downloads = Downloads::new(dir.path(), agent(false, patience)).unwrap();
        downloads.most = most.unwrap_or(downloads.most);
        let got = downloads.keep(url, &grammar, &dir.path().join("g.wasm"));
        drop(downloads);
        let left = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        (got, left)
    }

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn a_download_is_kept_when_it_is_the_pinned_one() {
        let url = serve(reply(WHOLE.len(), WHOLE), false);
        let (got, left) = fetched(&url, &sha(WHOLE), None);
        got.unwrap();
        assert_eq!(left, ["g.wasm"]);
    }

    #[test]
    fn a_download_with_another_checksum_leaves_nothing() {
        let url = serve(reply(WHOLE.len(), WHOLE), false);
        let (got, left) = fetched(&url, &sha(b"another"), None);
        assert!(format!("{:#}", got.unwrap_err()).contains("pins"));
        assert!(left.is_empty(), "{left:?}");
    }

    /// Cut off after bytes that have the pinned hash themselves, so only the length tells.
    #[test]
    fn a_partial_download_leaves_nothing() {
        let url = serve(reply(WHOLE.len() + 1, WHOLE), false);
        let (got, left) = fetched(&url, &sha(WHOLE), None);
        assert!(got.is_err());
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_download_over_the_limit_stops() {
        let url = serve(reply(WHOLE.len(), WHOLE), false);
        let (got, left) = fetched(&url, &sha(WHOLE), Some(WHOLE.len() as u64 - 1));
        assert!(format!("{:#}", got.unwrap_err()).contains("more than"));
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_server_that_goes_silent_is_given_up_on() {
        for sent in [Vec::new(), reply(WHOLE.len() + 1, WHOLE)] {
            let (got, left) = fetched(&serve(sent, true), &sha(WHOLE), None);
            let e = format!("{:#}", got.unwrap_err());
            assert!(e.contains("timeout"), "{e}");
            assert!(left.is_empty(), "{left:?}");
        }
    }

    #[test]
    fn a_plain_http_address_is_refused() {
        let url = serve(reply(WHOLE.len(), WHOLE), false);
        assert!(agent(true, PATIENCE).get(&url).call().is_err());
        assert!(agent(false, PATIENCE).get(&url).call().is_ok());
    }
}
