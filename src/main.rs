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
    /// Same-shape parts, most duplicated lines first, one line per group. Default cuts at the largest drop.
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
        /// Every group, still one line per group.
        #[arg(long)]
        all: bool,
        /// The members of one group, by the hash printed on its line.
        #[arg(long)]
        group: Option<String>,
    },
    /// Every implementation of a capability across repos, grouped by shape, with facts. Favours recall: any
    /// query word matches, nothing is cut by score.
    Same {
        words: Vec<String>,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        lang: Option<String>,
    },
    /// Everything one entry point (route, CLI command, MCP tool, hook, job) reaches: parts, tests, config.
    /// No name: list the entry points of the target.
    Feature {
        name: Vec<String>,
        /// A repo name, `repo:path/prefix` or a path prefix to look in.
        #[arg(long)]
        target: Option<String>,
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
        let resolver = brickyard::mcp::Resolver {
            roots: cli.root.clone(),
            manifest: manifest.clone(),
        };
        return rt.block_on(brickyard::mcp::serve(store, Some(resolver)));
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
            query::found_lines(&query::find_facts(&store, &words.join(" "), &opts)?)
        }
        Cmd::Show { at } => query::show(&store, &at)?,
        Cmd::Dups {
            target,
            repo,
            lang,
            across,
            all,
            group,
        } => {
            let opts = query::DupOpts {
                target,
                repo,
                lang,
                across,
                all,
                group,
            };
            query::dup_report(&query::dups(&store, &opts)?)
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
        Cmd::Index | Cmd::Mcp | Cmd::Doctor => unreachable!("handled above"),
    };
    print!("{out}");
    Ok(())
}
