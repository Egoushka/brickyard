//! MCP server on stdio: the same verbs and text output as the CLI.

use crate::query::{self, DupOpts, FindOpts};
use crate::same::SameOpts;
use crate::store::{self, Store};
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{InitializeResult, ServerCapabilities},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Mutex;

/// How the server finds its roots again before each call: the `--root`s and manifest it was started with.
#[derive(Clone, Default)]
pub struct Resolver {
    pub roots: Vec<PathBuf>,
    pub manifest: Option<PathBuf>,
}

pub struct Server {
    store: Mutex<Store>,
    resolver: Option<Resolver>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
pub struct FindArgs {
    /// What the code does, in plain words or identifiers ("retry with backoff", "parseConfig").
    query: String,
    /// Only this part kind: fn, method, class, struct, trait, interface, type, enum, impl.
    kind: Option<String>,
    /// Only this language: rust, python, typescript, javascript, go, csharp, shell, kotlin.
    lang: Option<String>,
    /// Only this repo (names are the first part of each result line, before the first colon).
    repo: Option<String>,
    /// Exact number of results; omit to cut at the largest score drop.
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ShowArgs {
    /// `[repo:]path:line` from a find result, or a part's (qualified) name.
    at: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct MapArgs {
    /// A repo name, `repo:path/prefix` or a path prefix; omit to list the repos.
    target: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DupsArgs {
    /// A repo name, `repo:path/prefix` or a path prefix: only groups with a copy there. Omit for the whole store.
    target: Option<String>,
    /// Only groups with a copy in this repo.
    repo: Option<String>,
    /// Only copies in this language.
    lang: Option<String>,
    /// Only groups whose copies sit in two or more repos.
    across: Option<bool>,
    /// List every group (still one line per group) instead of cutting at the largest drop.
    all: Option<bool>,
    /// The members of one group, by the hash printed at the end of its line.
    group: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SameArgs {
    /// The capability in plain words ("price of a turn", "retry with backoff").
    query: String,
    /// Only this repo.
    repo: Option<String>,
    /// Only this language.
    lang: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct FeatureArgs {
    /// An entry point (a route, CLI command, MCP tool name, hook or job); omit to list the entry points of the target.
    name: Option<String>,
    /// A repo name, `repo:path/prefix` or a path prefix to look in.
    target: Option<String>,
}

impl Server {
    fn with<F: FnOnce(&mut Store) -> anyhow::Result<String>>(&self, f: F) -> String {
        let mut store = match self.store.lock() {
            Ok(s) => s,
            Err(p) => p.into_inner(),
        };
        // A repo cloned or a manifest edited since the server started changes the roots: pick them up now.
        if let Some(Ok(roots)) = self
            .resolver
            .as_ref()
            .map(|r| store::resolve_roots(&r.roots, r.manifest.as_deref()))
        {
            store.set_roots(roots);
        }
        let run = store.refresh().and_then(|_| f(&mut store));
        run.unwrap_or_else(|e| format!("error: {e:#}\n"))
    }
}

#[tool_router]
impl Server {
    pub fn new(store: Store) -> Self {
        Self::with_resolver(store, None)
    }

    pub fn with_resolver(store: Store, resolver: Option<Resolver>) -> Self {
        Server {
            store: Mutex::new(store),
            resolver,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Find existing code parts (functions, methods, types) by what they do. Call this before writing a new function. One line per part: [repo:]path:lines kind name signature | facts (tested by, used in, copies, repos); the repo prefix appears when several repos are indexed. Counts that rest on names alone say about N. Search every repo of the owner before writing, reuse over rewrite."
    )]
    async fn find(&self, Parameters(a): Parameters<FindArgs>) -> String {
        let opts = FindOpts {
            kind: a.kind,
            lang: a.lang,
            repo: a.repo,
            limit: a.limit,
        };
        self.with(|s| Ok(query::found_lines(&query::find_facts(s, &a.query, &opts)?)))
    }

    #[tool(description = "Show the current source of one part, by path:line or name.")]
    async fn show(&self, Parameters(a): Parameters<ShowArgs>) -> String {
        self.with(|s| query::show(s, &a.at))
    }

    #[tool(
        description = "Groups of same-shape parts (clones that differ only in names and literals), most duplicated lines first, one line per group: copies, duplicated lines, first locations, a hash. The default cuts at the largest drop and says how many groups it left out; narrow with target, repo, lang or across (copies in two or more repos), or list every group with all. group=HASH lists one group's members."
    )]
    async fn dups(&self, Parameters(a): Parameters<DupsArgs>) -> String {
        let opts = DupOpts {
            target: a.target,
            repo: a.repo,
            lang: a.lang,
            across: a.across.unwrap_or(false),
            all: a.all.unwrap_or(false),
            group: a.group,
        };
        self.with(|s| Ok(query::dup_report(&query::dups(s, &opts)?)))
    }

    #[tool(
        description = "Every implementation of a capability across the repos, built for recall: matches on any word of the query (stemmed, identifiers split), cuts nothing by score. Parts of the same or a renamed shape are one line naming their repos; then single parts with facts (tested by, used in, copies, last change); parts matching only by file name come last, one line per file. Use before building or merging something to see what already exists."
    )]
    async fn same(&self, Parameters(a): Parameters<SameArgs>) -> String {
        let opts = SameOpts {
            repo: a.repo,
            lang: a.lang,
        };
        self.with(|s| crate::same::same(s, &a.query, &opts))
    }

    #[tool(
        description = "Everything one entry point reaches: the entry (HTTP route, CLI command, MCP tool, hook, scheduled job), the parts reached through calls (exact or by name), the tests that reach them and the config files touched. Without a name, lists the entry points of the target."
    )]
    async fn feature(&self, Parameters(a): Parameters<FeatureArgs>) -> String {
        self.with(|s| crate::feature::feature(s, a.name.as_deref(), a.target.as_deref()))
    }

    #[tool(
        description = "What a repo is made of: its modules (from manifests), units (files and classes) and the imports, calls and tests edges between them, each marked exact or by-name (by-name edges are guesses from names, not types). Use before changing or reusing a part to see who calls it and which tests reach it."
    )]
    async fn map(&self, Parameters(a): Parameters<MapArgs>) -> String {
        self.with(|s| crate::graph::map(s, a.target.as_deref()))
    }

    #[tool(
        description = "Re-index changed files now and report counts. Other tools already refresh first."
    )]
    async fn refresh(&self) -> String {
        self.with(|s| Ok(format!("{}\n{}", s.refresh()?, query::stats(s)?)))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> InitializeResult {
        InitializeResult::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "brickyard: a database of code parts across the owner's repos. Before writing a function, call find with what it should do; reuse a hit via show.",
        )
    }
}

pub async fn serve(store: Store, resolver: Option<Resolver>) -> anyhow::Result<()> {
    let service = Server::with_resolver(store, resolver)
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
