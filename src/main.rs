use anyhow::{Result, bail};
use brickyard::{query, store::Store};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Code kept as a database of parts")]
struct Cli {
    /// Repo to index; repeat it to search several repos in one store. Default: a `repos.toml` in the
    /// current directory or above it, else the current directory.
    #[arg(long, global = true)]
    root: Vec<PathBuf>,
    /// A manifest (`repos.toml`, or $BRICKYARD_MANIFEST): index every active personal or infra repo it lists, one store for all.
    #[arg(long, global = true)]
    manifest: Option<PathBuf>,
    /// Store file (default: $XDG_STATE_HOME/brickyard/<root hash>.db).
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    /// Taste ledger file (default: workspace/taste/taste.toml in the current directory or above, or $BRICKYARD_TASTE_LEDGER).
    #[arg(long, global = true)]
    ledger: Option<PathBuf>,
    /// Skip the refresh before answering.
    #[arg(long, global = true)]
    no_refresh: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Re-index changed files and print what changed.
    Index,
    /// Find parts by what they do.
    Find {
        words: Vec<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        lang: Option<String>,
        /// Only this repo (workspace store).
        #[arg(long)]
        repo: Option<String>,
        /// Exact result count; default cuts at the largest score drop.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Print one part's source, by path:line or name.
    Show { at: String },
    /// Same-shape parts, most duplicated lines first.
    Dups {
        #[arg(long)]
        all: bool,
    },
    /// Files and parts per language.
    Stats,
    /// Levels of a repo: modules, units, and the imports, calls and tests edges, each exact or by-name.
    /// Target: a repo name, `repo:path/prefix` or a path prefix; none lists the repos of a workspace store.
    Map { target: Option<String> },
    /// Recall of find on a labelled set; exits 1 below the baseline.
    Eval {
        labels: PathBuf,
        #[arg(long)]
        baseline: Option<PathBuf>,
        /// Write this run as the new baseline.
        #[arg(long, requires = "baseline")]
        write_baseline: bool,
    },
    /// Send a JSON change request (edit, add or replace) and print the immediate result.
    /// Reads the request from FILE, or from stdin when omitted or `-`; exit 1 when refused.
    Change {
        file: Option<PathBuf>,
        /// Validate and report without writing (overrides the request's dry_run).
        #[arg(long)]
        dry_run: bool,
    },
    /// Run executable codex checks over a target (repo, path prefix or whole store). Exits 1 while open findings remain.
    Audit {
        target: Option<String>,
        /// Only findings of this severity: invariant, policy, preference or fact.
        #[arg(long)]
        severity: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Compact task or path context: rules, matching parts and relevant open findings.
    Context { target: Vec<String> },
    /// List executable codex rules with severity, check and next step.
    Rules,
    /// Record a waiver for one finding ID with a reason.
    Waive {
        finding: String,
        #[arg(long)]
        reason: String,
        /// Optional expiry date (YYYY-MM-DD) or epoch seconds/ms.
        #[arg(long)]
        until: Option<String>,
    },
    /// Claim a capability, finding or canonical part before implementing it; claims expire.
    Claim {
        scope: String,
        #[arg(long)]
        agent: String,
        #[arg(long)]
        reason: String,
        /// Lease seconds (default 3600).
        #[arg(long)]
        ttl: Option<i64>,
    },
    /// Release one of your claims.
    Release {
        scope: String,
        #[arg(long)]
        agent: String,
    },
    /// List active claims and their expiry times.
    Claims,
    /// List the shared ledger of changes, refusals, waivers, claims and campaign events.
    Ledger {
        #[arg(long)]
        limit: Option<usize>,
    },
    /// File one board item per new high-impact (invariant/policy) finding; already-filed findings are skipped.
    Notify {
        target: Option<String>,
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
        #[arg(long)]
        json: bool,
    },
    /// Plan, apply, pause, resume or inspect proof-backed rewrite campaigns.
    Campaign {
        #[command(subcommand)]
        cmd: CampaignCmd,
    },
    /// Design domain: tokens, components, patterns and rules from DESIGN.md, CSS and code.
    Design {
        #[command(subcommand)]
        cmd: DesignCmd,
    },
    /// MCP server on stdio.
    Mcp,
    /// Print a redacted, paste-able report for bug reports; exits 1 when a check fails. Sends nothing anywhere.
    Doctor,
    /// Query and render the structured taste ledger.
    Taste {
        #[command(subcommand)]
        cmd: TasteCmd,
    },
}

#[derive(Subcommand)]
enum TasteCmd {
    /// Search taste verdicts and rules by words; omit words to list entries.
    Find {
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
        id: String,
        /// Print JSON instead of the field view.
        #[arg(long)]
        json: bool,
    },
    /// Render the structured ledger as markdown for humans.
    Render,
}

#[derive(Subcommand)]
enum CampaignCmd {
    /// Plan a mechanical campaign: --rename OLD=NEW or --rule reuse.duplicate-shape, optional scope target and proof command.
    Plan {
        name: String,
        /// Repo name or path prefix; omit for all trees.
        target: Option<String>,
        #[arg(long)]
        rename: Option<String>,
        #[arg(long)]
        rule: Option<String>,
        #[arg(long)]
        proof: Option<String>,
    },
    /// Apply a campaign tree by tree; refusals roll back that tree only.
    Apply {
        name: String,
        /// Apply behavior-changing items without tests/proof, labelled unproven.
        #[arg(long)]
        allow_unproven: bool,
        /// Report planned outcomes without writing or changing status.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show one campaign in full, or list all campaigns.
    Status { name: Option<String> },
    /// Pause a campaign so apply refuses until resumed.
    Pause { name: String },
    /// Resume a paused campaign.
    Resume { name: String },
}

#[derive(Subcommand)]
enum DesignCmd {
    /// Design parts, files and notes in the store.
    Stats,
    /// Find design parts by name, value or text.
    Find {
        words: Vec<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Print one design part by name.
    Show {
        #[arg(allow_hyphen_values = true)]
        at: String,
    },
    /// Design parts by level: tokens, components, patterns and rules.
    Map { target: Option<String> },
    /// Same-shape design parts (same token name or component shape); CSS classes only with --kind class.
    Dups {
        #[arg(long)]
        kind: Option<String>,
    },
    /// Same-shape design parts matching a query.
    Same {
        words: Vec<String>,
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
    /// Show ui-gate records/verdicts/shots as evidence edges, with shot freshness.
    Verdict {
        /// Product/repo to inspect; omit for all.
        target: Option<String>,
        /// List every evidence line, not just the latest few.
        #[arg(long)]
        all: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Cmd::Doctor = cli.cmd {
        let root = cli.root.first().cloned().unwrap_or_else(|| ".".into());
        let (report, ok) = brickyard::doctor::report(&root, cli.db.as_deref());
        print!("{report}");
        std::process::exit(if ok { 0 } else { 1 });
    }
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
    let manifest = cli
        .manifest
        .clone()
        .or_else(|| std::env::var_os("BRICKYARD_MANIFEST").map(PathBuf::from));
    let roots = brickyard::store::resolve_roots(&cli.root, manifest.as_deref())?;
    let mut store = Store::open_roots(roots, cli.db.as_deref())?;
    if let Cmd::Mcp = cli.cmd {
        let rt = tokio::runtime::Runtime::new()?;
        return rt.block_on(brickyard::mcp::serve(store));
    }
    if matches!(cli.cmd, Cmd::Index) {
        println!("{}", store.refresh()?);
        return Ok(());
    }
    if !cli.no_refresh {
        store.refresh()?;
    }
    let out = match cli.cmd {
        Cmd::Find {
            words,
            kind,
            lang,
            repo,
            limit,
        } => {
            let opts = query::FindOpts {
                kind,
                lang,
                repo,
                limit,
            };
            query::lines(&query::find(&store, &words.join(" "), &opts)?)
        }
        Cmd::Show { at } => query::show(&store, &at)?,
        Cmd::Dups { all } => query::dup_lines(&query::dups(&store, all)?),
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
            let out = brickyard::change::run(&mut store, &req)?;
            print!("{}", out.text);
            use std::io::Write;
            std::io::stdout().flush()?;
            if !out.ok {
                std::process::exit(1);
            }
            return Ok(());
        }
        Cmd::Map { target } => brickyard::graph::map(&store, target.as_deref())?,
        Cmd::Rules => brickyard::codex::rules_text(),
        Cmd::Context { target } => brickyard::codex::context(&store, &target.join(" "))?,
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
                let (text, ok) =
                    brickyard::campaign::apply(&mut store, &name, allow_unproven, dry_run)?;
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
                print!("{}", brickyard::codex::render_audit(&findings));
            }
            if open > 0 {
                std::process::exit(1);
            }
            return Ok(());
        }
        Cmd::Design { cmd } => match cmd {
            DesignCmd::Stats => brickyard::design::stats(&store)?,
            DesignCmd::Find {
                words,
                kind,
                repo,
                limit,
            } => {
                let (_, out) = brickyard::design::find(
                    &store,
                    &words.join(" "),
                    kind.as_deref(),
                    repo.as_deref(),
                    limit,
                )?;
                out
            }
            DesignCmd::Show { at } => brickyard::design::show(&store, &at)?,
            DesignCmd::Map { target } => brickyard::design::map(&store, target.as_deref())?,
            DesignCmd::Dups { kind } => brickyard::design::dups(&store, kind.as_deref())?,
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
                brickyard::design::take(&store, &part, &into, brief)?
            }
            DesignCmd::Verdict { target, all } => {
                brickyard::design::verdict(&store, target.as_deref(), all)?
            }
        },
        Cmd::Eval {
            labels,
            baseline,
            write_baseline,
        } => {
            let labels: query::Labels = toml::from_str(&std::fs::read_to_string(&labels)?)?;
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
        Cmd::Index | Cmd::Mcp | Cmd::Doctor | Cmd::Taste { .. } => unreachable!("handled above"),
    };
    print!("{out}");
    Ok(())
}
