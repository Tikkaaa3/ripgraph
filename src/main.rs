use anyhow::Result;
use clap::{Parser, Subcommand};
use ripgraph::model::ImpactDirection;
use ripgraph::packer::OutputFormat;
use ripgraph::reranker::ClassifierBackend;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ripgraph",
    version,
    about = "Fast local AST + Git co-change + Adaptive System-1 (Laya/Clef-Flash) code graph and token-budget context packer."
)]
struct Cli {
    /// Repository root directory (defaults to current working directory)
    #[arg(long, global = true)]
    repo: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Index (or incrementally refresh) the repository into .ripgraph/index.db
    Index {
        /// Optional path override for the repository root
        path: Option<PathBuf>,
        /// Max git commits to mine for co-change edges
        #[arg(long, default_value_t = 500)]
        commits: usize,
        /// Force full re-parse of every file
        #[arg(long)]
        force: bool,
        /// Output JSON stats
        #[arg(long)]
        json: bool,
    },

    /// Fast incremental sync for specific modified files (or all dirty files if omitted)
    Sync {
        /// Relative or absolute file paths that changed
        files: Vec<String>,
        /// Output JSON stats
        #[arg(long)]
        json: bool,
    },

    /// Retrieve a compact token-budgeted context pack for a coding task (adaptive Laya/Clef rerank)
    Query {
        /// Natural language coding task or symbol/topic query
        task: String,
        /// Hard token budget for the output context pack
        #[arg(long, default_value_t = 3000)]
        budget: usize,
        /// Graph expansion depth (1-3)
        #[arg(long, default_value_t = 2)]
        depth: usize,
        /// Local System-1 classifier backend: auto, laya, clef, none
        #[arg(long, default_value = "auto")]
        classifier: String,
        /// Output format: xml, md, json
        #[arg(long, default_value = "xml")]
        format: String,
        /// Skip automatic dirty-file sync before querying
        #[arg(long)]
        no_sync: bool,
    },

    /// Trace adaptive Hop 0 / Hop 1 / Hop 2 / Hop 3+ blast radius for one or more symbols
    Impact {
        /// One or more symbol names, Type::method, or file:symbol
        #[arg(required = true)]
        symbols: Vec<String>,
        /// Optional description of the planned change (used by Laya to prioritize production hubs)
        #[arg(long)]
        task: Option<String>,
        /// Reverse-call traversal depth (1-3, default 3; Hop 4+ is always counted)
        #[arg(long, default_value_t = 3)]
        depth: usize,
        /// Maximum Hop-1 direct caller snippets shown before hub truncation
        #[arg(long, default_value_t = 10)]
        hub_cap: usize,
        /// Hard token budget for the impact pack
        #[arg(long, default_value_t = 3500)]
        budget: usize,
        /// Local System-1 classifier backend: auto, laya, clef, none
        #[arg(long, default_value = "auto")]
        classifier: String,
        /// Output format: xml, md, json
        #[arg(long, default_value = "xml")]
        format: String,
        /// Skip automatic dirty-file sync before tracing impact
        #[arg(long)]
        no_sync: bool,
        /// Include full per-method test caller listings on large hubs
        #[arg(long)]
        include_tests: bool,
        /// Traversal direction: callers (default), callees (forward pipeline), or both
        #[arg(long, default_value = "callers")]
        direction: String,
    },

    /// Batch-read exact symbols, enclosing functions (`file:line`), line ranges (`file:10-40`), or compact file outlines (`--outline`) in one call
    Slice {
        /// Targets to inspect: `path:start-end`, `path:line` (auto-expands to enclosing fn), `SymbolName`, or file paths (with `--outline`)
        #[arg(required = true)]
        specs: Vec<String>,
        /// Hard token budget for all slices combined
        #[arg(long, default_value_t = 3000)]
        budget: usize,
        /// Output format: xml, md, json
        #[arg(long, default_value = "xml")]
        format: String,
        /// Skip automatic dirty-file sync
        #[arg(long)]
        no_sync: bool,
        /// Emit compact AST outlines (`Lstart-Lend: signature`) for each specified file path
        #[arg(long)]
        outline: bool,
    },

    /// Emit a compact PageRank-ordered AST skeleton map of the repository
    Map {
        /// Hard token budget for the repo map
        #[arg(long, default_value_t = 2000)]
        budget: usize,
        /// Optional subdirectory or path filter (e.g. "src/auth")
        #[arg(long)]
        focus: Option<String>,
        /// Output format: xml, md, json
        #[arg(long, default_value = "xml")]
        format: String,
        /// Skip automatic dirty-file sync
        #[arg(long)]
        no_sync: bool,
    },

