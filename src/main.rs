use anyhow::{Context, Result, bail};
use brickyard::fresh::{self, Answer, Background};
use brickyard::{
    query,
    references::References,
    store::Store,
    take::{self, Origin},
};
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;

#[derive(clap::Args)]
struct TakeArgs {
    /// Parts to take: a name, `repo:name` or `repo:path:line`.
    #[arg(required = true)]
    parts: Vec<String>,
    /// The project folder to take into; it may be empty or not exist yet.
    #[arg(long)]
    into: PathBuf,
    /// Print what would be taken and write nothing.
    #[arg(long)]
    dry_run: bool,
    /// Take copyleft code, whose terms the target then takes on.
    #[arg(long)]
    allow_copyleft: bool,
    /// Write although some names cannot be resolved; they are listed.
    #[arg(long)]
    allow_unresolved: bool,
    /// Stop at this name instead of following it; repeat for several.
    #[arg(long)]
    without: Vec<String>,
    /// Leave the tests behind.
    #[arg(long)]
    no_tests: bool,
    /// Copy your own code although the target could depend on it.
    #[arg(long, conflicts_with = "depend")]
    copy: bool,
    /// Add the dependency instead of a copy.
    #[arg(long)]
    depend: bool,
    /// An input, with the output wanted for it; kept in the report, not run yet.
    #[arg(long, requires = "example_output")]
    example_input: Option<String>,
    /// The output wanted for `--example-input`.
    #[arg(long, requires = "example_input")]
    example_output: Option<String>,
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
}

impl TakeArgs {
    fn answer(&self, origin: Origin) -> Result<String> {
        let mut options = take::Options::into(&self.into);
        options.dry_run = self.dry_run;
        options.allow_copyleft = self.allow_copyleft;
        options.allow_unresolved = self.allow_unresolved;
        options.without = self.without.clone();
        options.tests = !self.no_tests;
        options.own = if self.depend {
            Some(take::Own::Depend)
        } else {
            self.copy.then_some(take::Own::Copy)
        };
        options.example = self
            .example_input
            .clone()
            .zip(self.example_output.clone())
            .map(|(input, output)| take::Example { input, output });
        take::answer(origin, &self.parts, &options, self.json)
    }
}

