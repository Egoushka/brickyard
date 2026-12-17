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
        Cmd::Map { target } => brickyard::graph::map(&store, target.as_deref())?,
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
