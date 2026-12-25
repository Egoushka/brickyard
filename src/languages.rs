//! Languages added by configuration: an entry names the files, a WebAssembly grammar pinned by its SHA-256 and a
//! tree-sitter query for its parts, calls and imports. A grammar runs inside a WebAssembly sandbox, so a new
//! language needs neither a new brickyard nor trust in someone's native library.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tree_sitter::{Language, Parser, Query, Tree, WasmStore, wasmtime};

/// Languages that work once their grammar is fetched.
const CATALOGUE: &str = include_str!("languages.toml");
pub const CONFIG_NAME: &str = "brickyard-languages.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    language: Vec<Entry>,
}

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
    problem: Option<String>,
}

static CONFIG: OnceLock<Option<PathBuf>> = OnceLock::new();
static REGISTRY: OnceLock<Registry> = OnceLock::new();

/// Name the configuration before the first file is looked at. A later call changes nothing.
pub fn configure(path: Option<PathBuf>) {
    let _ = CONFIG.set(path);
}

/// The configuration in use: `$BRICKYARD_LANGUAGES`, the file beside the workspace manifest, or the user's own.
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
        match load(source.as_deref()) {
            Ok(mut r) => {
                r.source = source;
                r
            }
            Err(e) => {
                let problem = format!("{e:#}");
                eprintln!("brickyard: added languages are off: {problem}");
                let mut r = load(None).unwrap_or_default();
                r.source = source;
                r.problem = Some(problem);
                r
            }
        }
    })
}

fn load(config: Option<&Path>) -> Result<Registry> {
    let mut entries: Vec<(Entry, PathBuf)> = toml::from_str::<Config>(CATALOGUE)
        .context("the built-in catalogue")?
        .language
        .into_iter()
        .map(|e| (e, PathBuf::new()))
        .collect();
    if let Some(path) = config {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let own: Config =
            toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        for entry in own.language {
            // The user's entry replaces the catalogue's.
            entries.retain(|(e, d)| !(e.name == entry.name && d.as_os_str().is_empty()));
            entries.push((entry, dir.clone()));
        }
    }
    let mut r = Registry::default();
    for (entry, dir) in entries {
        let name = entry.name.clone();
        add(&mut r, entry, &dir).with_context(|| format!("language {name}"))?;
    }
    Ok(r)
}

fn add(r: &mut Registry, entry: Entry, dir: &Path) -> Result<()> {
    use crate::parse::Lang;
    let (extensions, files) = (entry.extensions.clone(), entry.files.clone());
    ensure!(
        !extensions.is_empty() || !files.is_empty(),
        "names no extensions and no files"
    );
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
            for field in [&entry.name, &grammar.sha256, &query] {
                revision.update(field.as_bytes()).update(b"\0");
            }
            let def: &'static Def = Box::leak(Box::new(Def {
                name: Box::leak(entry.name.into_boxed_str()),
                comments: entry.comments,
                extensions: extensions.clone(),
                files: files.clone(),
                grammar,
                query,
                sample,
                revision: revision.finalize().to_hex()[..16].to_string(),
                wasm,
            }));
            ensure!(
                !r.defs.iter().any(|d| d.name == def.name),
                "is defined twice"
            );
            r.defs.push(def);
            // Without its grammar a language is text, like any file no entry names.
            if !def.wasm.is_file() {
                return Ok(());
            }
            Lang::Added(def)
        }
    };
    for ext in extensions {
        ensure!(
            !ext.contains(['.', '/']),
            "extension {ext:?} must be written without a dot"
        );
        ensure!(
            Lang::built_in_for(&ext).is_none(),
            "extension {ext} belongs to a built-in language"
        );
        if let Some(other) = r.extensions.insert(ext.clone(), lang) {
            ensure!(other == lang, "extension {ext} is already {}", other.name());
        }
    }
    for file in files {
        if let Some(other) = r.files.insert(file.clone(), lang) {
            ensure!(other == lang, "file {file} is already {}", other.name());
        }
    }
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
    check_hash(&bytes, &def.grammar.sha256)?;
    Ok(bytes)
}

fn check_hash(bytes: &[u8], expected: &str) -> Result<()> {
    let found: String = Sha256::digest(bytes)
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
            eprintln!("brickyard: {} files have no parts: {e}", def.name);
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

/// The configuration read and what stopped it from loading.
pub fn source() -> (Option<&'static Path>, Option<&'static str>) {
    let r = registry();
    (r.source.as_deref(), r.problem.as_deref())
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
    // Several languages can come from one archive.
    let mut archives: HashMap<&str, Vec<u8>> = HashMap::new();
    let mut out = Vec::new();
    for def in defs {
        if !(names.is_empty() || names.iter().any(|n| n == def.name)) {
            continue;
        }
        if def.wasm.is_file() && pinned(def).is_ok() {
            out.push((def.name.to_string(), Ok(false)));
            continue;
        }
        let got = fetch_one(def, &mut archives).map(|()| true);
        out.push((def.name.to_string(), got));
    }
    Ok(out)
}

fn fetch_one(def: &'static Def, archives: &mut HashMap<&'static str, Vec<u8>>) -> Result<()> {
    let url = def
        .grammar
        .url
        .as_deref()
        .context("the entry has no url to fetch from")?;
    ensure!(url.starts_with("https://"), "{url} is not https");
    if !archives.contains_key(url) {
        let mut response = ureq::get(url)
            .call()
            .with_context(|| format!("get {url}"))?;
        let mut body = Vec::new();
        response.body_mut().as_reader().read_to_end(&mut body)?;
        archives.insert(url, body);
    }
    let body = &archives[url];
    let bytes = match &def.grammar.member {
        None => body.clone(),
        Some(member) => {
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(body.as_slice()));
            let mut found = None;
            for file in tar.entries()? {
                let mut file = file?;
                if file.path()?.to_str() == Some(member) {
                    let mut bytes = Vec::new();
                    file.read_to_end(&mut bytes)?;
                    found = Some(bytes);
                    break;
                }
            }
            found.with_context(|| format!("{url} holds no {member}"))?
        }
    };
    check_hash(&bytes, &def.grammar.sha256)?;
    let dir = def.wasm.parent().context("grammar path has no directory")?;
    std::fs::create_dir_all(dir)?;
    // Renamed into place whole: another process may be looking for it.
    let part = def
        .wasm
        .with_extension(format!("{}.part", std::process::id()));
    std::fs::write(&part, &bytes)?;
    std::fs::rename(&part, &def.wasm)?;
    if let Err(e) = check(def) {
        let _ = std::fs::remove_file(&def.wasm);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_loads() {
        let r = load(None).unwrap();
        assert!(!r.defs.is_empty());
    }

    fn refused(toml: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("l.toml");
        std::fs::write(&file, toml).unwrap();
        match load(Some(&file)) {
            Ok(_) => panic!("accepted: {toml}"),
            Err(e) => format!("{e:#}"),
        }
    }

    #[test]
    fn a_bad_entry_says_what_is_wrong() {
        for (toml, says) in [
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
            ("[[language]]\nname='x'\ntypo=1\n", "typo"),
        ] {
            let e = refused(toml);
            assert!(e.contains(says), "{toml}: {e}");
        }
    }

    #[test]
    fn a_changed_grammar_file_is_refused() {
        let e = check_hash(b"other bytes", &"0".repeat(64)).unwrap_err();
        assert!(e.to_string().contains("pins"), "{e}");
    }
}
