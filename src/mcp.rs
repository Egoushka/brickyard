//! MCP server on stdio: the same verbs and text output as the CLI.

use crate::query::{self, FindOpts};
use crate::store::Store;
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{InitializeResult, ServerCapabilities},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Mutex;

pub struct Server {
    store: Mutex<Store>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
pub struct FindArgs {
    /// What the code does, in plain words or identifiers ("retry with backoff", "parseConfig").
    query: String,
    /// Only this part kind: fn, method, class, struct, trait, interface, type, enum, impl.
    kind: Option<String>,
    /// Only this language: rust, python, typescript, javascript, go, csharp.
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
    /// List every same-shape group instead of cutting at the largest drop.
    all: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DesignFindArgs {
    /// Design words or identifiers ("ask line", "button", "colors.live").
    query: String,
    /// Only this kind: token, component, class, pattern, rule.
    kind: Option<String>,
    /// Only this repo.
    repo: Option<String>,
    /// Maximum results.
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DesignShowArgs {
    /// A token or component name (for example `AskLine` or `colors.live`).
    at: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct DesignMapArgs {
    /// A repo name, path prefix or `repo:path` prefix; omit for all indexed design parts.
    target: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DesignDupsArgs {
    /// Only this kind: token, component, class, pattern, rule. Default: tokens, components and patterns.
    kind: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DesignSameArgs {
    /// Words naming the capability or part ("button", "ask line").
    query: String,
    /// Only this kind: token, component, class, pattern, rule.
    kind: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DesignGuardArgs {
    /// Files to check; omit to check git staged files.
    files: Option<Vec<String>>,
    /// Record a miss receipt instead of refusing: why the candidate is different, not a copy.
    receipt: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DesignTakeArgs {
    /// Part name (token, component, pattern) to take.
    part: String,
    /// Target product root name or directory.
    into: String,
    /// Print a porting brief instead of writing files.
    brief: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DesignVerdictArgs {
    /// Product/repo to inspect; omit for all.
    target: Option<String>,
    /// List every evidence line.
    all: Option<bool>,
}

impl Server {
    fn with<F: FnOnce(&mut Store) -> anyhow::Result<String>>(&self, f: F) -> String {
        let mut store = match self.store.lock() {
            Ok(s) => s,
            Err(p) => p.into_inner(),
        };
        let run = store.refresh().and_then(|_| f(&mut store));
        run.unwrap_or_else(|e| format!("error: {e:#}\n"))
    }
}

#[tool_router]
impl Server {
    pub fn new(store: Store) -> Self {
        Server {
            store: Mutex::new(store),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Find existing code parts (functions, methods, types) by what they do. Call this before writing a new function. One line per part: [repo:]path:lines kind name signature; the repo prefix appears when several repos are indexed. Search every repo of the owner before writing, reuse over rewrite."
    )]
    async fn find(&self, Parameters(a): Parameters<FindArgs>) -> String {
        let opts = FindOpts {
            kind: a.kind,
            lang: a.lang,
            repo: a.repo,
            limit: a.limit,
        };
        self.with(|s| Ok(query::lines(&query::find(s, &a.query, &opts)?)))
    }

    #[tool(description = "Show the current source of one part, by path:line or name.")]
    async fn show(&self, Parameters(a): Parameters<ShowArgs>) -> String {
        self.with(|s| query::show(s, &a.at))
    }

    #[tool(
        description = "Groups of same-shape parts (clones that differ only in names and literals), most duplicated lines first."
    )]
    async fn dups(&self, Parameters(a): Parameters<DupsArgs>) -> String {
        self.with(|s| Ok(query::dup_lines(&query::dups(s, a.all.unwrap_or(false))?)))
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

    #[tool(
        description = "Design index counts by kind, level and source file, plus ui-gate approvals."
    )]
    async fn design_stats(&self) -> String {
        self.with(|s| crate::design::stats(s))
    }

    #[tool(
        description = "Find existing design tokens, components and rules by words before making a new one. Ranked by text match then facts (used_by, approved_by)."
    )]
    async fn design_find(&self, Parameters(a): Parameters<DesignFindArgs>) -> String {
        self.with(|s| {
            Ok(crate::design::find(s, &a.query, a.kind.as_deref(), a.repo.as_deref(), a.limit)?.1)
        })
    }

    #[tool(description = "Show one design part by name with its facts and copy count.")]
    async fn design_show(&self, Parameters(a): Parameters<DesignShowArgs>) -> String {
        self.with(|s| crate::design::show(s, &a.at))
    }

    #[tool(
        description = "Map design levels (tokens, components, patterns) for one product or path."
    )]
    async fn design_map(&self, Parameters(a): Parameters<DesignMapArgs>) -> String {
        self.with(|s| crate::design::map(s, a.target.as_deref()))
    }

    #[tool(
        description = "Duplicate design tokens/components/patterns across products by shape, with facts. Use before starting a UI consolidation."
    )]
    async fn design_dups(&self, Parameters(a): Parameters<DesignDupsArgs>) -> String {
        self.with(|s| crate::design::dups(s, a.kind.as_deref()))
    }

    #[tool(
        description = "Every design implementation of one capability grouped by shape, with facts and source paths."
    )]
    async fn design_same(&self, Parameters(a): Parameters<DesignSameArgs>) -> String {
        self.with(|s| crate::design::same(s, &a.query, a.kind.as_deref()))
    }

    #[tool(
        description = "Check changed or staged files for a new design part that copies an existing token, component or pattern. A miss receipt records why a candidate is different and lets it pass."
    )]
    async fn design_guard(&self, Parameters(a): Parameters<DesignGuardArgs>) -> String {
        let files: Vec<std::path::PathBuf> = a
            .files
            .unwrap_or_default()
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
        self.with(|s| {
            let (text, _ok) = crate::design::guard(s, &files, false, a.receipt.as_deref())?;
            Ok(text)
        })
    }

    #[tool(
        description = "Take an existing design part into a product: places the component/token with closure, or prints a porting brief with taste rules and verdicts for another language."
    )]
    async fn design_take(&self, Parameters(a): Parameters<DesignTakeArgs>) -> String {
        self.with(|s| crate::design::take(s, &a.part, &a.into, a.brief.unwrap_or(false)))
    }

    #[tool(
        description = "Show ui-gate records, verdicts and shots as evidence edges, with fresh/stale status against changed files."
    )]
    async fn design_verdict(&self, Parameters(a): Parameters<DesignVerdictArgs>) -> String {
        self.with(|s| crate::design::verdict(s, a.target.as_deref(), a.all.unwrap_or(false)))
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

pub async fn serve(store: Store) -> anyhow::Result<()> {
    let service = Server::new(store).serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