#[derive(Parser)]
#[command(
    bin_name = "brickyard",
    version = env!("BRICKYARD_BUILD_VERSION"),
    about = "Code kept as a database of parts (functions, methods, types): find, read, check and change them"
)]
struct Cli {
    /// Repo to index; repeat it to search several repos in one store. Default: a `repos.toml` in the
    /// current directory or above it, else the current directory.
    #[arg(long, global = true)]
    root: Vec<PathBuf>,
    /// Index many repos in one store: a `repos.toml` (or $BRICKYARD_MANIFEST) whose `[[repo]]` entries give `name`,
    /// `path`, `status` and `kind = "personal"` or `"infra"`; archived ones are left out.
    #[arg(long, global = true)]
    manifest: Option<PathBuf>,
    /// Store file (default: $XDG_STATE_HOME/brickyard/<root hash>.db).
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    /// Taste ledger file (default: workspace/taste/taste.toml in the current directory or above, or $BRICKYARD_TASTE_LEDGER).
    #[arg(long, global = true, hide = true)]
    ledger: Option<PathBuf>,
    /// Skip the refresh before answering.
    #[arg(long, global = true)]
    no_refresh: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum LanguagesCmd {
    /// Each added language, the files it covers and whether its grammar is here.
    List,
    /// Try every fetched grammar on its entry's sample; exits 1 when one fails.
    Check,
    /// Download the pinned grammars that are not here yet: the named languages, or all of them.
    Fetch {
        /// Language names, as `languages list` prints them.
        names: Vec<String>,
    },
}

#[derive(Subcommand)]
enum Cmd {
    /// Re-index changed files and print what changed.
    Index {
        /// What a lookup starts: refresh unless one is already running.
        #[arg(long, hide = true)]
        background: bool,
    },
    /// Find parts by what they do.
    Find {
        /// What the part should do, then the words its code probably uses (likely parts of its name, synonyms of
        /// the main verb and noun): "refresh git remote state when no watcher runs fetch sync poll update remote
        /// tracking".
        words: Vec<String>,
        /// Only parts of this kind: fn, method, class, struct and the like.
        #[arg(long)]
        kind: Option<String>,
        /// Only this language, as `stats` names it: rust, python, go and so on.
        #[arg(long)]
        lang: Option<String>,
        /// Only this repo (workspace store).
        #[arg(long)]
        repo: Option<String>,
        /// Exact result count; default cuts at the largest score drop.
        #[arg(long)]
        limit: Option<usize>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Lines holding any of the literals, under the part around each: one call for a chain of greps.
    Text {
        /// Each argument is one literal; give alternatives as separate arguments, and put `--` before ones that
        /// start with `-`.
        #[arg(required = true)]
        literals: Vec<String>,
        /// Only this repo; without it the current directory's repo answers when it has a match.
        #[arg(long)]
        repo: Option<String>,
        /// Only this file, directory or file name.
        #[arg(long)]
        path: Option<String>,
        /// Match upper and lower case alike.
        #[arg(short, long)]
        ignore_case: bool,
        /// Print every matching line, of every repo.
        #[arg(long)]
        all: bool,
        /// Search this commit (a branch, `origin/main`, a tag, a hash) without checking it out.
        #[arg(long = "ref", value_name = "REF")]
        rev: Option<String>,
    },
    /// Parts that call or use a name (exact or by-name, as `map` marks them) and the files that import its module.
    Callers {
        /// A part, `path:line`, or a module (file name, stem or path).
        name: String,
        /// Only this repo; without it the current directory's repo answers when it defines the name.
        #[arg(long)]
        repo: Option<String>,
        /// Print every caller.
        #[arg(long)]
        all: bool,
    },
    /// Print parts, files and line ranges, several in one call: a part's name, `path`, `path:line`, `path:from-to`
    /// or `path:name`. A source file shows its outline; a name several parts share shows the likeliest.
    Show {
        /// What to print: a name, `path`, `path:line`, `path:from-to` or `path:name`, several at once.
        #[arg(required = true)]
        at: Vec<String>,
        /// Run the codex over a printed part's file and list what it finds; reads the whole repo.
        #[arg(long)]
        findings: bool,
        /// Read this commit (a branch, `origin/main`, a tag, a hash) without checking it out.
        #[arg(long = "ref", value_name = "REF")]
        rev: Option<String>,
        /// Print JSON instead of text.
        #[arg(long, conflicts_with = "rev")]
        json: bool,
    },
    /// Same-shape parts, most duplicated lines first.
    Dups {
        /// `repo`, `repo:path/prefix` or a path prefix: only groups with a copy there.
        target: Option<String>,
        /// Only groups with a copy in this repo.
        #[arg(long)]
        repo: Option<String>,
        /// Only copies in this language.
        #[arg(long)]
        lang: Option<String>,
        /// Only groups whose copies sit in two or more repos.
        #[arg(long)]
        across: bool,
        /// Print every group, not one page of them.
        #[arg(long)]
        all: bool,
        /// The members of the group whose shape hash starts with this prefix (see --json).
        #[arg(long)]
        group: Option<String>,
        /// Which page of a long answer to print.
        #[arg(long, default_value_t = 1)]
        page: usize,
        /// Print every group as JSON instead of one page of text.
        #[arg(long, conflicts_with = "page")]
        json: bool,
    },
    /// Every implementation of a capability across repos, grouped by shape, with facts. Favours recall: any
    /// query word matches, nothing is cut by score.
    Same {
        /// What the capability does, in plain words: any word matches after stemming and splitting identifiers.
        words: Vec<String>,
        /// Only parts in this repo.
        #[arg(long)]
        repo: Option<String>,
        /// Only parts in this language.
        #[arg(long)]
        lang: Option<String>,
    },
    /// Everything one entry point (route, CLI command, MCP tool, hook, job) reaches: parts, tests, config.
    /// No name: list the entry points of the target.
    Feature {
        /// An entry point name or path word; without it, every entry point is listed.
        name: Vec<String>,
        /// A repo name, `repo:path/prefix` or a path prefix to look in.
        #[arg(long)]
        target: Option<String>,
    },
    /// Files and parts per language.
    Stats,
    /// Levels of a repo: modules, units, and the imports, calls and tests edges, each exact or by-name.
    /// Target: a repo name, `repo:path/prefix` or a path prefix; none lists the repos of a workspace store.
    Map {
        /// A folder, a file, a repo name or `repo:path`; without it everything indexed.
        target: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Print every module, unit and edge, however long; without it a long map shows folders and counts.
        #[arg(long)]
        all: bool,
        /// With --all or --json: print it even when it is larger than 50 MB.
        #[arg(long)]
        large: bool,
    },
    /// Recall of find on a labelled set; exits 1 below the baseline.
    Eval {
        /// TOML file of `[[case]]` entries, each with `query` (words to search) and `expect` (the part it should find).
        labels: PathBuf,
        /// JSON file of an earlier run, written by `--write-baseline`, to compare with.
        #[arg(long)]
        baseline: Option<PathBuf>,
        /// Write this run as the new baseline.
        #[arg(long, requires = "baseline")]
        write_baseline: bool,
    },
    /// Send a JSON change request (edit, add or replace) and print the immediate result.
    /// Reads the request from FILE, or from stdin when omitted or `-`; exit 1 when refused.
    Change {
        /// File with the JSON request; `-` or nothing reads stdin.
        file: Option<PathBuf>,
        /// Validate and report without writing (overrides the request's dry_run).
        #[arg(long)]
        dry_run: bool,
    },
    /// Run the built-in code checks (the codex, see `rules`). Exits 1 while open findings remain.
    Audit {
        /// A folder, a repo name or `repo:path`; without it everything indexed.
        target: Option<String>,
        /// Only findings of this severity: invariant, policy, preference or fact.
        #[arg(long)]
        severity: Option<String>,
        /// Which page of a long answer to print.
        #[arg(long, default_value_t = 1)]
        page: usize,
        /// Print every finding as JSON instead of one page of text.
        #[arg(long, conflicts_with = "page")]
        json: bool,
    },
    /// A path or part name: rules, matching parts and open findings. A task in plain words: the closest existing
    /// parts. With `--task` or `--name` it only reads the index, fast enough to ask before a write.
    Context {
        /// A path, or the words of the task.
        target: Vec<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// What is about to be written, in plain words.
        #[arg(long, conflicts_with = "target")]
        task: Option<String>,
        /// The name of a function about to be written; repeatable.
        #[arg(long, conflicts_with = "target")]
        name: Vec<String>,
        /// The repo you work in: its parts rank higher.
        #[arg(long, conflicts_with = "target")]
        repo: Option<String>,
        /// The file being written, absolute or relative to `--repo`.
        #[arg(long, conflicts_with = "target")]
        path: Option<PathBuf>,
        /// Only parts of this language; taken from `--path` when not given.
        #[arg(long, conflicts_with = "target")]
        lang: Option<String>,
        /// The new text is on stdin, for the practices that look at it.
        #[arg(long, conflicts_with = "target")]
        code_stdin: bool,
    },
    /// Add, list, show or close a bug record linked to paths, findings and proofs.
    Bug {
        #[command(subcommand)]
        cmd: BugCmd,
    },
    /// Correlate a bug, finding, stack trace or path with parts, callers, tests, findings, duplicates, ledger and proofs.
    Correlate {
        /// A bug ID, a finding ID, a path or a piece of a stack trace.
        target: Option<String>,
        /// Repo name when paths/stack frames need disambiguating in a workspace store.
        #[arg(long)]
        repo: Option<String>,
        /// Read a stack trace from this file instead of embedding it in target.
        #[arg(long)]
        stack: Option<PathBuf>,
    },
    /// Import findings from another checker (JSON) or list them.
    Findings {
        #[command(subcommand)]
        cmd: FindingsCmd,
    },
    /// Root-cause groups: create, add members, label candidate/confirmed/rejected, show or list.
    Group {
        #[command(subcommand)]
        cmd: GroupCmd,
    },
    /// Import per-test failures (JUnit XML or JSON) as structured facts.
    Tests {
        #[command(subcommand)]
        cmd: TestsCmd,
    },
    /// Import line coverage (LCOV or JSON) as structured facts.
    Coverage {
        #[command(subcommand)]
        cmd: CoverageCmd,
    },
    /// Refresh git churn and co-change facts from local history.
    History {
        #[command(subcommand)]
        cmd: HistoryCmd,
    },
    /// List the built-in code checks (the codex): severity, what each looks for and the next step.
    Rules,
    /// Record a waiver for one finding ID with a reason.
    Waive {
        /// Finding ID, as `audit` prints it.
        finding: String,
        /// Why the finding stays.
        #[arg(long)]
        reason: String,
        /// Optional expiry date (YYYY-MM-DD) or epoch seconds/ms.
        #[arg(long)]
        until: Option<String>,
    },
    /// Reserve a piece of work so parallel agents do not do it twice; the claim expires.
    Claim {
        /// What is claimed: a capability in your words, a finding ID or a part.
        scope: String,
        /// Name of the agent or person claiming.
        #[arg(long)]
        agent: String,
        /// What the claim is for.
        #[arg(long)]
        reason: String,
        /// Lease seconds (default 3600).
        #[arg(long)]
        ttl: Option<i64>,
    },
    /// Release one of your claims (see `claim`).
    Release {
        /// The claimed scope, as `claims` lists it.
        scope: String,
        /// Name the claim was made under.
        #[arg(long)]
        agent: String,
    },
    /// List active claims and their expiry times.
    Claims,
    /// List the shared log of changes, refusals, waivers, claims and campaign steps.
    Ledger {
        /// Only the latest N entries.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// File each new invariant or policy finding with your own command ($BRICKYARD_BOARD_CMD), once per finding.
    Notify {
        /// A folder, a repo name or `repo:path`; without it everything indexed.
        target: Option<String>,
        /// List what would be filed; runs no command.
        #[arg(long)]
        dry_run: bool,
    },
    /// Run a repository proof command (tests/checks), cached by content hash + command; exits 1 on failure.
    Proof {
        /// Repo name; omit in a single-root store.
        #[arg(long)]
        repo: Option<String>,
        /// Shell command run in the repo root.
        #[arg(long)]
        command: String,
        /// Ignore a cached result and run again.
        #[arg(long)]
        no_cache: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Rewrite campaigns: one rename or clean-up across many repos, rolled back per repo when its test command fails.
    Campaign {
        #[command(subcommand)]
        cmd: CampaignCmd,
    },
    /// Design domain: tokens, components, patterns and rules from DESIGN.md, CSS and code.
    Design {
        #[command(subcommand)]
        cmd: DesignCmd,
    },
    /// Public repos you did not write, to read how others solved a problem; kept apart ($BRICKYARD_REFERENCES).
    References {
        #[command(subcommand)]
        cmd: ReferencesCmd,
    },
    /// What a diff brought in, on its changed lines: a copy of an existing function, a copy left behind, a weak test.
    /// Warns only. Reads the index as it is and keeps one row per finding. Exit 0: checked. 3: not checked.
    Check {
        /// The repo's main checkout, a linked worktree of it, or a folder inside one.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// The commit the change is compared with, from where the two part.
        #[arg(long)]
        base: String,
        /// The commit to read. Without it: the files as they are, uncommitted and new ones included.
        #[arg(long)]
        head: Option<String>,
        /// `ship` before the change is sent, `merge` after it landed: a finding still there then counts as ignored.
        #[arg(long, value_enum)]
        at: CheckStage,
        /// The change's branch, whose findings this run may close. At ship: the one checked out.
        #[arg(long)]
        branch: Option<String>,
        /// Keep no row.
        #[arg(long)]
        no_record: bool,
        /// Print the findings as JSON.
        #[arg(long)]
        json: bool,
    },
    /// For each function a change added to one file, the existing one that seems to do the same job. Reads the store
    /// as it is: no refresh, no write.
    Twins {
        /// The changed file, as it is now.
        file: PathBuf,
        /// Its text before the change (`-` reads stdin); left out, every function of the file is new.
        #[arg(long)]
        old: Option<PathBuf>,
        /// Every candidate with its score, not only the best one above the line.
        #[arg(long)]
        all: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Copy a part and all it needs (helpers, packages, tests, licence) into a project.
    Take(TakeArgs),
    /// MCP server on stdio.
    Mcp {
        /// Which tools to offer: all, or groups joined by commas: core, read, write, checks, references,
        /// coordination, campaigns, triage, design.
        #[arg(long, default_value = "all", value_parser = brickyard::toolset::parse)]
        tools: brickyard::toolset::Toolset,
    },
    /// Print a redacted, paste-able report for bug reports; exits 1 when a check fails. Sends nothing anywhere.
    Doctor,
    /// Languages added by configuration: what each covers, whether it works, and getting its grammar.
    Languages {
        #[command(subcommand)]
        cmd: LanguagesCmd,
    },
    /// Search a taste ledger: written likes, dislikes and rules for UI work (`--ledger` or $BRICKYARD_TASTE_LEDGER).
    Taste {
        #[command(subcommand)]
        cmd: TasteCmd,
    },
}

#[derive(Subcommand)]
enum ReferencesCmd {
    /// Add https git URLs (cloned shallow) or local folders (indexed where they are, never changed).
    Add {
        /// https git URLs or local folders.
        #[arg(required = true)]
        sources: Vec<String>,
        /// What the repo is for; repeat for several. Adding a repo again merges them.
        #[arg(long = "topic")]
        topics: Vec<String>,
        /// Where you learned about the repo: free text or a URL.
        #[arg(long)]
        from: Option<String>,
    },
    /// Name, source, commit, licence, parts, source bytes, topics and origin of each repo.
    List {
        /// Only repos with this topic; repeat for several.
        #[arg(long = "topic")]
        topics: Vec<String>,
    },
    /// Drop a repo's parts, and its clone when `add` made one.
    Remove {
        /// Repo name, as `references list` prints it.
        name: String,
    },
    /// Fetch the clones and reindex changed files; all repos without a name.
    Update {
        /// Only this repo.
        name: Option<String>,
    },
    /// Count the first-five hits of a labelled question set (eval/references.toml) against the store.
    Eval {
        /// The question set, a TOML file.
        labels: PathBuf,
    },
    /// Find parts by what they do, in reference repos only.
    Find {
        /// What the code does, in words.
        words: Vec<String>,
        /// Only parts of this kind: fn, method, class, struct and the like.
        #[arg(long)]
        kind: Option<String>,
        /// Only this language: rust, python, go and so on.
        #[arg(long)]
        lang: Option<String>,
        /// Only this repo.
        #[arg(long)]
        repo: Option<String>,
        /// Only repos with this topic; repeat for several.
        #[arg(long = "topic")]
        topics: Vec<String>,
        /// Exact result count; default cuts at the largest score drop.
        #[arg(long)]
        limit: Option<usize>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Copy a part and all it needs into a project. Its code is placed and read, never run.
    Take(TakeArgs),
    /// Show a hit with its commit and licence, by repo:path:line or name.
    Show {
        /// A `repo:path:line` or name from `references find`.
        at: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

fn references(cmd: &ReferencesCmd) -> Result<()> {
    let dir = brickyard::references::default_dir();
    // The commands that only read never write or wait; the others open the store to change it.
    if matches!(
        cmd,
        ReferencesCmd::List { .. }
            | ReferencesCmd::Eval { .. }
            | ReferencesCmd::Find { .. }
            | ReferencesCmd::Show { .. }
            | ReferencesCmd::Take(_)
    ) {
        return match References::read(&dir)? {
            Some(refs) => read_references(&refs, cmd),
            None => {
                println!("no reference repos; add one with `brickyard references add`");
                Ok(())
            }
        };
    }
    let mut refs = References::open(&dir)?;
    let report = |r: brickyard::references::Report| {
        print!("{}", r.text);
        if r.failed {
            std::process::exit(1);
        }
    };
    match cmd {
        ReferencesCmd::Add {
            sources,
            topics,
            from,
        } => report(refs.add(sources, topics, from.as_deref())?),
        ReferencesCmd::Remove { name } => report(refs.remove(name)?),
        ReferencesCmd::Update { name } => report(refs.update(name.as_deref())?),
        ReferencesCmd::List { .. }
        | ReferencesCmd::Eval { .. }
        | ReferencesCmd::Find { .. }
        | ReferencesCmd::Show { .. }
        | ReferencesCmd::Take(_) => {}
    }
    Ok(())
}

fn read_references(refs: &References, cmd: &ReferencesCmd) -> Result<()> {
    match cmd {
        ReferencesCmd::Add { .. } | ReferencesCmd::Remove { .. } | ReferencesCmd::Update { .. } => {
        }
        ReferencesCmd::List { topics } => print!("{}", refs.list(topics)?),
        ReferencesCmd::Eval { labels } => {
            let text = std::fs::read_to_string(labels)?;
            print!("{}", refs.eval(&toml::from_str(&text)?)?);
        }
        ReferencesCmd::Find {
            words,
            kind,
            lang,
            repo,
            topics,
            limit,
            json,
        } => {
            let opts = query::FindOpts {
                kind: kind.clone(),
                lang: lang.clone(),
                repo: repo.clone(),
                limit: *limit,
                ..Default::default()
            };
            print!("{}", refs.find(&words.join(" "), &opts, topics, *json)?);
        }
        ReferencesCmd::Show { at, json } => print!("{}", refs.show(at, *json)?),
        ReferencesCmd::Take(args) => print!("{}", args.answer(Origin::References(refs))?),
    }
    Ok(())
}

#[derive(Subcommand)]
enum TasteCmd {
    /// Search taste verdicts and rules by words; omit words to list entries.
    Find {
        /// Words to search for; none lists every entry.
        words: Vec<String>,
        /// Only this kind: like, dislike or rule.
        #[arg(long, value_enum)]
        kind: Option<brickyard::taste::Kind>,
        /// Only this precedence: owner-verdict or standing-rule.
        #[arg(long, value_enum)]
        precedence: Option<brickyard::taste::Precedence>,
        /// Only this scope: global or project.
        #[arg(long, value_enum)]
        scope: Option<brickyard::taste::Scope>,
        /// Only this project.
        #[arg(long)]
        project: Option<String>,
        /// Exact result count; default keeps all matches.
        #[arg(long)]
        limit: Option<usize>,
        /// Print JSON instead of one line per entry.
        #[arg(long)]
        json: bool,
    },
    /// Print one entry by id.
    Show {
        /// Entry ID, as `taste find` prints it.
        id: String,
        /// Print JSON instead of the field view.
        #[arg(long)]
        json: bool,
    },
    /// Render the structured ledger as markdown for humans.
    Render,
}

#[derive(Subcommand)]
enum BugCmd {
    /// Record a bug from a symptom, repro or stack trace.
    Add {
        /// One line that names the bug.
        title: String,
        /// What goes wrong.
        #[arg(long)]
        symptom: Option<String>,
        /// How to make it happen.
        #[arg(long)]
        repro: Option<String>,
        /// Stack trace file; parsed frames become links and correlation seeds.
        #[arg(long)]
        stack: Option<PathBuf>,
        /// Repo name (workspace store).
        #[arg(long)]
        repo: Option<String>,
        /// Repo-relative path, or `repo:path`.
        #[arg(long)]
        path: Option<String>,
        /// Existing finding ID to link as evidence (repeatable).
        #[arg(long = "finding")]
        findings: Vec<String>,
    },
    /// List open bugs by default; `--status closed` or `all` otherwise.
    List {
        /// open (default), closed or all.
        #[arg(long)]
        status: Option<String>,
    },
    /// Show one bug and its links.
    Show {
        /// Bug ID, as `bug add` printed it.
        id: String,
    },
    /// Close a bug, optionally recording a passing proof key or note.
    Close {
        /// Bug ID, as `bug add` printed it.
        id: String,
        /// Key of a passing `proof` run, or a note on how the fix was checked.
        #[arg(long)]
        proof: Option<String>,
        /// Changed part(s) to link as fix evidence: `path:line` or `repo:path:line` (repeatable).
        #[arg(long = "part")]
        parts: Vec<String>,
    },
}

#[derive(Subcommand)]
enum GroupCmd {
    /// Create a root-cause group from bug/finding members.
    Create {
        /// The shared root cause in one line.
        title: String,
        /// Bug ID to put in the group (repeatable).
        #[arg(long = "bug")]
        bugs: Vec<String>,
        /// Finding ID to put in the group (repeatable).
        #[arg(long = "finding")]
        findings: Vec<String>,
    },
    /// Add bugs and/or findings to an existing group.
    Add {
        /// Group ID, as `group create` printed it.
        id: String,
        /// Bug ID to add (repeatable).
        #[arg(long = "bug")]
        bugs: Vec<String>,
        /// Finding ID to add (repeatable).
        #[arg(long = "finding")]
        findings: Vec<String>,
    },
    /// Label a group candidate, confirmed or rejected, optionally with a proof key.
    Label {
        /// Group ID, as `group create` printed it.
        id: String,
        /// candidate, confirmed or rejected.
        #[arg(long)]
        status: String,
        /// Key of a `proof` run that backs the label.
        #[arg(long)]
        proof: Option<String>,
    },
    /// Show one group and its members.
    Show {
        /// Group ID, as `group create` printed it.
        id: String,
    },
    /// List groups, all statuses by default.
    List {
        /// Only this status: candidate, confirmed or rejected.
        #[arg(long)]
        status: Option<String>,
    },
}

#[derive(Subcommand)]
enum TestsCmd {
    /// Import per-test failures from JUnit XML or JSON, or `results` rows (FILE or `-` for stdin).
    Import {
        /// Report file, or `-` for stdin.
        file: PathBuf,
        /// Repo the results belong to, when several are indexed.
        #[arg(long)]
        repo: Option<String>,
    },
    /// Did a test file already pass, what did it read and cost, why would it run again.
    Result {
        /// Test file, by path or name.
        test: String,
        /// Repo the results belong to, when several are indexed.
        #[arg(long)]
        repo: Option<String>,
        /// Also list what its last pass read.
        #[arg(long)]
        reads: bool,
    },
}

#[derive(Subcommand)]
enum CoverageCmd {
    /// Import line coverage from LCOV or JSON (FILE or `-` for stdin).
    Import {
        /// Report file, or `-` for stdin.
        file: PathBuf,
        /// Repo the coverage belongs to, when several are indexed.
        #[arg(long)]
        repo: Option<String>,
    },
}

#[derive(Subcommand)]
enum HistoryCmd {
    /// Refresh git churn and co-change facts from local history.
    Refresh {
        /// Only this repo, when several are indexed.
        #[arg(long)]
        repo: Option<String>,
        /// Only inspect the most recent N commits.
        #[arg(long)]
        limit: Option<usize>,
    },
}

#[derive(Subcommand)]
enum FindingsCmd {
    /// Import findings (a checker's JSON report or a plain list of findings) from FILE or stdin (`-`).
    Import {
        /// Name of the checker the findings come from.
        source: String,
        /// The checker's JSON report, or `-` for stdin.
        file: PathBuf,
        /// Repo name (workspace store).
        #[arg(long)]
        repo: Option<String>,
    },
    /// List imported external findings.
    List {
        /// Only findings of this checker.
        #[arg(long)]
        source: Option<String>,
        /// Only this repo.
        #[arg(long)]
        repo: Option<String>,
        /// Only this file or folder.
        #[arg(long)]
        path: Option<String>,
    },
}

#[derive(Subcommand)]
enum CampaignCmd {
    /// Plan a mechanical campaign: --rename OLD=NEW or --rule reuse.duplicate-shape, optional scope target and proof command.
    Plan {
        /// A name for the campaign, used by `apply` and `status`.
        name: String,
        /// Repo name or path prefix; omit for all trees.
        target: Option<String>,
        /// OLD=NEW: rename a part everywhere it is used.
        #[arg(long)]
        rename: Option<String>,
        /// Plan from a codex rule instead; `reuse.duplicate-shape` is supported.
        #[arg(long)]
        rule: Option<String>,
        /// Shell command that must pass after each repo is changed.
        #[arg(long)]
        proof: Option<String>,
    },
    /// Apply a campaign tree by tree; refusals roll back that tree only.
    Apply {
        /// Campaign name, as given to `plan`.
        name: String,
        /// Apply behavior-changing items without tests/proof, labelled unproven.
        #[arg(long)]
        allow_unproven: bool,
        /// Report planned outcomes without writing or changing status.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show one campaign in full, or list all campaigns.
    Status {
        /// Campaign name; without it all campaigns are listed.
        name: Option<String>,
    },
    /// Pause a campaign so apply refuses until resumed.
    Pause {
        /// Campaign name, as given to `plan`.
        name: String,
    },
    /// Resume a paused campaign.
    Resume {
        /// Campaign name, as given to `plan`.
        name: String,
    },
}

#[derive(Subcommand)]
enum DesignCmd {
    /// Design parts, files and notes in the store.
    Stats {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Find design parts by name, value or text.
    Find {
        /// Design words or identifiers.
        words: Vec<String>,
        /// Only this kind: token, component, class, pattern or rule.
        #[arg(long)]
        kind: Option<String>,
        /// Only this repo.
        #[arg(long)]
        repo: Option<String>,
        /// Exact result count.
        #[arg(long)]
        limit: Option<usize>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Print one design part by name.
    Show {
        /// Design part name.
        #[arg(allow_hyphen_values = true)]
        at: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Design parts by level: tokens, components, patterns and rules.
    Map {
        /// A repo name or path; without it everything indexed.
        target: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Same-shape design parts (same token name or component shape); CSS classes only with --kind class.
    Dups {
        /// Only this kind: token, component, class, pattern or rule.
        #[arg(long)]
        kind: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Same-shape design parts matching a query.
    Same {
        /// Words naming the part, for example `button`.
        words: Vec<String>,
        /// Only this kind: token, component, class, pattern or rule.
        #[arg(long)]
        kind: Option<String>,
    },
    /// Refuse a new design part whose shape copies an existing one; a miss receipt lets it pass.
    Guard {
        /// Files to check (repeatable). Without this, checks staged files from git.
        #[arg(long = "file")]
        files: Vec<PathBuf>,
        /// Check staged files (default when no --file is given).
        #[arg(long)]
        staged: bool,
        /// Record a miss receipt for these candidates: why they are different, not copies.
        #[arg(long)]
        receipt: Option<String>,
    },
    /// Take a design part into a product: places code/tokens with closure, or prints a porting brief.
    Take {
        /// Part name (token, component, pattern) or pattern to port.
        #[arg(allow_hyphen_values = true)]
        part: String,
        /// Target product root name or directory.
        #[arg(long)]
        into: String,
        /// Print a porting brief instead of writing files.
        #[arg(long)]
        brief: bool,
    },
    /// Explicit values, decision rationale and external verification from DESIGN.md.
    Rationale {
        /// Words to search for; none lists everything.
        words: Vec<String>,
        /// Filter by kind: value, decision or evidence.
        #[arg(long)]
        kind: Option<String>,
    },
    /// Show UI review records (verdicts and screenshots) of design parts, and whether each screenshot is out of date.
    Verdict {
        /// Product/repo to inspect; omit for all.
        target: Option<String>,
        /// List every evidence line, not just the latest few.
        #[arg(long)]
        all: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

fn read_input(file: &std::path::Path, what: &str) -> Result<String> {
    if file.as_os_str() == "-" {
        use std::io::Read;
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        Ok(s)
    } else {
        std::fs::read_to_string(file).with_context(|| format!("read {what} {}", file.display()))
    }
}

/// Writes an answer to standard output as it is made. A reader that stops early (`| head`) ends it quietly.
fn stream(write: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    match write(&mut out).and_then(|()| Ok(out.flush()?)) {
        Err(e) if reader_left(&e) => Ok(()),
        written => written,
    }
}

fn reader_left(e: &anyhow::Error) -> bool {
    let kind = match e.downcast_ref::<serde_json::Error>() {
        Some(json) => json.io_error_kind(),
        None => e.downcast_ref::<std::io::Error>().map(|io| io.kind()),
    };
    kind == Some(std::io::ErrorKind::BrokenPipe)
}

fn pretty(v: &impl serde::Serialize) -> Result<String> {
    Ok(serde_json::to_string_pretty(v)? + "\n")
}

fn cli_mentions(cli: &Cli) -> Vec<String> {
    let mut out = Vec::new();
    match &cli.cmd {
        Cmd::Find {
            repo: Some(repo), ..
        }
        | Cmd::Proof {
            repo: Some(repo), ..
        } => out.push(repo.clone()),
        Cmd::Show { at, .. } => out.extend(at.iter().cloned()),
        Cmd::Take(args) => out.extend(args.parts.iter().cloned()),
        Cmd::Callers { name, repo, .. } => out.extend(repo.iter().chain([name]).cloned()),
        Cmd::Text { repo, path, .. } => out.extend(repo.iter().chain(path).cloned()),
        Cmd::Map {
            target: Some(target),
            ..
        }
        | Cmd::Audit {
            target: Some(target),
            ..
        }
        | Cmd::Notify {
            target: Some(target),
            ..
        }
        | Cmd::Campaign {
            cmd:
                CampaignCmd::Plan {
                    target: Some(target),
                    ..
                },
        } => out.push(target.clone()),
        Cmd::Context { target, .. } => out.extend(target.iter().cloned()),
        Cmd::Correlate { target, repo, .. } => {
            if let Some(t) = target {
                out.push(t.clone());
            }
            if let Some(r) = repo {
                out.push(r.clone());
            }
        }
        Cmd::Bug { cmd } => match cmd {
            BugCmd::Add { repo, path, .. } => {
                if let Some(r) = repo {
                    out.push(r.clone());
                }
                if let Some(p) = path {
                    out.push(p.clone());
                }
            }
            BugCmd::Show { id } => out.push(id.clone()),
            BugCmd::Close { id, parts, .. } => {
                out.push(id.clone());
                out.extend(parts.iter().cloned());
            }
            _ => {}
        },
        Cmd::Group { cmd } => match cmd {
            GroupCmd::Add { id, .. } | GroupCmd::Label { id, .. } | GroupCmd::Show { id } => {
                out.push(id.clone())
            }
            GroupCmd::Create { title, .. } => out.push(title.clone()),
            GroupCmd::List { .. } => {}
        },
        Cmd::Findings {
            cmd: FindingsCmd::Import { repo: Some(r), .. } | FindingsCmd::List { repo: Some(r), .. },
        } => out.push(r.clone()),
        Cmd::Design { cmd } => match cmd {
            DesignCmd::Find {
                repo: Some(repo), ..
            } => out.push(repo.clone()),
            DesignCmd::Show { at, .. } => out.push(at.clone()),
            DesignCmd::Map {
                target: Some(target),
                ..
            } => out.push(target.clone()),
            DesignCmd::Verdict {
                target: Some(target),
                ..
            } => out.push(target.clone()),
            DesignCmd::Guard { files, .. } => {
                out.extend(files.iter().map(|p| p.to_string_lossy().into_owned()))
            }
            DesignCmd::Take { into, .. } => out.push(into.clone()),
            _ => {}
        },
        _ => {}
    }
    out
}

/// The lookups asked from a linked worktree are answered from it, unless a flag chose what to read.
fn in_worktree(cli: &mut Cli, workspace: &Store) -> Result<Option<(Store, String)>> {
    if !cli.root.is_empty() || cli.manifest.is_some() || cli.db.is_some() {
        return Ok(None);
    }
    let mut none = None;
    let (targets, repo, whole_repo): (Vec<&mut String>, _, _) = match &mut cli.cmd {
        Cmd::Show { at, .. } => (at.iter_mut().collect(), &mut none, false),
        Cmd::Map { target, .. } => (target.iter_mut().collect(), &mut none, true),
        Cmd::Text { repo, path, .. } => (path.iter_mut().collect(), repo, false),
        Cmd::Callers { name, repo, .. } => (vec![name], repo, false),
        _ => return Ok(None),
    };
    let here = std::env::current_dir().ok();
    let mut targets = targets;
    brickyard::worktree::answering(workspace, here.as_deref(), &mut targets, repo, whole_repo)
}

fn languages(cmd: &LanguagesCmd) -> Result<()> {
    use brickyard::languages as added;
    // The registry has printed each problem by itself.
    let (source, problems) = added::source();
    let mut failed = false;
    if let LanguagesCmd::Fetch { names } = cmd {
        brickyard::store::require_state_home()?;
        for (name, got) in added::fetch(names)? {
            match got {
                Ok(true) => println!("{name}: fetched, sample parses"),
                Ok(false) => println!("{name}: already here"),
                Err(e) => {
                    failed = true;
                    println!("{name}: {e:#}");
                }
            }
        }
    } else {
        failed = !problems.is_empty();
        println!(
            "configuration: {}",
            source.map_or("none".into(), |p| p.display().to_string())
        );
        for s in added::statuses() {
            failed |= s.problem.is_some();
            let state = match (&s.problem, s.ready) {
                (Some(p), _) => p.as_str(),
                (None, true) => "ready",
                (None, false) => "not fetched, files are searched as text",
            };
            println!("{}  {}  {state}", s.name, s.covers);
        }
    }
    if failed && !matches!(cmd, LanguagesCmd::List) {
        std::process::exit(1);
    }
    Ok(())
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum CheckStage {
    Ship,
    Merge,
}

/// The store and the facts a `check` reads and writes.
fn check_places(cli: &Cli) -> Result<brickyard::check::Places> {
    let manifest = cli
        .manifest
        .clone()
        .or_else(|| std::env::var_os("BRICKYARD_MANIFEST").map(PathBuf::from));
    let (roots, used) = brickyard::store::resolve(&cli.root, manifest.as_deref())?;
    // Inside `check`, so that it answers "not checked" like any other reason it cannot look.
    if cli.db.is_none() {
        brickyard::store::require_state_home()?;
    }
    let db = cli
        .db
        .clone()
        .unwrap_or_else(|| brickyard::store::default_db_roots(&roots));
    // A database named by hand keeps its facts beside it, as for every other command.
    let facts = match used.as_deref().filter(|_| cli.db.is_none()) {
        Some(m) => brickyard::facts::beside(m)?,
        None => db.with_extension("facts.db"),
    };
    let kept_out = used
        .as_deref()
        .and_then(|m| m.canonicalize().ok())
        .and_then(|m| Some(m.parent()?.join("work")));
    Ok(brickyard::check::Places {
        roots,
        db,
        facts,
        kept_out,
    })
}

/// Run one `check` and print it; the exit code says whether anything was looked at.
fn check(cli: &Cli, request: &brickyard::check::Request, json: bool) -> Result<()> {
    let report = match check_places(cli) {
        Ok(places) => brickyard::check::run(places, request),
        Err(e) => brickyard::check::Report::failed(request, format!("{e:#}")),
    };
    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        print!("{}", brickyard::check::lines(&report));
    }
    if report.not_checked.is_some() {
        std::process::exit(3);
    }
    Ok(())
}

/// `context` asked about something not yet written; the exit code says whether the index was looked at.
fn ahead(cli: &Cli, request: &brickyard::near::Request, json: bool) -> Result<()> {
    let manifest = cli
        .manifest
        .clone()
        .or_else(|| std::env::var_os("BRICKYARD_MANIFEST").map(PathBuf::from));
    let roots = brickyard::store::resolve_roots(&cli.root, manifest.as_deref()).and_then(|roots| {
        if cli.db.is_none() {
            brickyard::store::require_state_home()?;
        }
        Ok(roots)
    });
    let report = match roots {
        Ok(roots) => {
            let db = cli
                .db
                .clone()
                .unwrap_or_else(|| brickyard::store::default_db_roots(&roots));
            brickyard::near::run(brickyard::near::Places { roots, db }, request)
        }
        Err(e) => brickyard::near::Report::failed(format!("{e:#}")),
    };
    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        print!("{}", brickyard::near::report_lines(&report));
    }
    if report.not_checked.is_some() {
        std::process::exit(3);
    }
    Ok(())
}

fn twins(
    cli: &Cli,
    file: &std::path::Path,
    old: Option<&std::path::Path>,
    all: bool,
    json: bool,
) -> Result<()> {
    let old = match old {
        None => String::new(),
        Some(p) if p.as_os_str() == "-" => std::io::read_to_string(std::io::stdin())?,
        Some(p) => std::fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?,
    };
    let change = brickyard::twins::Change::read(file, &old)?;
    let mut answer = change.unasked();
    if !change.is_empty() {
        let manifest = cli
            .manifest
            .clone()
            .or_else(|| std::env::var_os("BRICKYARD_MANIFEST").map(PathBuf::from));
        let roots = brickyard::store::resolve_roots(&cli.root, manifest.as_deref())?;
        let db = cli
            .db
            .clone()
            .unwrap_or_else(|| brickyard::store::default_db_roots(&roots));
        answer = change.answer(&db, roots, all)?;
    }
    if json {
        println!("{}", serde_json::to_string(&answer)?);
    } else {
        print!("{}", brickyard::twins::lines(&answer));
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut cli = Cli::parse();
    let manifest = cli
        .manifest
        .clone()
        .or_else(|| std::env::var_os("BRICKYARD_MANIFEST").map(PathBuf::from));
    // Only a manifest named here: one `resolve_roots` finds may be a cloned repo's.
    brickyard::languages::configure(brickyard::languages::config_path(manifest.as_deref()));
    if let Cmd::Languages { cmd } = &cli.cmd {
        return languages(cmd);
    }
    if let Cmd::Doctor = cli.cmd {
        let facts = brickyard::store::resolve(&cli.root, manifest.as_deref())
            .ok()
            .and_then(|(_, used)| used)
            .filter(|_| cli.db.is_none())
            .and_then(|m| brickyard::facts::beside(&m).ok());
        let (report, ok) = brickyard::doctor::report(
            &cli.root,
            cli.db.as_deref(),
            facts.as_deref(),
            manifest.as_deref(),
        );
        print!("{report}");
        std::process::exit(if ok { 0 } else { 1 });
    }
    let needs_state_home = match cli.cmd {
        // `references` keeps its clones and index next to the default stores, whatever --db says.
        Cmd::References { .. } => {
            std::env::var_os("BRICKYARD_REFERENCES").is_none_or(|d| d.is_empty())
        }
        Cmd::Taste { .. } | Cmd::Check { .. } => false,
        // Asks inside `ahead`, so that no place for the index is "not checked" like any other reason.
        Cmd::Context {
            ref task, ref name, ..
        } if task.is_some() || !name.is_empty() => false,
        _ => cli.db.is_none(),
    };
    if needs_state_home {
        brickyard::store::require_state_home()?;
    }
    if let Cmd::Context {
        target,
        json,
        task,
        name,
        repo,
        path,
        lang,
        code_stdin,
    } = &cli.cmd
    {
        let flags = task.is_some() || !name.is_empty();
        if !flags
            && (target.is_empty()
                || repo.is_some()
                || path.is_some()
                || lang.is_some()
                || *code_stdin)
        {
            eprintln!("error: give a target, or --task or --name for what is about to be written");
            std::process::exit(2);
        }
        if flags {
            if *code_stdin {
                // Read so that the writer of the pipe is not cut off; no practice looks at it yet.
                std::io::copy(&mut std::io::stdin(), &mut std::io::sink())?;
            }
            let request = brickyard::near::Request {
                ask: brickyard::near::Ask {
                    task: task.clone(),
                    names: name.clone(),
                    repo: repo.clone(),
                    file: None,
                    lang: lang.clone(),
                },
                path: path.clone(),
            };
            return ahead(&cli, &request, *json);
        }
    }
    // Before the store is opened: `check` reads the index as it is and writes only facts.
    if let Cmd::Check {
        dir,
        base,
        head,
        at,
        branch,
        no_record,
        json,
    } = &cli.cmd
    {
        let request = brickyard::check::Request {
            dir: dir.clone(),
            base: base.clone(),
            head: head.clone(),
            at: match at {
                CheckStage::Ship => brickyard::check::Stage::Ship,
                CheckStage::Merge => brickyard::check::Stage::Merge,
            },
            branch: branch.clone(),
            record: !no_record,
            checker: std::env::var_os("BRICKYARD_AGENT_CHECKS")
                .map_or_else(|| PathBuf::from("agent-checks"), PathBuf::from),
            patience: std::env::var("BRICKYARD_AGENT_CHECKS_SECONDS")
                .ok()
                .and_then(|s| s.parse().ok())
                .map_or(brickyard::check::PATIENCE, std::time::Duration::from_secs),
        };
        return check(&cli, &request, *json);
    }
    // Before the store is opened: `twins` only reads it, and a change that adds no function needs none.
    if let Cmd::Twins {
        file,
        old,
        all,
        json,
    } = &cli.cmd
    {
        return twins(&cli, file, old.as_deref(), *all, *json);
    }
    // Before the manifest is read: the references store has nothing to do with the workspace.
    if let Cmd::References { cmd } = &cli.cmd {
        return references(cmd);
    }
    let manifold_mentions = cli_mentions(&cli);
    if let Cmd::Taste { cmd } = &cli.cmd {
        let path = brickyard::taste::resolve_ledger(cli.ledger.as_deref())?;
        let ledger = brickyard::taste::load(&path)?;
        match cmd {
            TasteCmd::Find {
                words,
                kind,
                precedence,
                scope,
                project,
                limit,
                json,
            } => {
                let filter = brickyard::taste::Filter {
                    query: words.join(" "),
                    kind: *kind,
                    precedence: *precedence,
                    scope: *scope,
                    project: project.clone(),
                    limit: *limit,
                };
                let hits = brickyard::taste::search(&ledger, &filter);
                if *json {
                    println!("{}", serde_json::to_string_pretty(&hits)?);
                } else {
                    print!("{}", brickyard::taste::lines(&hits));
                }
            }
            TasteCmd::Show { id, json } => {
                let entry = brickyard::taste::get(&ledger, id)?;
                if *json {
                    println!("{}", serde_json::to_string_pretty(entry)?);
                } else {
                    print!("{}", brickyard::taste::format_entry(entry));
                }
            }
            TasteCmd::Render => print!("{}", brickyard::taste::render(&ledger)),
        }
        return Ok(());
    }
    let (roots, used) = brickyard::store::resolve(&cli.root, manifest.as_deref())?;
    // A database named by hand keeps its facts beside it: a trial run never writes into the workspace's.
    let facts = match used.filter(|_| cli.db.is_none()) {
        Some(m) => Some(brickyard::facts::beside(&m)?),
        None => None,
    };
    let mut store = Store::open_with(roots, cli.db.as_deref(), facts)?;
    store.activate_mentions(manifold_mentions);
    let flags = cli
        .root
        .iter()
        .flat_map(|r| ["--root".into(), r.into()])
        .chain(
            cli.manifest
                .iter()
                .flat_map(|m| ["--manifest".into(), m.into()]),
        )
        .collect();
    store.background = Some(Background {
        program: None,
        flags,
        flags_only: false,
    });
    if let Cmd::Mcp { tools } = &cli.cmd {
        let flagless = cli.root.is_empty() && cli.manifest.is_none() && cli.db.is_none();
        let rt = tokio::runtime::Runtime::new()?;
        return rt.block_on(brickyard::mcp::serve(store, flagless, tools.clone()));
    }
    let named = !cli.root.is_empty() || manifest.is_some();
    let takeover = brickyard::indexed::takeover(named, &store.roots);
    if let Cmd::Index { background } = cli.cmd {
        if background {
            brickyard::fresh::background(&mut store)?;
        } else {
            println!("{}", store.refresh()?);
            print!("{}", store.unread());
            if let Some(none) = brickyard::indexed::nothing(&store)? {
                print!("{none}");
            }
            if let Some(t) = &takeover {
                t.first_time(&store);
                print!("{}", t.note());
            }
        }
        return Ok(());
    }
    // Said with the first answer, on stderr so JSON stays parseable.
    if let Some(t) = &takeover
        && t.first_time(&store)
    {
        eprint!("{}", t.note());
    }
    // How much a lookup prints comes from the workspace's size, also when a worktree answers.
    let depth = query::depth(&store)?;
    if let Some((worktree, head)) = in_worktree(&mut cli, &store)? {
        store = worktree;
        // JSON stays parseable.
        if matches!(
            cli.cmd,
            Cmd::Show { json: true, .. } | Cmd::Map { json: true, .. }
        ) {
            eprint!("{head}");
        } else {
            print!("{head}");
        }
    }
    if !cli.no_refresh {
        match &cli.cmd {
            // Text comes from git and the files; the other lookups check what they need themselves.
            Cmd::Text { .. } | Cmd::Find { .. } | Cmd::Callers { .. } | Cmd::Show { .. } => {}
            _ => {
                store.refresh()?;
            }
        }
    }
    // JSON has no room to say that it may be behind, so it is checked first.
    if matches!(
        cli.cmd,
        Cmd::Find { json: true, .. } | Cmd::Show { json: true, .. }
    ) {
        store.background = None;
    }
    let check = !cli.no_refresh;
    // What an answer given before every file was checked says of itself.
    let mut behind: Option<String> = None;
    let out = match cli.cmd {
        Cmd::Take(args) => args.answer(Origin::Workspace(&store))?,
        Cmd::Find {
            words,
            kind,
            lang,
            repo,
            limit,
            json,
        } => {
            let here = std::env::current_dir()?;
            let opts = query::FindOpts {
                kind,
                lang,
                repo,
                limit,
                here: store.repo_at(&here).map(str::to_string),
                ..Default::default()
            };
            let words = words.join(" ");
            let (out, said) = fresh::answer(&mut store, check, |store| {
                let found = query::find_facts(store, &words, &opts)?;
                let hits: Vec<query::Hit> = found.iter().map(|f| f.hit.clone()).collect();
                let weak = query::none_fits(store, &words, &hits)?;
                Ok(Answer {
                    text: if json {
                        pretty(&query::ranked(&hits))?
                    } else {
                        match brickyard::indexed::nothing(store)? {
                            Some(none) if hits.is_empty() => none,
                            _ => query::found_from(store, &found, &opts, weak)?,
                        }
                    },
                    used: query::files_of(&hits),
                    missed: hits.is_empty() || weak,
                })
            })?;
            behind = said;
            out
        }
        Cmd::Text {
            literals,
            repo,
            path,
            ignore_case,
            all,
            rev,
        } => brickyard::text::search(
            &store,
            &brickyard::text::Search {
                literals,
                repo,
                path,
                ignore_case,
                all,
                rev,
                depth: Some(depth),
            },
            std::env::current_dir().ok().as_deref(),
        )?,
        Cmd::Callers { name, repo, all } => {
            let here = std::env::current_dir().ok();
            let (out, said) = fresh::answer(&mut store, check, |store| {
                brickyard::callers::answer(store, &name, repo.as_deref(), here.as_deref(), all)
            })?;
            behind = said;
            out
        }
        Cmd::Show {
            at,
            json: true,
            findings,
            ..
        } => {
            fresh::answer(&mut store, check, |store| {
                let shown = brickyard::lookup::show_parts(store, &at, findings)?;
                Ok(Answer {
                    used: shown
                        .iter()
                        .map(|s| (s.part.repo.clone(), s.part.path.clone()))
                        .collect(),
                    missed: shown.is_empty() || shown.iter().any(|s| s.stale),
                    text: pretty(&shown)?,
                })
            })?
            .0
        }
        Cmd::Show {
            at, findings, rev, ..
        } => {
            let here = std::env::current_dir().ok();
            // Line ranges of named files and a commit's content lean on no index.
            let check = check && rev.is_none() && !brickyard::lookup::only_ranges(&at);
            let options = brickyard::lookup::Options {
                findings,
                rev,
                here: here.as_deref(),
                depth: Some(depth),
            };
            let (out, said) = fresh::answer(&mut store, check, |store| {
                brickyard::lookup::answer(store, &at, &options)
            })?;
            behind = said;
            out
        }
        Cmd::Dups {
            target,
            repo,
            lang,
            across,
            all,
            group,
            page,
            json,
        } => {
            let opts = query::DupOpts {
                target,
                repo,
                lang,
                across,
                all,
                group: group.clone(),
            };
            let groups = query::dups_scoped(&store, &opts)?;
            if json {
                pretty(&groups)?
            } else {
                match brickyard::indexed::nothing(&store)? {
                    Some(none) if groups.is_empty() => none,
                    _ => query::dup_lines(&groups, all || group.is_some(), page),
                }
            }
        }
        Cmd::Same { words, repo, lang } => {
            let opts = brickyard::same::SameOpts { repo, lang };
            brickyard::same::same(&store, &words.join(" "), &opts)?
        }
        Cmd::Feature { name, target } => {
            let name = name.join(" ");
            brickyard::feature::feature(&store, Some(name.as_str()), target.as_deref())?
        }
        Cmd::Stats => query::stats(&store)?,
        Cmd::Change { file, dry_run } => {
            use std::io::Read;
            let raw = match file.as_deref() {
                Some(p) if p.as_os_str() != "-" => std::fs::read_to_string(p)?,
                _ => {
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s)?;
                    s
                }
            };
            let mut req: brickyard::change::Request = serde_json::from_str(&raw)?;
            if dry_run {
                req.dry_run = true;
            }
            let here = std::env::current_dir().ok();
            let out = brickyard::change::run_from(&mut store, &req, here.as_deref())?;
            print!("{}", out.text);
            std::io::stdout().flush()?;
            if !out.ok {
                std::process::exit(1);
            }
            return Ok(());
        }
        Cmd::Map {
            target,
            json: true,
            large,
            ..
        } => {
            if !large {
                brickyard::graph::refuse_large_map(&store, target.as_deref(), true)?;
            }
            let map = brickyard::graph::MapData {
                store: &store,
                target: target.as_deref(),
            };
            stream(|out| {
                serde_json::to_writer_pretty(&mut *out, &map)?;
                Ok(out.write_all(b"\n")?)
            })?;
            String::new()
        }
        Cmd::Map {
            target,
            all: true,
            large,
            ..
        } => {
            if !large {
                brickyard::graph::refuse_large_map(&store, target.as_deref(), false)?;
            }
            stream(|out| brickyard::graph::map_to(&store, target.as_deref(), out))?;
            String::new()
        }
        Cmd::Map { target, .. } => brickyard::brief::map(&store, target.as_deref())?,
        Cmd::Rules => brickyard::codex::rules_text(&store),
        Cmd::Context {
            target, json: true, ..
        } => pretty(&brickyard::codex::context_pack(&store, &target.join(" "))?.json())?,
        Cmd::Context { target, .. } => brickyard::codex::context(&store, &target.join(" "))?,
        Cmd::Bug { cmd } => match cmd {
            BugCmd::Add {
                title,
                symptom,
                repro,
                stack,
                repo,
                path,
                findings,
            } => {
                let stack_text = match stack.as_deref() {
                    Some(p) if p.as_os_str() == "-" => {
                        use std::io::Read;
                        let mut s = String::new();
                        std::io::stdin().read_to_string(&mut s)?;
                        s
                    }
                    Some(p) => std::fs::read_to_string(p)
                        .with_context(|| format!("read stack trace {}", p.display()))?,
                    None => String::new(),
                };
                brickyard::triage::bug_add(
                    &store,
                    brickyard::triage::NewBug {
                        title,
                        symptom: symptom.unwrap_or_default(),
                        repro: repro.unwrap_or_default(),
                        stack: stack_text,
                        repo,
                        path,
                        findings,
                    },
                )?
            }
            BugCmd::List { status } => brickyard::triage::bug_list(&store, status.as_deref())?,
            BugCmd::Show { id } => brickyard::triage::bug_show(&store, &id)?,
            BugCmd::Close { id, proof, parts } => {
                brickyard::triage::bug_close(&store, &id, proof.as_deref(), &parts)?
            }
        },
        Cmd::Correlate {
            target,
            repo,
            stack,
        } => {
            let stack_text = match stack.as_deref() {
                Some(p) if p.as_os_str() == "-" => {
                    use std::io::Read;
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s)?;
                    Some(s)
                }
                Some(p) => Some(
                    std::fs::read_to_string(p)
                        .with_context(|| format!("read stack trace {}", p.display()))?,
                ),
                None => None,
            };
            brickyard::triage::correlate(
                &store,
                &brickyard::triage::CorrelateOpts {
                    target,
                    repo,
                    stack: stack_text,
                    allow_file_inputs: true,
                },
            )?
        }
        Cmd::Findings { cmd } => match cmd {
            FindingsCmd::Import { source, file, repo } => {
                let raw = read_input(&file, "findings")?;
                brickyard::triage::import_findings(&store, &source, repo.as_deref(), &raw)?
            }
            FindingsCmd::List { source, repo, path } => brickyard::triage::list_findings(
                &store,
                source.as_deref(),
                repo.as_deref(),
                path.as_deref(),
            )?,
        },
        Cmd::Group { cmd } => match cmd {
            GroupCmd::Create {
                title,
                bugs,
                findings,
            } => brickyard::triage::group_create(&store, &title, &bugs, &findings)?,
            GroupCmd::Add { id, bugs, findings } => {
                brickyard::triage::group_add(&store, &id, &bugs, &findings)?
            }
            GroupCmd::Label { id, status, proof } => {
                brickyard::triage::group_label(&store, &id, &status, proof.as_deref())?
            }
            GroupCmd::Show { id } => brickyard::triage::group_show(&store, &id)?,
            GroupCmd::List { status } => brickyard::triage::group_list(&store, status.as_deref())?,
        },
        Cmd::Tests { cmd } => match cmd {
            TestsCmd::Import { file, repo } => {
                let raw = read_input(&file, "test report")?;
                brickyard::triage::import_test_failures(&store, repo.as_deref(), &raw)?
            }
            TestsCmd::Result { test, repo, reads } => {
                brickyard::results::answer(&store, &test, repo.as_deref(), reads)?
            }
        },
        Cmd::Coverage { cmd } => match cmd {
            CoverageCmd::Import { file, repo } => {
                let raw = read_input(&file, "coverage report")?;
                brickyard::triage::import_coverage(&store, repo.as_deref(), &raw)?
            }
        },
        Cmd::History { cmd } => match cmd {
            HistoryCmd::Refresh { repo, limit } => {
                brickyard::triage::history_refresh(&store, repo.as_deref(), limit)?
            }
        },
        Cmd::Waive {
            finding,
            reason,
            until,
        } => brickyard::codex::waive_until(&store, &finding, &reason, until.as_deref())?,
        Cmd::Claim {
            scope,
            agent,
            reason,
            ttl,
        } => brickyard::coord::claim(&store, &scope, &agent, &reason, ttl)?,
        Cmd::Release { scope, agent } => brickyard::coord::release(&store, &scope, &agent)?,
        Cmd::Claims => brickyard::coord::claims(&store)?,
        Cmd::Ledger { limit } => brickyard::coord::ledger(&store, limit)?,
        Cmd::Notify { target, dry_run } => {
            brickyard::codex::notify(&store, target.as_deref(), dry_run)?
        }
        Cmd::Proof {
            repo,
            command,
            no_cache,
            json,
        } => {
            let repo = match repo {
                Some(r) => r,
                None if store.roots.len() == 1 => store.roots[0].name.clone(),
                None => bail!(
                    "proof needs --repo in a workspace store; one of: {}",
                    store
                        .roots
                        .iter()
                        .map(|r| if r.name.is_empty() { "(root)" } else { &r.name })
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            let r = brickyard::proof::run(&store, &repo, &command, no_cache)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print!("{}", brickyard::proof::render(&r));
            }
            if !r.ok {
                std::process::exit(1);
            }
            return Ok(());
        }
        Cmd::Campaign { cmd } => match cmd {
            CampaignCmd::Plan {
                name,
                target,
                rename,
                rule,
                proof,
            } => {
                let mode = match (rename, rule) {
                    (Some(rn), None) => {
                        let (old, new) = rn
                            .split_once('=')
                            .ok_or_else(|| anyhow::anyhow!("--rename needs OLD=NEW, got {rn:?}"))?;
                        brickyard::campaign::PlanMode::Rename {
                            old: old.to_string(),
                            new: new.to_string(),
                        }
                    }
                    (None, Some(rule)) => brickyard::campaign::PlanMode::Rule { rule },
                    (Some(_), Some(_)) => {
                        bail!("use either --rename or --rule, not both")
                    }
                    (None, None) => bail!("campaign plan needs --rename OLD=NEW or --rule RULE"),
                };
                brickyard::campaign::plan(&store, &name, target.as_deref(), mode, proof.as_deref())?
            }
            CampaignCmd::Apply {
                name,
                allow_unproven,
                dry_run,
            } => {
                let (text, ok) = brickyard::campaign::apply(
                    &mut store,
                    &name,
                    allow_unproven,
                    dry_run,
                    None,
                    std::env::current_dir().ok().as_deref(),
                )?;
                print!("{text}");
                if !ok {
                    std::process::exit(1);
                }
                return Ok(());
            }
            CampaignCmd::Status { name } => brickyard::campaign::status(&store, name.as_deref())?,
            CampaignCmd::Pause { name } => brickyard::campaign::pause(&store, &name)?,
            CampaignCmd::Resume { name } => brickyard::campaign::resume(&store, &name)?,
        },
        Cmd::Audit {
            target,
            severity,
            page,
            json,
        } => {
            let sev = match severity.as_deref() {
                Some(raw) => Some(brickyard::codex::Severity::parse(raw).ok_or_else(|| {
                    anyhow::anyhow!(
                        "unknown severity {raw:?}; use invariant, policy, preference or fact"
                    )
                })?),
                None => None,
            };
            let findings = brickyard::codex::audit(&store, target.as_deref(), sev)?;
            let open = findings.iter().filter(|f| f.waived.is_none()).count();
            if json {
                println!("{}", serde_json::to_string_pretty(&findings)?);
            } else {
                print!("{}", brickyard::codex::render_audit(&findings, page));
            }
            if open > 0 {
                std::process::exit(1);
            }
            return Ok(());
        }
        Cmd::Design { cmd } => match cmd {
            DesignCmd::Stats { json: true } => pretty(&brickyard::design::stats_json(&store)?)?,
            DesignCmd::Stats { .. } => brickyard::design::stats(&store)?,
            DesignCmd::Find {
                words,
                kind,
                repo,
                limit,
                json,
            } => {
                let (q, kind, repo) = (words.join(" "), kind.as_deref(), repo.as_deref());
                if json {
                    pretty(&brickyard::design::find_json(
                        &store, &q, kind, repo, limit,
                    )?)?
                } else {
                    brickyard::design::find(&store, &q, kind, repo, limit)?.1
                }
            }
            DesignCmd::Show { at, json: true } => {
                pretty(&brickyard::design::show_parts(&store, &at)?)?
            }
            DesignCmd::Show { at, .. } => brickyard::design::show(&store, &at)?,
            DesignCmd::Map { target, json: true } => {
                pretty(&brickyard::design::map_parts(&store, target.as_deref())?)?
            }
            DesignCmd::Map { target, .. } => brickyard::design::map(&store, target.as_deref())?,
            DesignCmd::Dups { kind, json: true } => {
                pretty(&brickyard::design::dups_json(&store, kind.as_deref())?)?
            }
            DesignCmd::Dups { kind, .. } => brickyard::design::dups(&store, kind.as_deref())?,
            DesignCmd::Same { words, kind } => {
                brickyard::design::same(&store, &words.join(" "), kind.as_deref())?
            }
            DesignCmd::Guard {
                files,
                staged,
                receipt,
            } => {
                let (text, ok) =
                    brickyard::design::guard(&store, &files, staged, receipt.as_deref())?;
                print!("{text}");
                if !ok {
                    std::process::exit(1);
                }
                return Ok(());
            }
            DesignCmd::Take { part, into, brief } => {
                let here = std::env::current_dir().ok();
                brickyard::design::take(&mut store, &part, &into, brief, None, here.as_deref())?
            }
            DesignCmd::Rationale { words, kind } => {
                let q = words.join(" ");
                brickyard::design::rationale(
                    &store,
                    (!q.is_empty()).then_some(q.as_str()),
                    kind.as_deref(),
                )?
            }
            DesignCmd::Verdict { target, all, json } => {
                let target = target.as_deref();
                if json {
                    pretty(&brickyard::design::verdicts_of(&store, target, all)?)?
                } else {
                    brickyard::design::verdict(&store, target, all)?
                }
            }
        },
        Cmd::Eval {
            labels,
            baseline,
            write_baseline,
        } => {
            let text = std::fs::read_to_string(&labels)
                .with_context(|| format!("read {}", labels.display()))?;
            let labels: query::Labels = toml::from_str(&text)?;
            let r = query::eval(&store, &labels)?;
            let line = serde_json::to_string(&r)?;
            println!("{line}");
            if let Some(b) = baseline {
                if write_baseline {
                    std::fs::write(&b, format!("{}\n", serde_json::to_string_pretty(&r)?))?;
                } else {
                    let base: query::Recall = serde_json::from_str(&std::fs::read_to_string(&b)?)?;
                    if r.recall_cut < base.recall_cut || r.recall_depth < base.recall_depth {
                        bail!(
                            "recall below baseline: cut {:.3} < {:.3} or depth {:.3} < {:.3}",
                            r.recall_cut,
                            base.recall_cut,
                            r.recall_depth,
                            base.recall_depth
                        );
                    }
                    println!("ok: at or above baseline {}", b.display());
                }
            }
            return Ok(());
        }
        Cmd::Index { .. }
        | Cmd::Mcp { .. }
        | Cmd::Doctor
        | Cmd::Languages { .. }
        | Cmd::Taste { .. }
        | Cmd::Twins { .. }
        | Cmd::Check { .. }
        | Cmd::References { .. } => {
            unreachable!("handled above")
        }
    };
    stream(|to| {
        to.write_all(out.as_bytes())?;
        if let Some(line) = behind {
            writeln!(to, "{line}")?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::CommandFactory;

    /// Commands and arguments a reader of `--help` would find with no explanation.
    fn unexplained(cmd: &clap::Command, at: &str, out: &mut Vec<String>) {
        for arg in cmd.get_arguments() {
            if !arg.is_hide_set() && arg.get_help().is_none() {
                out.push(format!("{at} {}", arg.get_id()));
            }
        }
        for sub in cmd.get_subcommands() {
            let at = format!("{at} {}", sub.get_name());
            if sub.get_about().is_none() && !sub.is_hide_set() {
                out.push(at.clone());
            }
            unexplained(sub, &at, out);
        }
    }

    #[test]
    fn every_command_and_argument_is_explained_in_help() {
        let mut cli = Cli::command();
        cli.build();
        let mut out = Vec::new();
        unexplained(&cli, "brickyard", &mut out);
        assert!(out.is_empty(), "{out:#?}");
    }
}