    /// Show index statistics and live Laya/Clef-Flash classifier availability
    Stats {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
}

fn resolve_repo_root(arg: Option<PathBuf>) -> Result<PathBuf> {
    let raw = match arg {
        Some(p) => p,
        None => std::env::current_dir()?,
    };
    Ok(dunce_canonicalize(&raw))
}

fn dunce_canonicalize(p: &PathBuf) -> PathBuf {
    match std::fs::canonicalize(p) {
        Ok(canon) => {
            let s = canon.to_string_lossy();
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                PathBuf::from(stripped)
            } else {
                canon
            }
        }
        Err(_) => p.clone(),
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Index {
            path,
            commits,
            force,
            json,
        } => {
            let root = resolve_repo_root(path.or(cli.repo))?;
            let stats = ripgraph::index_repo(&root, commits, force)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "repo": root.display().to_string(),
                        "files_total": stats.files_total,
                        "files_parsed": stats.files_parsed,
                        "files_removed": stats.files_removed,
                        "symbols_total": stats.symbols_total,
                        "edges_total": stats.edges_total,
                        "cochange_pairs": stats.cochange_pairs,
                        "elapsed_ms": stats.elapsed_ms,
                    }))?
                );
            } else {
                println!(
                    "ripgraph indexed {} in {} ms ({} files total, {} parsed, {} removed, {} symbols, {} edges, {} git co-change pairs)",
                    root.display(),
                    stats.elapsed_ms,
                    stats.files_total,
                    stats.files_parsed,
                    stats.files_removed,
                    stats.symbols_total,
                    stats.edges_total,
                    stats.cochange_pairs
                );
            }
        }
        Commands::Sync { files, json } => {
            let root = resolve_repo_root(cli.repo)?;
            let stats = ripgraph::sync_files(&root, &files)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "files_parsed": stats.files_parsed,
                        "files_removed": stats.files_removed,
                        "symbols_total": stats.symbols_total,
                        "edges_total": stats.edges_total,
                        "elapsed_ms": stats.elapsed_ms,
                    }))?
                );
            } else {
                println!(
                    "ripgraph synced in {} ms ({} parsed, {} removed, {} symbols, {} edges)",
                    stats.elapsed_ms,
                    stats.files_parsed,
                    stats.files_removed,
                    stats.symbols_total,
                    stats.edges_total
                );
            }
        }
        Commands::Query {
            task,
            budget,
            depth,
            classifier,
            format,
            no_sync,
        } => {
            let root = resolve_repo_root(cli.repo)?;
            let out = ripgraph::run_query(
                &root,
                &task,
                budget,
                depth,
                ClassifierBackend::from_str(&classifier),
                OutputFormat::from_str(&format),
                !no_sync,
            )?;
            print!("{}", out);
        }
        Commands::Impact {
            symbols,
            task,
            depth,
            hub_cap,
            budget,
            classifier,
            format,
            no_sync,
            include_tests,
            direction,
        } => {
            let root = resolve_repo_root(cli.repo)?;
            let out = ripgraph::run_multi_impact(
                &root,
                &symbols,
                task.as_deref(),
                depth,
                hub_cap,
                budget,
                ClassifierBackend::from_str(&classifier),
                OutputFormat::from_str(&format),
                !no_sync,
                include_tests,
                ImpactDirection::from_str(&direction),
            )?;
            print!("{}", out);
        }
        Commands::Slice {
            specs,
            budget,
            format,
            no_sync,
            outline,
        } => {
            let root = resolve_repo_root(cli.repo)?;
            let out = if outline {
                ripgraph::run_outline(
                    &root,
                    &specs,
                    budget,
                    OutputFormat::from_str(&format),
                    !no_sync,
                )?
            } else {
                ripgraph::run_slice(
                    &root,
                    &specs,
                    budget,
                    OutputFormat::from_str(&format),
                    !no_sync,
                )?
            };
            print!("{}", out);
        }
        Commands::Map {
            budget,
            focus,
            format,
            no_sync,
        } => {
            let root = resolve_repo_root(cli.repo)?;
            let out = ripgraph::run_map(
                &root,
                focus.as_deref(),
                budget,
                OutputFormat::from_str(&format),
                !no_sync,
            )?;
            print!("{}", out);
        }
        Commands::Stats { json } => {
            let root = resolve_repo_root(cli.repo)?;
            let val = ripgraph::collect_stats_json(&root)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                println!("ripgraph stats — {}", val["repo"].as_str().unwrap_or(""));
                println!(
                    "  DB: {} ({:.1} KB)",
                    val["db_path"].as_str().unwrap_or(""),
                    val["db_bytes"].as_u64().unwrap_or(0) as f64 / 1024.0
                );
                println!(
                    "  Indexed: {} files, {} symbols, {} edges",
                    val["files"], val["symbols"], val["edges"]
                );
                println!("  Languages: {}", val["languages"]);
                println!("  Edges: {}", val["edge_kinds"]);
                println!(
                    "  Classifiers: Laya (:8081) = {}, Clef-Flash (:8082) = {}",
                    if val["classifiers"]["laya_8081"].as_bool().unwrap_or(false) {
                        "ONLINE"
                    } else {
                        "offline"
                    },
                    if val["classifiers"]["clef_flash_8082"].as_bool().unwrap_or(false) {
                        "ONLINE"
                    } else {
                        "offline"
                    }
                );
            }
        }
    }
    Ok(())
}
