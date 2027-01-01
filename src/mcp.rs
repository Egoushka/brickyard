//! MCP server on stdio: the same verbs and text output as the CLI.

use crate::fresh::{self, Answer};
use crate::query::{self, FindOpts};
use crate::references::References;
use crate::store::Store;
use crate::take::{self, Origin};
use crate::toolset::Toolset;
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{InitializeResult, ServerCapabilities},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Mutex;

fn strict_empty_schema() -> std::sync::Arc<serde_json::Map<String, serde_json::Value>> {
    let mut object = serde_json::Map::new();
    object.insert(
        "type".to_string(),
        serde_json::Value::String("object".to_string()),
    );
    object.insert(
        "properties".to_string(),
        serde_json::Value::Object(serde_json::Map::new()),
    );
    object.insert(
        "additionalProperties".to_string(),
        serde_json::Value::Bool(false),
    );
    std::sync::Arc::new(object)
}

pub struct Server {
    store: Mutex<Store>,
    /// Lookups about a linked worktree are answered from it; off when flags chose what to read.
    worktrees: bool,
    /// What is indexed, when that is not what the caller would expect: said once, ahead of the first answer.
    note: Mutex<Option<String>>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindArgs {
    /// What the part should do, then the words its code probably uses (likely parts of its name, synonyms of the
    /// main verb and noun): "refresh git remote state when no watcher runs fetch sync poll update remote tracking".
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
#[serde(deny_unknown_fields)]
pub struct TextArgs {
    /// Literal strings; a line holding any of them matches.
    literals: Vec<String>,
    /// Only this repo.
    repo: Option<String>,
    /// Only this file, directory or file name.
    path: Option<String>,
    ignore_case: Option<bool>,
    /// Print every matching line.
    all: Option<bool>,
    /// Search this commit (a branch, `origin/main`, a tag, a hash) without checking it out.
    r#ref: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReferencesFindArgs {
    /// What the code does, in plain words ("retry with jitter", "encrypt a file with a password").
    query: String,
    /// Only repos with this topic (references_list shows them).
    topic: Option<String>,
    /// Only this repo.
    repo: Option<String>,
    /// Only this language: rust, python, typescript, javascript, go, csharp.
    lang: Option<String>,
    /// Exact number of results; omit to cut at the largest score drop.
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallersArgs {
    /// A part name, `path:line`, or a module (file name, stem or path).
    name: String,
    /// Only this repo.
    repo: Option<String>,
    /// Print every caller.
    all: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReferencesShowArgs {
    /// `repo:path:line` from a references_find result, or `repo:name`.
    at: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReferencesListArgs {
    /// Only repos with this topic.
    topic: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TakeArgs {
    /// Parts to take: a name, `repo:name` or `repo:path:line`.
    parts: Vec<String>,
    /// The project folder to take into; it may be empty or not exist yet.
    into: String,
    /// Print what would be taken and write nothing.
    dry_run: Option<bool>,
    /// Take copyleft code, whose terms the target then takes on.
    allow_copyleft: Option<bool>,
    /// Write although some names cannot be resolved; they are listed.
    allow_unresolved: Option<bool>,
    /// Names to stop at instead of following them.
    without: Option<Vec<String>>,
    /// Bring the tests that reach the parts; on by default.
    tests: Option<bool>,
    /// For your own code that sits in a package: `copy` it anyway, or `depend` on the package.
    own: Option<take::Own>,
    /// An input with the output wanted for it; kept in the report, not run yet.
    example: Option<take::Example>,
    /// Take from the reference repos instead of the indexed ones.
    references: Option<bool>,
    /// Answer in JSON.
    json: Option<bool>,
}

/// One read of the store of reference repos; it is never created here.
fn references(f: impl FnOnce(&References) -> anyhow::Result<String>) -> String {
    References::read(&crate::references::default_dir())
        .and_then(|refs| match refs {
            Some(refs) => f(&refs),
            None => Ok(
                "no reference repos; add one with `brickyard references add` on the command line\n"
                    .into(),
            ),
        })
        // The outermost message alone, which says what to do: the chain under it is for a person at a terminal.
        .unwrap_or_else(|e| format!("error: {e}\n"))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowArgs {
    /// A part's (qualified) name, `[repo:]path` (outline or whole file), `path:line`, `path:from-to` or `path:name`.
    at: String,
    /// More targets to answer in the same call: any mix of names, files and line ranges.
    also: Option<Vec<String>>,
    /// Run the codex over a printed part's file and list what it finds; reads the whole repo.
    findings: Option<bool>,
    /// Read this commit (a branch, `origin/main`, a tag, a hash) without checking it out.
    r#ref: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapArgs {
    /// A repo name, `repo:path/prefix` or a path prefix; omit to list the repos.
    target: Option<String>,
    /// Which page of the whole listing (from 1); without it a long map shows folders and counts.
    page: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DupsArgs {
    /// A repo name, `repo:path/prefix` or a path prefix: only groups with a copy there.
    target: Option<String>,
    /// Only groups with a copy in this repo.
    repo: Option<String>,
    /// Only copies in this language.
    lang: Option<String>,
    /// Only groups whose copies sit in two or more repos.
    across: Option<bool>,
    /// List every same-shape group instead of cutting at the largest drop.
    all: Option<bool>,
    /// The members of the group whose shape hash starts with this prefix (see JSON shape_hash).
    group: Option<String>,
    /// Which page of a long answer (from 1).
    page: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SameArgs {
    /// The capability in plain words ("price of a turn", "retry with backoff").
    query: String,
    /// Only this repo.
    repo: Option<String>,
    /// Only this language.
    lang: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FeatureArgs {
    /// An entry point (a route, CLI command, MCP tool name, hook or job); omit to list the entry points of the target.
    name: Option<String>,
    /// A repo name, `repo:path/prefix` or a path prefix to look in.
    target: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
pub struct DesignShowArgs {
    /// A token or component name (for example `AskLine` or `colors.live`).
    at: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignMapArgs {
    /// A repo name, path prefix or `repo:path` prefix; omit for all indexed design parts.
    target: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignDupsArgs {
    /// Only this kind: token, component, class, pattern, rule. Default: tokens, components and patterns.
    kind: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignSameArgs {
    /// Words naming the capability or part ("button", "ask line").
    query: String,
    /// Only this kind: token, component, class, pattern, rule.
    kind: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignGuardArgs {
    /// Files to check; omit to check git staged files.
    files: Option<Vec<String>>,
    /// Record a miss receipt instead of refusing: why the candidate is different, not a copy.
    receipt: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignTakeArgs {
    /// Part name (token, component, pattern) to take.
    part: String,
    /// Target product root name or directory.
    into: String,
    /// Print a porting brief instead of writing files.
    brief: Option<bool>,
    /// Absolute path of the checkout you work in. Needed when the repo has more than one checkout and no path here
    /// is absolute.
    dir: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignVerdictArgs {
    /// Product/repo to inspect; omit for all.
    target: Option<String>,
    /// List every evidence line.
    all: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditArgs {
    /// Repo name, `repo:path` prefix or path prefix; omit for the whole store.
    target: Option<String>,
    /// Only this severity: invariant, policy, preference or fact.
    severity: Option<String>,
    /// Which page of a long answer (from 1).
    page: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextArgs {
    /// A task description or a repo/path target.
    target: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BugAddArgs {
    /// Short bug title.
    title: String,
    /// What went wrong (observed symptom).
    symptom: Option<String>,
    /// Reproduction command or steps.
    repro: Option<String>,
    /// Stack trace text; frames become links and correlation seeds.
    stack: Option<String>,
    /// Repo name in a workspace store.
    repo: Option<String>,
    /// Repo-relative path or `repo:path`.
    path: Option<String>,
    /// Existing finding IDs to link as evidence.
    findings: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BugListArgs {
    /// open (default), closed or all.
    status: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BugShowArgs {
    /// Bug ID from bug_add or bug_list.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BugCloseArgs {
    /// Bug ID.
    id: String,
    /// Passing proof key or closing note.
    proof: Option<String>,
    /// Changed parts to link as fix evidence (`path:line` or `repo:path:line`).
    parts: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CorrelateArgs {
    /// Bug ID, finding ID/prefix or repo/path target. Files are never read by MCP.
    target: Option<String>,
    /// Repo name when paths or stack frames need disambiguating.
    repo: Option<String>,
    /// Raw stack trace text; used with or instead of target. Never treated as a file path.
    stack: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindingsImportArgs {
    /// Name of the checker the findings come from.
    source: String,
    /// The checker's JSON report, or a plain array of findings.
    json: String,
    /// Repo name in a workspace store.
    repo: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindingsListArgs {
    /// Only this source.
    source: Option<String>,
    /// Only this repo.
    repo: Option<String>,
    /// Only this path or path prefix.
    path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupCreateArgs {
    /// Short root-cause group title.
    title: String,
    /// Bug IDs to include.
    bugs: Option<Vec<String>>,
    /// Finding IDs to include.
    findings: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupAddArgs {
    /// Group ID from group_create or group_list.
    id: String,
    /// Bug IDs to add.
    bugs: Option<Vec<String>>,
    /// Finding IDs to add.
    findings: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupLabelArgs {
    /// Group ID.
    id: String,
    /// candidate, confirmed or rejected.
    status: String,
    /// Optional passing proof key or label note.
    proof: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupShowArgs {
    /// Group ID.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupListArgs {
    /// candidate, confirmed, rejected or all (default).
    status: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TestsImportArgs {
    /// JUnit XML or JSON test report.
    json: String,
    /// Repo name in a workspace store.
    repo: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TestResultArgs {
    /// Test file, by path or name.
    test: String,
    /// Repo name in a workspace store.
    repo: Option<String>,
    /// Also list what its last pass read.
    #[serde(default)]
    reads: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoverageImportArgs {
    /// LCOV or JSON line-coverage report.
    json: String,
    /// Repo name in a workspace store.
    repo: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryRefreshArgs {
    /// Repo name in a workspace store.
    repo: Option<String>,
    /// Only inspect the most recent N commits.
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WaiveArgs {
    /// Finding ID from audit/context.
    finding: String,
    /// Why the finding is accepted; recorded with the waiver.
    reason: String,
    /// Optional expiry date (YYYY-MM-DD) or epoch seconds/ms.
    until: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimArgs {
    /// Capability, finding ID or canonical part being implemented.
    scope: String,
    /// Agent/session identifier holding the claim.
    agent: String,
    /// Why this work is claimed.
    reason: String,
    /// Lease seconds (default 3600).
    ttl: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseArgs {
    /// Claimed scope.
    scope: String,
    /// Agent/session that holds the claim.
    agent: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LedgerArgs {
    /// Newest entries to show; omit for the default depth.
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotifyArgs {
    /// Repo name or path prefix; omit for all open high-impact findings.
    target: Option<String>,
    /// List what would be filed without running the command.
    dry_run: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProofArgs {
    /// Repo name; omit in a single-root store.
    repo: Option<String>,
    /// Shell command run in the repo root (tests/checks).
    command: String,
    /// Ignore a cached result and run again.
    no_cache: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignPlanArgs {
    /// Campaign name/ID.
    name: String,
    /// Repo name or path prefix; omit for all trees.
    target: Option<String>,
    /// Rename target as OLD=NEW (one mechanical rewrite across matching trees).
    rename: Option<String>,
    /// Rule to plan from (currently reuse.duplicate-shape).
    rule: Option<String>,
    /// Proof/test command to run on each tree after applying behavior-changing items.
    proof: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignApplyArgs {
    /// Campaign name/ID.
    name: String,
    /// Apply behavior-changing items without tests or proof, labelled unproven.
    allow_unproven: Option<bool>,
    /// Report what would happen without writing or changing status.
    dry_run: Option<bool>,
    /// Absolute path of the checkout you work in. Needed when the repo has more than one checkout and no path here
    /// is absolute.
    dir: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignStatusArgs {
    /// Campaign name/ID; omit to list all campaigns.
    name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignNameArgs {
    /// Campaign name/ID.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditArgs {
    /// Repo name in a workspace store; omit in a single-root store.
    repo: Option<String>,
    /// Repo-relative path of the file to change.
    path: String,
    /// Exact text to replace; must occur once unless replace_all.
    old: String,
    /// Replacement text.
    new: String,
    /// Replace every occurrence of old instead of requiring exactly one.
    replace_all: Option<bool>,
    /// Why a newly written part shaped like an existing one is different; recorded as a miss receipt.
    receipt: Option<String>,
    /// Validate and report without writing.
    dry_run: Option<bool>,
    /// Optional agent/session id recorded in the shared ledger.
    agent: Option<String>,
    /// Absolute path of the checkout you work in. Needed when the repo has more than one checkout and no path here
    /// is absolute.
    dir: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddArgs {
    /// Repo name in a workspace store; omit in a single-root store.
    repo: Option<String>,
    /// Repo-relative path of a new file, or an existing file to add source to.
    path: String,
    /// Source text to add (new file content, or part source).
    source: String,
    /// Part address to insert after ([repo:]path:line or name); default for an existing file is the end.
    after: Option<String>,
    /// Why a newly written part shaped like an existing one is different; recorded as a miss receipt.
    receipt: Option<String>,
    /// Validate and report without writing.
    dry_run: Option<bool>,
    /// Optional agent/session id recorded in the shared ledger.
    agent: Option<String>,
    /// Absolute path of the checkout you work in. Needed when the repo has more than one checkout and no path here
    /// is absolute.
    dir: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplaceArgs {
    /// Part address: [repo:]path:line, [repo:]path:name or (qualified) name.
    at: String,
    /// New source of the whole part.
    source: String,
    /// Why a newly written part shaped like an existing one is different; recorded as a miss receipt.
    receipt: Option<String>,
    /// Validate and report without writing.
    dry_run: Option<bool>,
    /// Optional agent/session id recorded in the shared ledger.
    agent: Option<String>,
    /// Absolute path of the checkout you work in. Needed when the repo has more than one checkout and no path here
    /// is absolute.
    dir: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameArgs {
    /// Part address: [repo:]path:line, [repo:]path:name or (qualified) name.
    at: String,
    /// New identifier name.
    new: String,
    /// Validate and report without writing.
    dry_run: Option<bool>,
    /// Optional agent/session id recorded in the shared ledger.
    agent: Option<String>,
    /// Absolute path of the checkout you work in. Needed when the repo has more than one checkout and no path here
    /// is absolute.
    dir: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteArgs {
    /// Part address: [repo:]path:line, [repo:]path:name or (qualified) name.
    at: String,
    /// Why remaining callers are safe or will be updated; recorded as a receipt.
    receipt: Option<String>,
    /// Validate and report without writing.
    dry_run: Option<bool>,
    /// Optional agent/session id recorded in the shared ledger.
    agent: Option<String>,
    /// Absolute path of the checkout you work in. Needed when the repo has more than one checkout and no path here
    /// is absolute.
    dir: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveArgs {
    /// Part address: [repo:]path:line, [repo:]path:name or (qualified) name.
    at: String,
    /// Destination file path, in the same tree.
    path: String,
    /// Why callers/imports are safe or will be updated; recorded as a receipt.
    receipt: Option<String>,
    /// Validate and report without writing.
    dry_run: Option<bool>,
    /// Optional agent/session id recorded in the shared ledger.
    agent: Option<String>,
    /// Absolute path of the checkout you work in. Needed when the repo has more than one checkout and no path here
    /// is absolute.
    dir: Option<String>,
}

/// A lookup's answer, with the line that says when it may be behind the files.
fn answered(
    store: &mut Store,
    check: bool,
    build: impl Fn(&Store) -> anyhow::Result<Answer>,
) -> anyhow::Result<String> {
    let (mut out, behind) = fresh::answer(store, check, build)?;
    if let Some(line) = behind {
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

/// How current the index must be before an answer.
#[derive(Clone, Copy)]
enum Fresh {
    /// As it is: the answer reads git or checks what it needs itself.
    Kept,
    All,
}

impl Fresh {
    fn apply(self, store: &mut Store) -> anyhow::Result<()> {
        match self {
            Fresh::Kept => Ok(()),
            Fresh::All => store.refresh().map(|_| ()),
        }
    }
}

impl Server {
    /// The workspace's depth, also for an answer read from a worktree.
    fn depth(&self) -> Option<usize> {
        let store = match self.store.lock() {
            Ok(s) => s,
            Err(p) => p.into_inner(),
        };
        crate::query::depth(&store).ok()
    }

    fn with_store<F: FnOnce(&mut Store) -> anyhow::Result<String>>(
        &self,
        refresh: Fresh,
        mentions: &[&str],
        f: F,
    ) -> String {
        let mut store = match self.store.lock() {
            Ok(s) => s,
            Err(p) => p.into_inner(),
        };
        store.activate_mentions(mentions);
        let run = refresh.apply(&mut store).and_then(|_| f(&mut store));
        // The server is stopped by a signal as often as not: the backup copy cannot wait for the store to close.
        store.keep_facts();
        let out = run.unwrap_or_else(|e| format!("error: {e:#}\n"));
        match self.note.lock().ok().and_then(|mut n| n.take()) {
            Some(note) => note + &out,
            None => out,
        }
    }

    fn with_mentions<F: FnOnce(&mut Store) -> anyhow::Result<String>>(
        &self,
        mentions: &[&str],
        f: F,
    ) -> String {
        self.with_store(Fresh::All, mentions, f)
    }

    /// The store of the worktree a lookup is about, see `worktree::answering`.
    fn worktree(
        &self,
        targets: &mut [&mut String],
        repo: &mut Option<String>,
        whole_repo: bool,
    ) -> anyhow::Result<Option<(Store, String)>> {
        if !self.worktrees {
            return Ok(None);
        }
        let store = match self.store.lock() {
            Ok(s) => s,
            Err(p) => p.into_inner(),
        };
        let here = std::env::current_dir().ok();
        crate::worktree::answering(&store, here.as_deref(), targets, repo, whole_repo)
    }

    /// Answer a lookup from the worktree's store when it is about one, else from the server's. It checks what it
    /// needs of the index itself.
    fn read<F: FnOnce(&mut Store) -> anyhow::Result<String>>(
        &self,
        worktree: anyhow::Result<Option<(Store, String)>>,
        mentions: &[&str],
        f: F,
    ) -> String {
        match worktree {
            Ok(None) => self.with_store(Fresh::Kept, mentions, f),
            Ok(Some((mut store, head))) => {
                head + &f(&mut store).unwrap_or_else(|e| format!("error: {e:#}\n"))
            }
            Err(e) => format!("error: {e:#}\n"),
        }
    }

    fn run_change(&self, req: &crate::change::Request) -> String {
        // change::run_fresh activates the request's own mentions then refreshes once.
        self.with_store(Fresh::Kept, &[], |s| {
            Ok(crate::change::run_fresh(s, req)?.text)
        })
    }

    fn with<F: FnOnce(&mut Store) -> anyhow::Result<String>>(&self, f: F) -> String {
        self.with_mentions(&[], f)
    }
}

#[tool_router]
impl Server {
    pub fn new(store: Store) -> Self {
        Server {
            store: Mutex::new(store),
            worktrees: false,
            note: Mutex::new(None),
            tool_router: Self::tool_router(),
        }
    }

    /// Offer only these tools: the rest are neither listed nor callable.
    fn offer(&mut self, tools: &Toolset) {
        let names: Vec<_> = self.tool_router.map.keys().cloned().collect();
        for name in names.iter().filter(|n| !tools.has(n)) {
            self.tool_router.remove_route(name);
        }
    }

    #[tool(
        description = "Search public repos you did not write (added with `brickyard references add`), to see how others solved a problem. Use before building something new or choosing an approach, not for your own code (that is find). The best hit of each repo comes first, with commit, licence, topics and a link.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn references_find(&self, Parameters(a): Parameters<ReferencesFindArgs>) -> String {
        references(|r| {
            let opts = FindOpts {
                lang: a.lang,
                repo: a.repo,
                limit: a.limit,
                ..Default::default()
            };
            r.find(&a.query, &opts, &Vec::from_iter(a.topic), false)
        })
    }

    #[tool(
        description = "Source of one hit from references_find, with its licence. Read for ideas when the licence is copyleft or unknown.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn references_show(&self, Parameters(a): Parameters<ReferencesShowArgs>) -> String {
        references(|r| r.show(&a.at, false))
    }

    #[tool(
        description = "The repos references_find searches, with topics, commit and licence.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn references_list(&self, Parameters(a): Parameters<ReferencesListArgs>) -> String {
        references(|r| {
            let table = r.list(&Vec::from_iter(a.topic))?;
            Ok(format!("{}\n{table}", crate::references::OUTSIDE))
        })
    }

    #[tool(
        description = "Find existing code parts (functions, methods, types) by what they do. Call this before writing a new function. In query, say what the part should do and add the words its code probably uses (likely function name parts, synonyms of the main verb and noun). One line per part: [repo:]path:lines kind name signature; the repo prefix appears when several repos are indexed. It searches every indexed repo: reuse a hit before writing a new one.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn find(&self, Parameters(a): Parameters<FindArgs>) -> String {
        let mention = a.repo.clone().unwrap_or_default();
        self.with_store(Fresh::Kept, &[&mention], |s| {
            let here = std::env::current_dir().ok();
            let opts = FindOpts {
                kind: a.kind,
                lang: a.lang,
                repo: a.repo,
                limit: a.limit,
                here: here.and_then(|d| s.repo_at(&d).map(str::to_string)),
                ..Default::default()
            };
            answered(s, true, |s| {
                let hits = query::find(s, &a.query, &opts)?;
                let weak = query::none_fits(s, &a.query, &hits)?;
                Ok(Answer {
                    text: match crate::indexed::nothing(s)? {
                        Some(none) if hits.is_empty() => none,
                        _ => query::found(s, &hits, &opts, weak)?,
                    },
                    used: query::files_of(&hits),
                    missed: hits.is_empty() || weak,
                })
            })
        })
    }

    #[tool(
        description = "Change code by replacing exact text in a file (prefer this over editing files by hand). Refuses syntax errors and new parts shaped like an existing part (receipt passes and records why); answers with changed parts, callers, tests and the refreshed index.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn edit(&self, Parameters(a): Parameters<EditArgs>) -> String {
        let req = crate::change::Request {
            op: "edit".into(),
            repo: a.repo,
            path: Some(a.path),
            old: Some(a.old),
            new: Some(a.new),
            replace_all: a.replace_all.unwrap_or(false),
            receipt: a.receipt,
            agent: a.agent,
            dry_run: a.dry_run.unwrap_or(false),
            dir: a.dir,
            ..Default::default()
        };
        self.run_change(&req)
    }

    #[tool(
        description = "Add code: create a file, or insert source after a part (default end of an existing file). Same immediate checks and feedback as edit: syntax diagnostics, duplicate-shape refusal, changed parts, callers and tests.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn add(&self, Parameters(a): Parameters<AddArgs>) -> String {
        let req = crate::change::Request {
            op: "add".into(),
            repo: a.repo,
            path: Some(a.path),
            source: Some(a.source),
            after: a.after,
            receipt: a.receipt,
            agent: a.agent,
            dry_run: a.dry_run.unwrap_or(false),
            dir: a.dir,
            ..Default::default()
        };
        self.run_change(&req)
    }

    #[tool(
        description = "Replace one whole part by address ([repo:]path:line or qualified name) with new source. Same immediate checks and feedback as edit: syntax diagnostics, duplicate-shape refusal, changed parts, callers and tests.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn replace(&self, Parameters(a): Parameters<ReplaceArgs>) -> String {
        let req = crate::change::Request {
            op: "replace".into(),
            at: Some(a.at),
            source: Some(a.source),
            receipt: a.receipt,
            agent: a.agent,
            dry_run: a.dry_run.unwrap_or(false),
            dir: a.dir,
            ..Default::default()
        };
        self.run_change(&req)
    }

    #[tool(
        description = "Rename one part by address and update its exact callers and imports in the same tree. Refuses collisions and syntax errors; answers with changed files, callers, tests and open findings.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn rename(&self, Parameters(a): Parameters<RenameArgs>) -> String {
        let req = crate::change::Request {
            op: "rename".into(),
            at: Some(a.at),
            new: Some(a.new),
            agent: a.agent,
            dry_run: a.dry_run.unwrap_or(false),
            dir: a.dir,
            ..Default::default()
        };
        self.run_change(&req)
    }

    #[tool(
        description = "Delete one part by address. Callers refuse unless a receipt says why they are safe; refuses syntax errors and nested parts; answers with changed file, callers, tests and open findings.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn delete(&self, Parameters(a): Parameters<DeleteArgs>) -> String {
        let req = crate::change::Request {
            op: "delete".into(),
            at: Some(a.at),
            receipt: a.receipt,
            agent: a.agent,
            dry_run: a.dry_run.unwrap_or(false),
            dir: a.dir,
            ..Default::default()
        };
        self.run_change(&req)
    }

    #[tool(
        name = "move",
        description = "Move one part, or a top-level constant, to another file in the same tree. In TypeScript and JavaScript the imports follow: both files, every importer, re-export and barrel, and private helpers only the part uses go along; when that is not safe it says what to move first and writes nothing. In other languages callers refuse unless a receipt says why they are safe. Importers by package name are not followed: run the type check. Validates the files, refreshes the index and reports open findings.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn move_part(&self, Parameters(a): Parameters<MoveArgs>) -> String {
        let req = crate::change::Request {
            op: "move".into(),
            at: Some(a.at),
            path: Some(a.path),
            receipt: a.receipt,
            agent: a.agent,
            dry_run: a.dry_run.unwrap_or(false),
            dir: a.dir,
            ..Default::default()
        };
        self.run_change(&req)
    }

    #[tool(
        description = "List the built-in code checks (the codex): ID, severity (invariant/policy/preference/fact), what each looks for and the next step.",
        input_schema = strict_empty_schema(), annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn rules(&self) -> String {
        self.with_mentions(&[], |s| Ok(crate::codex::rules_text(s)))
    }

    #[tool(
        description = "Run the built-in code checks (the codex) over a repo, path prefix or whole store. Returns stable-ID findings with facts and one next step; waive a finding only with a recorded reason.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn audit(&self, Parameters(a): Parameters<AuditArgs>) -> String {
        let sev = match a.severity.as_deref() {
            Some(raw) => match crate::codex::Severity::parse(raw) {
                Some(s) => Some(s),
                None => {
                    return format!(
                        "error: unknown severity {raw:?}; use invariant, policy, preference or fact"
                    );
                }
            },
            None => None,
        };
        self.with_mentions(&[a.target.as_deref().unwrap_or("")], |s| {
            Ok(crate::codex::render_audit(
                &crate::codex::audit(s, a.target.as_deref(), sev)?,
                a.page.unwrap_or(1),
            ))
        })
    }

    #[tool(
        description = "A task in plain words: the closest existing parts with their callers, so you reuse instead of rewriting. A path or part name: codex rules, matching parts and open findings. Call before writing or planning a change.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn context(&self, Parameters(a): Parameters<ContextArgs>) -> String {
        self.with_mentions(&[&a.target], |s| crate::codex::context(s, &a.target))
    }

    #[tool(
        description = "Record a bug with symptom, repro, stack trace and links to paths or finding IDs. Returns a stable bug ID used by correlate and bug_show.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn bug_add(&self, Parameters(a): Parameters<BugAddArgs>) -> String {
        let mentions = [
            a.repo.clone().unwrap_or_default(),
            a.path.clone().unwrap_or_default(),
        ];
        let refs: Vec<&str> = mentions.iter().map(String::as_str).collect();
        self.with_mentions(&refs, |s| {
            crate::triage::bug_add(
                s,
                crate::triage::NewBug {
                    title: a.title,
                    symptom: a.symptom.unwrap_or_default(),
                    repro: a.repro.unwrap_or_default(),
                    stack: a.stack.unwrap_or_default(),
                    repo: a.repo,
                    path: a.path,
                    findings: a.findings.unwrap_or_default(),
                },
            )
        })
    }

    #[tool(
        description = "List bugs, open by default, with ID, status, title and place.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn bug_list(&self, Parameters(a): Parameters<BugListArgs>) -> String {
        self.with(|s| crate::triage::bug_list(s, a.status.as_deref()))
    }

    #[tool(
        description = "Show one bug with symptom, repro, stack trace, linked paths/findings and fix proof.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn bug_show(&self, Parameters(a): Parameters<BugShowArgs>) -> String {
        self.with(|s| crate::triage::bug_show(s, &a.id))
    }

    #[tool(
        description = "Close a bug, optionally recording a proof key/note and linking changed parts. Refuses a recorded failed proof key.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn bug_close(&self, Parameters(a): Parameters<BugCloseArgs>) -> String {
        self.with(|s| {
            crate::triage::bug_close(s, &a.id, a.proof.as_deref(), &a.parts.unwrap_or_default())
        })
    }

    #[tool(
        description = "Correlate a bug, finding, raw stack trace text or indexed path with deterministic evidence: exact parts, callers, tests, open codex/imported findings, duplicate-shape siblings, ledger history, failed proofs and related bugs. Shows facts, not scores.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn correlate(&self, Parameters(a): Parameters<CorrelateArgs>) -> String {
        let stack = a.stack.filter(|s| !s.trim().is_empty());
        let mentions = [
            a.repo.clone().unwrap_or_default(),
            a.target.clone().unwrap_or_default(),
        ];
        let refs: Vec<&str> = mentions.iter().map(String::as_str).collect();
        self.with_mentions(&refs, |s| {
            crate::triage::correlate(
                s,
                &crate::triage::CorrelateOpts {
                    target: a.target,
                    repo: a.repo,
                    stack,
                    allow_file_inputs: false,
                },
            )
        })
    }

    #[tool(
        description = "Import findings from another checker's JSON report; stores stable external finding IDs for correlate and findings_list. Does not duplicate the checker's rules.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn findings_import(&self, Parameters(a): Parameters<FindingsImportArgs>) -> String {
        self.with_mentions(&[a.repo.as_deref().unwrap_or("")], |s| {
            crate::triage::import_findings(s, &a.source, a.repo.as_deref(), &a.json)
        })
    }

    #[tool(
        description = "List imported external findings by source, repo or path.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn findings_list(&self, Parameters(a): Parameters<FindingsListArgs>) -> String {
        self.with(|s| {
            crate::triage::list_findings(
                s,
                a.source.as_deref(),
                a.repo.as_deref(),
                a.path.as_deref(),
            )
        })
    }

    #[tool(
        description = "Create a root-cause group from explicit bug/finding members; starts as candidate.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn group_create(&self, Parameters(a): Parameters<GroupCreateArgs>) -> String {
        self.with(|s| {
            crate::triage::group_create(
                s,
                &a.title,
                &a.bugs.unwrap_or_default(),
                &a.findings.unwrap_or_default(),
            )
        })
    }

    #[tool(
        description = "Add bugs and/or findings to an existing root-cause group.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn group_add(&self, Parameters(a): Parameters<GroupAddArgs>) -> String {
        self.with(|s| {
            crate::triage::group_add(
                s,
                &a.id,
                &a.bugs.unwrap_or_default(),
                &a.findings.unwrap_or_default(),
            )
        })
    }

    #[tool(
        description = "Label a root-cause group candidate, confirmed or rejected, optionally with a proof key; refuses a failed proof key.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn group_label(&self, Parameters(a): Parameters<GroupLabelArgs>) -> String {
        self.with(|s| crate::triage::group_label(s, &a.id, &a.status, a.proof.as_deref()))
    }

    #[tool(
        description = "Show one root-cause group with status, proof and member bugs/findings.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn group_show(&self, Parameters(a): Parameters<GroupShowArgs>) -> String {
        self.with(|s| crate::triage::group_show(s, &a.id))
    }

    #[tool(
        description = "List root-cause groups, optionally filtered by status.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn group_list(&self, Parameters(a): Parameters<GroupListArgs>) -> String {
        self.with(|s| crate::triage::group_list(s, a.status.as_deref()))
    }

    #[tool(
        description = "Import per-test failures from JUnit XML or JSON so correlate can link failing tests to parts and bugs; or a runner's `results` rows, read back with test_result.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn tests_import(&self, Parameters(a): Parameters<TestsImportArgs>) -> String {
        self.with_mentions(&[a.repo.as_deref().unwrap_or("")], |s| {
            crate::triage::import_test_failures(s, a.repo.as_deref(), &a.json)
        })
    }

    #[tool(
        description = "One answer per test file: did it already pass, what did it read, what did it cost, why would it run again. From the report its runner imported (tests_import, `results` rows).",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn test_result(&self, Parameters(a): Parameters<TestResultArgs>) -> String {
        self.with(|s| crate::results::answer(s, &a.test, a.repo.as_deref(), a.reads))
    }

    #[tool(
        description = "Import line coverage from LCOV or JSON so correlate can show covered lines and coverage gaps for matched parts.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn coverage_import(&self, Parameters(a): Parameters<CoverageImportArgs>) -> String {
        self.with_mentions(&[a.repo.as_deref().unwrap_or("")], |s| {
            crate::triage::import_coverage(s, a.repo.as_deref(), &a.json)
        })
    }

    #[tool(
        description = "Refresh git churn and co-change facts from local repository history for correlate hotspots.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn history_refresh(&self, Parameters(a): Parameters<HistoryRefreshArgs>) -> String {
        self.with_mentions(&[a.repo.as_deref().unwrap_or("")], |s| {
            crate::triage::history_refresh(s, a.repo.as_deref(), a.limit)
        })
    }

    #[tool(
        description = "Record a waiver for one finding ID with a reason. Waivers are visible in audit/context; invariants must be fixed, not waived.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn waive(&self, Parameters(a): Parameters<WaiveArgs>) -> String {
        self.with(|s| crate::codex::waive_until(s, &a.finding, &a.reason, a.until.as_deref()))
    }

    #[tool(
        description = "Claim a capability, finding or canonical part with a lease and reason before implementing it. Another agent's active claim refuses; leases expire.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn claim(&self, Parameters(a): Parameters<ClaimArgs>) -> String {
        self.with(|s| crate::coord::claim(s, &a.scope, &a.agent, &a.reason, a.ttl))
    }

    #[tool(
        description = "Release your claim on a scope.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn release(&self, Parameters(a): Parameters<ReleaseArgs>) -> String {
        self.with(|s| crate::coord::release(s, &a.scope, &a.agent))
    }

    #[tool(description = "List active claims/leases with holder, reason and expiry.",
        input_schema = strict_empty_schema(), annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn claims(&self) -> String {
        self.with(|s| crate::coord::claims(s))
    }

    #[tool(
        description = "List the shared ledger of applied changes, refusals, waivers, claims and campaign events so agents learn what others did without transcripts.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn ledger(&self, Parameters(a): Parameters<LedgerArgs>) -> String {
        self.with(|s| crate::coord::ledger(s, a.limit))
    }

    #[tool(
        description = "File each new invariant or policy finding once, in your task tracker, by running the shell command in BRICKYARD_BOARD_CMD. Refuses when that variable is not set.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn notify(&self, Parameters(a): Parameters<NotifyArgs>) -> String {
        self.with_mentions(&[a.target.as_deref().unwrap_or("")], |s| {
            crate::codex::notify(s, a.target.as_deref(), a.dry_run.unwrap_or(false))
        })
    }

    #[tool(
        description = "Run a shell proof command in the repo root (tests/checks), caching only pass/fail, exit code and timing by tree content hash + command. Callers supply the command, so treat it as arbitrary shell execution; fresh output is returned to the caller, never cached.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn proof(&self, Parameters(a): Parameters<ProofArgs>) -> String {
        let mention = a.repo.clone().unwrap_or_default();
        self.with_mentions(&[&mention], |s| {
            let repo = match a.repo {
                Some(r) => r,
                None if s.roots.len() == 1 => s.roots[0].name.clone(),
                None => {
                    return Err(anyhow::anyhow!(
                        "proof needs repo in a workspace store; one of: {}",
                        s.roots
                            .iter()
                            .map(|r| if r.name.is_empty() { "(root)" } else { &r.name })
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            };
            Ok(crate::proof::render(&crate::proof::run(
                s,
                &repo,
                &a.command,
                a.no_cache.unwrap_or(false),
            )?))
        })
    }

    #[tool(
        description = "Plan a deterministic rewrite campaign across trees: --rename OLD=NEW or rule reuse.duplicate-shape, optional target and proof command. Returns ordered per-tree items, conflicts and proof requirements.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn campaign_plan(&self, Parameters(a): Parameters<CampaignPlanArgs>) -> String {
        let mode = match (a.rename, a.rule) {
            (Some(rn), None) => match rn.split_once('=') {
                Some((old, new)) => crate::campaign::PlanMode::Rename {
                    old: old.to_string(),
                    new: new.to_string(),
                },
                None => return format!("error: rename must be OLD=NEW, got {rn:?}\n"),
            },
            (None, Some(rule)) => crate::campaign::PlanMode::Rule { rule },
            (Some(_), Some(_)) => {
                return "error: use either rename or rule, not both\n".to_string();
            }
            (None, None) => {
                return "error: campaign plan needs rename OLD=NEW or rule\n".to_string();
            }
        };
        self.with_mentions(&[a.target.as_deref().unwrap_or("")], |s| {
            crate::campaign::plan(s, &a.name, a.target.as_deref(), mode, a.proof.as_deref())
        })
    }

    #[tool(
        description = "Apply a campaign tree by tree with rollback on refusal or proof failure. Behavior-changing items without tests/proof are blocked as unproven by default.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn campaign_apply(&self, Parameters(a): Parameters<CampaignApplyArgs>) -> String {
        self.with(|s| {
            let (text, _ok) = crate::campaign::apply(
                s,
                &a.name,
                a.allow_unproven.unwrap_or(false),
                a.dry_run.unwrap_or(false),
                a.dir.as_deref(),
                None,
            )?;
            Ok(text)
        })
    }

    #[tool(
        description = "Show campaign items, proof requirement and per-item status (planned/applied/proven/unproven/conflict), or list campaigns.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn campaign_status(&self, Parameters(a): Parameters<CampaignStatusArgs>) -> String {
        self.with(|s| crate::campaign::status(s, a.name.as_deref()))
    }

    #[tool(
        description = "Pause a campaign so apply refuses until resumed.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn campaign_pause(&self, Parameters(a): Parameters<CampaignNameArgs>) -> String {
        self.with(|s| crate::campaign::pause(s, &a.name))
    }

    #[tool(
        description = "Resume a paused campaign.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn campaign_resume(&self, Parameters(a): Parameters<CampaignNameArgs>) -> String {
        self.with(|s| crate::campaign::resume(s, &a.name))
    }

    #[tool(
        description = "List the parts that call or use a name, each marked exact or by-name, with the line that does it, and the files (tests apart) that import its module. Reads every repo, language and script that mentions the name; the last line says what was searched and what was not. Use instead of grepping for `name(` or an import.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn callers(&self, Parameters(a): Parameters<CallersArgs>) -> String {
        let (mut name, mut repo) = (a.name, a.repo);
        let worktree = self.worktree(&mut [&mut name], &mut repo, false);
        let mentions: Vec<&str> = repo.iter().chain([&name]).map(String::as_str).collect();
        let here = std::env::current_dir().ok();
        let all = a.all.unwrap_or(false);
        self.read(worktree, &mentions, |s| {
            answered(s, true, |s| {
                crate::callers::answer(s, &name, repo.as_deref(), here.as_deref(), all)
            })
        })
    }

    #[tool(
        description = "Search every text file git tracks or has not ignored (source, YAML, TOML, Markdown, shell, Dockerfiles) for literal strings, several alternatives at once, across repos; each match comes with its line number and the part, heading, key path or shell function around it. `ref` searches a commit such as origin/main without a checkout. Use instead of grep and git grep; search by what code does with find.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn text(&self, Parameters(a): Parameters<TextArgs>) -> String {
        let (mut repo, mut path) = (a.repo, a.path);
        let mut named: Vec<&mut String> = path.iter_mut().collect();
        let worktree = self.worktree(&mut named, &mut repo, false);
        let q = crate::text::Search {
            literals: a.literals,
            repo,
            path,
            ignore_case: a.ignore_case.unwrap_or(false),
            all: a.all.unwrap_or(false),
            rev: a.r#ref,
            depth: self.depth(),
        };
        let mentions: Vec<&str> = q.repo.iter().chain(&q.path).map(String::as_str).collect();
        self.read(worktree, &mentions, |s| {
            crate::text::search(s, &q, std::env::current_dir().ok().as_deref())
        })
    }

    #[tool(
        description = "Read several things in one call, instead of cat, sed -n and grep -A: a part's source by name, `path:line`, `path:from-to` line ranges of any text file, `path:name`, or a whole file by path (a source file answers with its outline: every part and constant with lines and signature). Put further targets in `also`. A name several parts share prints the likeliest and lists the rest. `ref` reads a commit such as origin/main without a checkout. Set findings to run the codex.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn show(&self, Parameters(a): Parameters<ShowArgs>) -> String {
        let mut targets = vec![a.at];
        targets.extend(a.also.unwrap_or_default());
        let mut named: Vec<&mut String> = targets.iter_mut().collect();
        let worktree = self.worktree(&mut named, &mut None, false);
        let mentions: Vec<&str> = targets.iter().map(String::as_str).collect();
        let here = std::env::current_dir().ok();
        let options = crate::lookup::Options {
            findings: a.findings.unwrap_or(false),
            rev: a.r#ref,
            here: here.as_deref(),
            depth: self.depth(),
        };
        let check = options.rev.is_none() && !crate::lookup::only_ranges(&targets);
        self.read(worktree, &mentions, |s| {
            answered(s, check, |s| crate::lookup::answer(s, &targets, &options))
        })
    }

    #[tool(
        description = "Groups of same-shape parts (clones that differ only in names and literals), most duplicated lines first.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn dups(&self, Parameters(a): Parameters<DupsArgs>) -> String {
        let all = a.all.unwrap_or(false);
        let opts = query::DupOpts {
            target: a.target,
            repo: a.repo,
            lang: a.lang,
            across: a.across.unwrap_or(false),
            all,
            group: a.group.clone(),
        };
        self.with(|s| {
            let groups = query::dups_scoped(s, &opts)?;
            Ok(match crate::indexed::nothing(s)? {
                Some(none) if groups.is_empty() => none,
                _ => query::dup_lines(&groups, all || a.group.is_some(), a.page.unwrap_or(1)),
            })
        })
    }

    #[tool(
        description = "Every implementation of a capability across the repos, built for recall: matches on any word of the query (stemmed, identifiers split), cuts nothing by score. Parts of the same or a renamed shape are one line naming their repos; then single parts with facts; parts matching only by file name come last.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn same(&self, Parameters(a): Parameters<SameArgs>) -> String {
        let opts = crate::same::SameOpts {
            repo: a.repo,
            lang: a.lang,
        };
        self.with(|s| crate::same::same(s, &a.query, &opts))
    }

    #[tool(
        description = "Everything one entry point reaches: the entry (HTTP route, CLI command, MCP tool, hook, scheduled job), the parts reached through calls, the tests that reach them and the config files touched. Without a name, lists the entry points of the target.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn feature(&self, Parameters(a): Parameters<FeatureArgs>) -> String {
        self.with(|s| crate::feature::feature(s, a.name.as_deref(), a.target.as_deref()))
    }

    #[tool(
        description = "What a repo is made of: its modules (from manifests), units (files and classes) and the imports, calls and tests edges between them, each marked exact or by-name (by-name edges are guesses from names, not types). Use before changing or reusing a part to see who calls it and which tests reach it.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn map(&self, Parameters(a): Parameters<MapArgs>) -> String {
        let mut target = a.target;
        let mut named: Vec<&mut String> = target.iter_mut().collect();
        let worktree = self.worktree(&mut named, &mut None, true);
        self.read(worktree, &[target.as_deref().unwrap_or("")], |s| {
            s.refresh()?;
            match a.page {
                Some(page) => crate::brief::map_page(s, target.as_deref(), page),
                None => crate::brief::map(s, target.as_deref()),
            }
        })
    }

    #[tool(
        description = "Re-index changed files now and report counts. Other tools already refresh first.",
        input_schema = strict_empty_schema(), annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn refresh(&self) -> String {
        self.with(|s| {
            let counts = s.refresh()?;
            Ok(format!("{counts}\n{}{}", s.unread(), query::stats(s)?))
        })
    }

    #[tool(
        description = "Design index counts by kind, level and source file, plus approvals from UI review records.",
        input_schema = strict_empty_schema(), annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn design_stats(&self) -> String {
        self.with(|s| crate::design::stats(s))
    }

    #[tool(
        description = "Find existing design tokens, components and rules by words before making a new one. Ranked by text match then facts (used_by, approved_by).",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn design_find(&self, Parameters(a): Parameters<DesignFindArgs>) -> String {
        self.with_mentions(&[a.repo.as_deref().unwrap_or("")], |s| {
            Ok(crate::design::find(s, &a.query, a.kind.as_deref(), a.repo.as_deref(), a.limit)?.1)
        })
    }

    #[tool(
        description = "Show one design part by name with its facts and copy count.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn design_show(&self, Parameters(a): Parameters<DesignShowArgs>) -> String {
        self.with_mentions(&[&a.at], |s| crate::design::show(s, &a.at))
    }

    #[tool(
        description = "Map design levels (tokens, components, patterns) for one product or path.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn design_map(&self, Parameters(a): Parameters<DesignMapArgs>) -> String {
        self.with_mentions(&[a.target.as_deref().unwrap_or("")], |s| {
            crate::design::map(s, a.target.as_deref())
        })
    }

    #[tool(
        description = "Duplicate design tokens/components/patterns across products by shape, with facts. Use before starting a UI consolidation.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn design_dups(&self, Parameters(a): Parameters<DesignDupsArgs>) -> String {
        self.with(|s| crate::design::dups(s, a.kind.as_deref()))
    }

    #[tool(
        description = "Every design implementation of one capability grouped by shape, with facts and source paths.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn design_same(&self, Parameters(a): Parameters<DesignSameArgs>) -> String {
        self.with(|s| crate::design::same(s, &a.query, a.kind.as_deref()))
    }

    #[tool(
        description = "Check changed or staged files for a new design part that copies an existing token, component or pattern. A miss receipt records why a candidate is different and lets it pass.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn design_guard(&self, Parameters(a): Parameters<DesignGuardArgs>) -> String {
        let files: Vec<std::path::PathBuf> = a
            .files
            .unwrap_or_default()
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
        let mentions: Vec<String> = files
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let refs: Vec<&str> = mentions.iter().map(String::as_str).collect();
        self.with_mentions(&refs, |s| {
            let (text, _ok) = crate::design::guard(s, &files, false, a.receipt.as_deref())?;
            Ok(text)
        })
    }

    #[tool(
        description = "Copy a part and all it needs (helpers, types, packages, tests, licence) into a project of the same language, or get a porting brief for another. Names it cannot resolve are listed, never guessed, and nothing from the source is run. Try dry_run first.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn take(&self, Parameters(a): Parameters<TakeArgs>) -> String {
        let mut options = take::Options::into(&a.into);
        options.dry_run = a.dry_run.unwrap_or(false);
        options.allow_copyleft = a.allow_copyleft.unwrap_or(false);
        options.allow_unresolved = a.allow_unresolved.unwrap_or(false);
        options.without = a.without.unwrap_or_default();
        options.tests = a.tests.unwrap_or(true);
        options.own = a.own;
        options.example = a.example;
        let json = a.json.unwrap_or(false);
        if a.references.unwrap_or(false) {
            return references(|r| take::answer(Origin::References(r), &a.parts, &options, json));
        }
        let mentions: Vec<&str> = a.parts.iter().map(String::as_str).collect();
        self.with_mentions(&mentions, |s| {
            take::answer(Origin::Workspace(s), &a.parts, &options, json)
        })
    }

    #[tool(
        description = "Take an existing design part into a product: places the component/token with closure, or prints a porting brief with taste rules and verdicts for another language.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn design_take(&self, Parameters(a): Parameters<DesignTakeArgs>) -> String {
        self.with_mentions(&[&a.into], |s| {
            crate::design::take(
                s,
                &a.part,
                &a.into,
                a.brief.unwrap_or(false),
                a.dir.as_deref(),
                None,
            )
        })
    }

    #[tool(
        description = "Show UI review records (verdicts and screenshots) of design parts, and whether each screenshot is out of date.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn design_verdict(&self, Parameters(a): Parameters<DesignVerdictArgs>) -> String {
        self.with_mentions(&[a.target.as_deref().unwrap_or("")], |s| {
            crate::design::verdict(s, a.target.as_deref(), a.all.unwrap_or(false))
        })
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> InitializeResult {
        InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(rmcp::model::Implementation::new(
                "brickyard",
                env!("BRICKYARD_BUILD_VERSION"),
            ))
            .with_instructions(crate::toolset::instructions(|t| {
                self.tool_router.has_route(t)
            }))
    }
}

pub async fn serve(store: Store, worktrees: bool, tools: Toolset) -> anyhow::Result<()> {
    let mut server = Server::new(store);
    server.offer(&tools);
    server.worktrees = worktrees;
    // `worktrees` is set for a server started without flags: the only one whose roots were picked for it.
    let named = !worktrees || std::env::var_os("BRICKYARD_MANIFEST").is_some();
    let note = server
        .store
        .lock()
        .ok()
        .and_then(|s| crate::indexed::takeover(named, &s.roots));
    server.note = Mutex::new(note.map(|t| t.note()));
    let service = server.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
