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
    /// Design domain: tokens, components, patterns and rules from DESIGN.md, CSS and code.
    Design {
        #[command(subcommand)]
        cmd: DesignCmd,
    },
    /// MCP server on stdio.
    Mcp,
    /// Print a redacted, paste-able report for bug reports; exits 1 when a check fails. Sends nothing anywhere.
    Doctor,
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
        Cmd::Map { target } => brickyard::graph::map(&store, target.as_deref())?,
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
        Cmd::Index | Cmd::Mcp | Cmd::Doctor => unreachable!("handled above"),
    };
    print!("{out}");
    Ok(())
}
