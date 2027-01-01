use anyhow::Result;
use clap::{Parser, Subcommand};
use ripgraph::graph::ImpactOptions;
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

    /// Store index DB globally under ~/.ripgraph/repos/<hash>/index.db instead of <repo>/.ripgraph/
    #[arg(long, global = true)]
    global: bool,

    /// Print stage timing breakdown (sync/load/query/pack) to stderr (or set RIPGRAPH_TIMINGS=1)
    #[arg(long, global = true)]
    timings: bool,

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
        /// Limit Rayon worker threads used during parsing and resolution (useful on shared machines)
        #[arg(long)]
        threads: Option<usize>,
        /// Output JSON stats
        #[arg(long)]
        json: bool,
    },

    /// Fast incremental sync for specific modified files (or all dirty files if omitted)
    Sync {
        /// Relative or absolute file paths that changed
        files: Vec<String>,
        /// Limit Rayon worker threads used during parsing and resolution
        #[arg(long)]
        threads: Option<usize>,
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
        #[arg(required_unless_present = "stdin")]
        symbols: Vec<String>,
        /// Read one target symbol (`file:symbol` or `symbol`) per line from stdin (JSONL with `--format json`)
        #[arg(long)]
        stdin: bool,
        /// Give each symbol its own full `--budget` instead of splitting `--budget` across all symbols
        #[arg(long)]
        budget_per_symbol: bool,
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
        /// Include full per-method test caller listings on large hubs, and direct callees in test code
        #[arg(long)]
        include_tests: bool,
        /// List every caller on each step, and follow those in tests too (default: the callers of a choice of them)
        #[arg(long)]
        full: bool,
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
        #[arg(long, default_value_t = 5000)]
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
        /// Classify top files into architectural roles via local Laya (cached per file hash in SQLite)
        #[arg(long)]
        semantic: bool,
        /// Local System-1 classifier backend for --semantic: auto, laya, clef, none
        #[arg(long, default_value = "auto")]
        classifier: String,
    },

    /// Show index statistics and live Laya/Clef-Flash classifier availability
    Stats {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },

    /// Manage the optional local Laya System-1 semantic turbocharger (install/start/stop/status/logs)
    Laya {
        #[command(subcommand)]
        action: Box<LayaCommand>,
    },

    /// One-command repo & AI coding agent setup (Claude, Codex, Cursor, Windsurf, Gemini, Cline, OpenCode, Zed, Aider)
    Install {
        /// Comma-separated agent targets: claude, codex, cursor, windsurf, gemini, cline, opencode, zed, aider, all
        #[arg(long, default_value = "claude,codex")]
        agent: Vec<String>,
        /// Also install silent git hooks (post-commit/merge/checkout) + Claude Code PostToolUse hook (.claude/settings.local.json by default)
        #[arg(long)]
        hooks: bool,
        /// Write the Claude Code PostToolUse hook to gitignored `.claude/settings.local.json` (now the default)
        #[arg(long)]
        local_hooks: bool,
        /// Write the Claude Code PostToolUse hook to tracked `.claude/settings.json` instead of `.claude/settings.local.json`
        #[arg(long)]
        shared_hooks: bool,
        /// Preview all file, hook, and git exclude changes without writing anything
        #[arg(long)]
        dry_run: bool,
        /// Also configure & start local Laya semantic turbocharger
        #[arg(long)]
        with_laya: bool,
        /// Skip initial `ripgraph index` during install
        #[arg(long)]
        no_index: bool,
    },

    /// Revert all agent docs, Claude Code hooks, git hooks, and `.git/info/exclude` entries added by `ripgraph install`
    Uninstall {
        /// Also delete the local `.ripgraph/` directory (or global index DB when `--global` is set)
        #[arg(long)]
        remove_index: bool,
        /// Preview what would be reverted without modifying any files
        #[arg(long)]
        dry_run: bool,
    },

    /// Manage silent git auto-sync hooks (post-commit, post-merge, post-checkout)
    Hooks {
        #[command(subcommand)]
        action: HooksCommand,
    },

    /// Watch for file changes and incrementally sync the index in the foreground (zero background daemon)
    Watch {
        /// Polling interval in milliseconds
        #[arg(long, default_value_t = 1500)]
        interval_ms: u64,
    },

    /// Diagnose index freshness, git hygiene, hooks, agent config, and Laya availability
    Doctor {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },

    /// Compute AST blast radius of current git diff hunks (`HEAD`, `staged`, or any git rev), or impacted tests (`--tests`)
    Diff {
        /// Git base ref or `"staged"` (defaults to working tree vs HEAD)
        #[arg(long)]
        base: Option<String>,
        /// Hard token budget
        #[arg(long, default_value_t = 3500)]
        budget: usize,
        /// Classifier backend: auto, laya, clef, none
        #[arg(long, default_value = "auto")]
        classifier: String,
        /// Output format: xml, md, json, plain (plain outputs 1 test path per line with --tests)
        #[arg(long, default_value = "xml")]
        format: String,
        /// Output change-aware impacted test files & test names for the diff
        #[arg(long)]
        tests: bool,
        /// Skip automatic dirty-file sync
        #[arg(long)]
        no_sync: bool,
    },

    /// Find shortest directed call/inheritance path(s) between two symbols
    Path {
        /// Source symbol: name, file:symbol or file:line. The line tells overloads in one file apart
        from: String,
        /// Destination symbol: name, file:symbol or file:line
        to: String,
        /// Maximum call hops to traverse (default 6). What a call runs without naming it, such as the constructor of a class
        /// or an override, is no hop of its own
        #[arg(long, default_value_t = 6)]
        max_hops: usize,
        /// Output format: xml, md, json
        #[arg(long, default_value = "xml")]
        format: String,
        /// Skip automatic dirty-file sync
        #[arg(long)]
        no_sync: bool,
    },

    /// High-level module architecture summary with cross-module edges, Louvain clusters, and optional Laya roles
    Arch {
        /// Optional subdirectory filter
        #[arg(long)]
        focus: Option<String>,
        /// Hard token budget
        #[arg(long, default_value_t = 2500)]
        budget: usize,
        /// Group by pure-Rust Louvain functional communities + surface God Nodes & cycles
        #[arg(long)]
        clusters: bool,
        /// Label top modules with cached/live Laya architectural roles
        #[arg(long)]
        semantic: bool,
        /// Classifier backend: auto, laya, clef, none
        #[arg(long, default_value = "auto")]
        classifier: String,
        /// Output format: xml, md, json
        #[arg(long, default_value = "xml")]
        format: String,
        /// Skip automatic dirty-file sync
        #[arg(long)]
        no_sync: bool,
    },

    /// Audit unreferenced (`unused`) and `test-only` code symbols (excludes entrypoints & trait methods)
    Dead {
        /// Optional path prefix filter (e.g. `crates/core` or `src/auth`)
        #[arg(long = "in")]
        path_prefix: Option<String>,
        /// Audit exported / `pub` symbols like all others. By default, those that nothing in this repository uses are a
        /// list of their own, and those that only tests use are left out
        #[arg(long)]
        include_exported: bool,
        /// Filter by symbol kind (function, method, struct, enum, trait, class, interface, type, const)
        #[arg(long)]
        kind: Option<String>,
        /// Maximum items shown per section (0 = unlimited)
        #[arg(long, default_value_t = 80)]
        limit: usize,
        /// Output format: xml, md, json
        #[arg(long, default_value = "xml")]
        format: String,
        /// Skip automatic dirty-file sync
        #[arg(long)]
        no_sync: bool,
    },

    /// Detect circular dependencies between files or modules, or functions that call each other in a circle
    Cycles {
        /// Granularity: file (default), module, or function
        #[arg(long, default_value = "file")]
        level: String,
        /// Function level: also look at test code
        #[arg(long)]
        include_tests: bool,
        /// Include compile-time / type-only imports (`import type`, erased interfaces, Python `TYPE_CHECKING`)
        #[arg(long)]
        include_type_only: bool,
        /// Output format: xml, md, json
        #[arg(long, default_value = "xml")]
        format: String,
        /// Skip automatic dirty-file sync
        #[arg(long)]
        no_sync: bool,
    },

    /// Filter symbols structurally by kind, path, name, and caller fan-in (ergonomic alternative to Cypher)
    ///
    /// Orders by the sure callers (no guesses by name). A place that only names, imports or extends a type counts a quarter.
    Find {
        /// Filter by symbol kind (function, method, struct, enum, trait, class, interface, type, const)
        #[arg(long)]
        kind: Option<String>,
        /// Filter by path substring/prefix
        #[arg(long = "in")]
        path_prefix: Option<String>,
        /// Filter by symbol name substring
        #[arg(long)]
        name: Option<String>,
        /// Minimum production caller count
        #[arg(long)]
        min_callers: Option<usize>,
        /// Maximum production caller count
        #[arg(long)]
        max_callers: Option<usize>,
        /// Only show exported (`pub` / `export`) symbols
        #[arg(long)]
        exported: bool,
        /// Only show symbols with 0 production callers
        #[arg(long)]
        unused: bool,
        /// Include test symbols in results, and order by the callers in tests as well
        #[arg(long)]
        include_tests: bool,
        /// Maximum results to return (default 50; 0 = unlimited)
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Output format: xml, md, json
        #[arg(long, default_value = "xml")]
        format: String,
        /// Skip automatic dirty-file sync
        #[arg(long)]
        no_sync: bool,
    },

    /// Generate a deterministic zero-LLM Markdown architecture & health report (GRAPH_REPORT.md)
    Report {
        /// Optional output file path (prints to stdout if omitted)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Skip automatic dirty-file sync
        #[arg(long)]
        no_sync: bool,
    },

    /// Launch an on-demand 4-view local web UI explorer (zero daemon) or export a single offline HTML file
    Ui {
        /// Local port to bind (default 7878; use 0 for ephemeral)
        #[arg(long, default_value_t = 7878)]
        port: u16,
        /// Do not auto-open the browser
        #[arg(long)]
        no_open: bool,
        /// Export a 100% self-contained single-file offline HTML explorer instead of starting a server
        #[arg(long)]
        export: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum HooksCommand {
    /// Install silent non-blocking git hooks (post-commit, post-merge, post-checkout)
    Install,
    /// Remove ripgraph blocks from git hooks
    Remove,
    /// Show which git hooks have ripgraph auto-sync installed
    Status,
}

#[derive(Subcommand)]
enum LayaCommand {
    /// Configure or download Laya GGUF model + llama-server (default HuggingFace URL with local/URL overrides)
    Install {
        /// Local path or custom URL to Laya GGUF model (defaults to official ggml-org/Laya-GGUF Q8_0)
        #[arg(long)]
        model: Option<String>,
        /// Local path or custom URL to llama-server binary (auto-detects PATH or downloads latest llama.cpp release)
        #[arg(long)]
        llama_server: Option<String>,
        /// Port to save in ~/.ripgraph/laya/config.json (default 8081)
        #[arg(long)]
        port: Option<u16>,
        /// Re-download even if model or binary is already present
        #[arg(long)]
        force: bool,
    },
    /// Launch Laya llama-server in the background and wait until healthy
    Start {
        /// Port to bind (overrides saved config)
        #[arg(long)]
        port: Option<u16>,
        /// Host to bind (default 127.0.0.1)
        #[arg(long)]
        host: Option<String>,
        /// Offload layers to GPU (-ngl 99) instead of CPU-only default
        #[arg(long)]
        gpu: bool,
        /// Force CPU-only mode (-ngl 0 -dev none)
        #[arg(long)]
        cpu: bool,
        /// CPU thread count
        #[arg(long)]
        threads: Option<usize>,
        /// Context window size (default 4096)
        #[arg(long)]
        ctx: Option<usize>,
        /// Override GGUF model path for this start
        #[arg(long)]
        model: Option<String>,
        /// Override llama-server binary path for this start
        #[arg(long)]
        llama_server: Option<String>,
    },
    /// Stop the managed background Laya server
    Stop,
    /// Check Laya endpoint health, latency, PID, and configured model/binary paths
    Status {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Show recent lines from the Laya background server log
    Logs {
        /// Number of trailing lines to print
        #[arg(long, default_value_t = 40)]
        lines: usize,
    },
}

fn resolve_repo_root(arg: Option<PathBuf>) -> Result<(PathBuf, PathBuf)> {
    let cwd = dunce_canonicalize(&std::env::current_dir()?);
    let root = match arg {
        Some(p) => dunce_canonicalize(&p),
        None => ripgraph::discover_repo_root(&cwd),
    };
    Ok((root, cwd))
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

#[inline(never)]
fn handle_laya(action: LayaCommand) -> Result<()> {
    match action {
        LayaCommand::Install {
            model,
            llama_server,
            port,
            force,
        } => {
            let cfg = ripgraph::laya::install_laya(
                model.as_deref(),
                llama_server.as_deref(),
                port,
                force,
            )?;
            println!("Laya configured ({})", ripgraph::laya::config_path().display());
            println!(
                "  llama-server : {}",
                cfg.llama_server_path.as_deref().unwrap_or("(unset)")
            );
            println!(
                "  model        : {}",
                cfg.model_path.as_deref().unwrap_or("(unset)")
            );
            println!("  endpoint     : {}", cfg.endpoint_url());
            println!("Run `ripgraph laya start` to start the semantic turbocharger.");
        }
        LayaCommand::Start {
            port,
            host,
            gpu,
            cpu,
            threads,
            ctx,
            model,
            llama_server,
        } => {
            let gpu_layers = if gpu {
                Some(99)
            } else if cpu {
                Some(0)
            } else {
                None
            };
            let (cfg, pid, elapsed_ms, already_running) = ripgraph::laya::start_laya(
                port,
                host.as_deref(),
                gpu_layers,
                threads,
                ctx,
                model.as_deref(),
                llama_server.as_deref(),
            )?;
            if already_running {
                println!(
                    "Laya is already ONLINE at {} (health {} ms)",
                    cfg.endpoint_url(),
                    elapsed_ms
                );
            } else {
                println!(
                    "Laya started ONLINE at {} in {} ms (pid: {}, model: {})",
                    cfg.endpoint_url(),
                    elapsed_ms,
                    pid.map(|p| p.to_string()).unwrap_or_else(|| "?".to_string()),
                    cfg.model_path.as_deref().unwrap_or("(unset)")
                );
            }
        }
        LayaCommand::Stop => {
            if let Some(pid) = ripgraph::laya::stop_laya()? {
                println!("Stopped managed Laya server (pid {}).", pid);
            } else {
                println!("No managed Laya server PID found (nothing to stop).");
            }
        }
        LayaCommand::Status { json } => {
            let st = ripgraph::laya::laya_status();
            if json {
                println!("{}", serde_json::to_string_pretty(&st)?);
            } else {
                let state = if st.running {
                    format!("ONLINE ({} ms)", st.health_ms.unwrap_or(0))
                } else {
                    "offline".to_string()
                };
                println!("ripgraph laya status: {}", state);
                println!("  endpoint     : {}", st.endpoint);
                if let Some(ov) = &st.env_override {
                    println!("  env override : RIPGRAPH_LAYA_URL={}", ov);
                }
                println!(
                    "  managed pid  : {}",
                    st.managed_pid
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "none (external or stopped)".to_string())
                );
                println!(
                    "  model        : {} ({})",
                    st.model_path.as_deref().unwrap_or("(not configured)"),
                    if st.model_exists { "found" } else { "missing" }
                );
                println!(
                    "  llama-server : {} ({})",
                    st.llama_server_path.as_deref().unwrap_or("(not configured)"),
                    if st.llama_server_exists {
                        "found"
                    } else {
                        "missing"
                    }
                );
                println!("  config       : {}", st.config_path);
                println!("  logs         : {}", st.log_path);
            }
        }
        LayaCommand::Logs { lines } => {
            print!("{}", ripgraph::laya::read_log_tail(lines)?);
        }
    }
    Ok(())
}

#[inline(never)]
fn handle_doctor(repo: Option<PathBuf>, json: bool) -> Result<()> {
    let (root, _) = resolve_repo_root(repo)?;
    let report = ripgraph::setup::run_doctor(&root)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "ripgraph doctor v{} — {}",
            report["version"].as_str().unwrap_or(""),
            report["repo"].as_str().unwrap_or("")
        );
        let idx = &report["index"];
        println!(
            "  Index        : {} ({:.1} KB, {} files, {} symbols, {} edges, {})",
            if idx["exists"].as_bool().unwrap_or(false) {
                idx["path"].as_str().unwrap_or("")
            } else {
                "MISSING"
            },
            idx["bytes"].as_u64().unwrap_or(0) as f64 / 1024.0,
            idx["files"],
            idx["symbols"],
            idx["edges"],
            if idx["fresh"].as_bool().unwrap_or(false) {
                "fresh"
            } else {
                "stale"
            }
        );
        println!(
            "  Storage mode : {}",
            report["storage_mode"].as_str().unwrap_or("local")
        );
        if let Some(gs) = report["grammars"]["languages"].as_array() {
            let ok_n = gs.iter().filter(|g| g["ok"].as_bool().unwrap_or(false)).count();
            let bad: Vec<String> = gs
                .iter()
                .filter(|g| !g["ok"].as_bool().unwrap_or(false))
                .map(|g| {
                    format!(
                        "{} (ABI {:?}: {})",
                        g["language"].as_str().unwrap_or("?"),
                        g["abi_version"].as_u64().unwrap_or(0),
                        g["error"].as_str().unwrap_or("error")
                    )
                })
                .collect();
            if bad.is_empty() {
                println!("  Grammars     : {}/{} ok", ok_n, gs.len());
            } else {
                println!(
                    "  Grammars     : {}/{} ok — FAILED: {}",
                    ok_n,
                    gs.len(),
                    bad.join(", ")
                );
            }
        }
        if let Some(sk) = idx["last_skipped"].as_object() {
            let total = sk.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
            if total > 0 {
                println!(
                    "  Last skipped : {} file(s) ({})",
                    total,
                    sk.get("by_reason").unwrap_or(&serde_json::Value::Null)
                );
            }
        }
        let git = &report["git"];
        println!(
            "  Git hygiene  : repo={}, .git/info/exclude={}, hooks={}/3",
            git["is_repo"],
            if git["info_exclude_clean"].as_bool().unwrap_or(false) {
                "clean"
            } else {
                "needs update"
            },
            git["hooks_installed"]
        );
        let agents: Vec<&str> = report["agents"]["configured"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        println!(
            "  Agent docs   : {}",
            if agents.is_empty() {
                "none".to_string()
            } else {
                agents.join(", ")
            }
        );
        let laya_on = report["laya"]["running"].as_bool().unwrap_or(false);
        println!(
            "  Laya         : {} ({})",
            if laya_on { "ONLINE" } else { "offline" },
            report["laya"]["endpoint"].as_str().unwrap_or("")
        );
        if let Some(recs) = report["recommendations"].as_array() {
            if !recs.is_empty() {
                println!("  Next steps:");
                for r in recs {
                    if let Some(s) = r.as_str() {
                        println!("    - {}", s);
                    }
                }
            }
        }
    }
    Ok(())
}

fn configure_rayon_threads(threads: Option<usize>) {
    if let Some(n) = threads {
        let capped = n.max(1);
        let _ = rayon::ThreadPoolBuilder::new()
            .num_threads(capped)
            .build_global();
    }
}

#[inline(never)]
fn handle_install(
    repo: Option<PathBuf>,
    agent: Vec<String>,
    hooks: bool,
    local_hooks: bool,
    shared_hooks: bool,
    dry_run: bool,
    with_laya: bool,
    no_index: bool,
) -> Result<()> {
    let (root, _) = resolve_repo_root(repo)?;
    let use_local_hooks = local_hooks || !shared_hooks;
    let report = ripgraph::setup::install_agent_setup_dry_run(
        &root,
        &agent,
        hooks,
        use_local_hooks,
        dry_run,
    )?;
    if report.dry_run {
        println!("ripgraph install --dry-run preview for {} (no files modified):", root.display());
    } else {
        println!("ripgraph install complete for {}", root.display());
    }
    if !report.updated_files.is_empty() {
        println!("  agent docs   : {}", report.updated_files.join(", "));
    }
    if report.git_exclude_updated {
        println!(
            "  git hygiene  : {} .ripgraph/ to .git/info/exclude",
            if report.dry_run { "would add" } else { "added" }
        );
    }
    if !report.git_hooks.is_empty() {
        println!("  git hooks    : {}", report.git_hooks.join(", "));
    }
    if let Some(ch) = &report.claude_hook {
        println!("  claude hook  : {} (PostToolUse auto-sync)", ch);
    }
    if report.dry_run {
        if !no_index {
            println!("  index        : would run `ripgraph index`");
        }
        if with_laya {
            println!("  laya         : would install & start local Laya sidecar");
        }
        println!("Re-run without `--dry-run` to apply these changes.");
        return Ok(());
    }
    if !no_index {
        let stats = ripgraph::index_repo(&root, 400, false)?;
        println!(
            "  index        : {} files, {} symbols, {} edges ({} ms)",
            stats.files_total, stats.symbols_total, stats.edges_total, stats.elapsed_ms
        );
    }
    if with_laya {
        let cfg = ripgraph::laya::install_laya(None, None, None, false)?;
        let (_, _, ms, already) =
            ripgraph::laya::start_laya(None, None, None, None, None, None, None)?;
        println!(
            "  laya         : {} at {} ({} ms)",
            if already { "already ONLINE" } else { "started ONLINE" },
            cfg.endpoint_url(),
            ms
        );
    }
    Ok(())
}

#[inline(never)]
fn handle_uninstall(repo: Option<PathBuf>, remove_index: bool, dry_run: bool) -> Result<()> {
    let (root, _) = resolve_repo_root(repo)?;
    let rep = ripgraph::setup::uninstall_agent_setup(&root, remove_index, dry_run)?;
    if rep.dry_run {
        println!(
            "ripgraph uninstall --dry-run preview for {} (no files modified):",
            root.display()
        );
    } else {
        println!("ripgraph uninstall complete for {}", root.display());
    }
    let nothing = rep.cleaned_files.is_empty()
        && rep.deleted_files.is_empty()
        && rep.removed_git_hooks.is_empty()
        && rep.removed_claude_hooks.is_empty()
        && !rep.git_exclude_cleaned
        && !rep.index_removed;
    if nothing {
        println!("  Nothing to remove (no ripgraph setup artifacts found).");
        return Ok(());
    }
    if !rep.cleaned_files.is_empty() {
        println!("  stripped docs: {}", rep.cleaned_files.join(", "));
    }
    if !rep.deleted_files.is_empty() {
        println!("  removed docs : {}", rep.deleted_files.join(", "));
    }
    if !rep.removed_claude_hooks.is_empty() {
        println!("  claude hooks : {}", rep.removed_claude_hooks.join(", "));
    }
    if !rep.removed_git_hooks.is_empty() {
        println!("  git hooks    : {}", rep.removed_git_hooks.join(", "));
    }
    if rep.git_exclude_cleaned {
        println!("  git hygiene  : removed .ripgraph/ from .git/info/exclude");
    }
    if rep.index_removed {
        println!("  index        : removed index storage");
    }
    if rep.dry_run {
        println!("Re-run without `--dry-run` to apply these removals.");
    }
    Ok(())
}

#[inline(never)]
fn handle_stats(repo: Option<PathBuf>, json: bool) -> Result<()> {
    let (root, _) = resolve_repo_root(repo)?;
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
        if let Some(errs) = val["parse_errors_by_language"].as_object() {
            if !errs.is_empty() {
                println!("  Parse errors : {}", val["parse_errors_by_language"]);
            }
        }
        println!("  Edges: {}", val["edge_kinds"]);
        println!(
            "  Classifiers: Laya ({}) = {}, Clef-Flash (:8082) = {}",
            val["classifiers"]["laya_url"]
                .as_str()
                .unwrap_or("http://127.0.0.1:8081"),
            if val["classifiers"]["laya_8081"].as_bool().unwrap_or(false) {
                "ONLINE"
            } else {
                "offline"
            },
            if val["classifiers"]["clef_flash_8082"]
                .as_bool()
                .unwrap_or(false)
            {
                "ONLINE"
            } else {
                "offline"
            }
        );
    }
    Ok(())
}

fn parse_symbol_kind_flag(s: &str) -> ripgraph::model::SymbolKind {
    match s.trim().to_ascii_lowercase().as_str() {
        "fn" | "func" | "function" => ripgraph::model::SymbolKind::Function,
        "method" => ripgraph::model::SymbolKind::Method,
        "class" => ripgraph::model::SymbolKind::Class,
        "struct" => ripgraph::model::SymbolKind::Struct,
        "interface" => ripgraph::model::SymbolKind::Interface,
        "trait" => ripgraph::model::SymbolKind::Trait,
        "enum" => ripgraph::model::SymbolKind::Enum,
        "type" | "typealias" | "alias" => ripgraph::model::SymbolKind::TypeAlias,
        "const" | "constant" => ripgraph::model::SymbolKind::Constant,
        "mod" | "module" => ripgraph::model::SymbolKind::Module,
        "heading" => ripgraph::model::SymbolKind::Heading,
        "field" => ripgraph::model::SymbolKind::Field,
        "prop" | "property" => ripgraph::model::SymbolKind::Property,
        "var" | "variable" => ripgraph::model::SymbolKind::Variable,
        other => ripgraph::model::SymbolKind::from_str(other),
    }
}

/// `println!` panics when stdout is a pipe whose reader already exited (`ripgraph map | head`).
/// Recognize that panic message (EPIPE on Unix, ERROR_NO_DATA / ERROR_BROKEN_PIPE on Windows).
fn is_broken_stdout_msg(msg: &str) -> bool {
    msg.contains("failed printing to stdout")
        && (msg.contains("Broken pipe")
            || msg.contains("(os error 32)")
            || msg.contains("(os error 109)")
            || msg.contains("(os error 232)"))
}

fn panic_msg(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<String>()
        .map(|s| s.as_str())
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("")
}

fn is_broken_pipe_err(err: &anyhow::Error) -> bool {
    err.chain().any(|e| {
        e.downcast_ref::<std::io::Error>()
            .map(|io| {
                io.kind() == std::io::ErrorKind::BrokenPipe
                    || matches!(io.raw_os_error(), Some(109) | Some(232))
            })
            .unwrap_or(false)
    })
}

mod runtime;

#[cfg(feature = "dhat-heap")]
#[global_allocator]
static DHAT: dhat::Alloc = dhat::Alloc;

fn main() -> Result<()> {
    #[cfg(feature = "memprof")]
    ripgraph::memprof::ckpt("main_entry");
    #[cfg(feature = "memprof")]
    ripgraph::memprof::install_ts_allocator();
    #[cfg(feature = "memprof")]
    ripgraph::memprof::start_sampler();
    #[cfg(feature = "dhat-heap")]
    { *ripgraph::DHAT_PROFILER.lock().unwrap() = Some(dhat::Profiler::builder().trim_backtraces(Some(18)).build()); }
    runtime::init();
    #[cfg(feature = "memprof")]
    ripgraph::memprof::ckpt("after_runtime_init");
    #[cfg(feature = "memprof")]
    ripgraph::memprof::TRACE_ON.store(std::env::var_os("RG_PTRACE").is_some(), std::sync::atomic::Ordering::Relaxed);
    #[cfg(feature = "memprof")]
    ripgraph::memprof::ALL_OPS.store(std::env::var_os("RG_ALLOPS").is_some(), std::sync::atomic::Ordering::Relaxed);
    // A closed downstream pipe is a normal way for a CLI's output to end: exit 0 silently
    // instead of printing a panic backtrace with status 101.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if is_broken_stdout_msg(panic_msg(info.payload())) {
            return;
        }
        default_hook(info);
    }));
    // Windows MSVC defaults to a 1 MB main-thread stack, which can overflow in unoptimized builds
    // or on deeply nested ASTs. Run on an explicit 8 MB stack for consistent cross-platform safety.
    let handle = std::thread::Builder::new()
        .name("ripgraph-main".to_string())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            #[cfg(feature = "memprof")]
            ripgraph::memprof::ckpt("thread_start");
            let r = run_cli();
            #[cfg(feature = "memprof")]
            ripgraph::memprof::ckpt("run_cli_end");
            #[cfg(feature = "memprof")]
            eprintln!("[memprof] stack_committed_kb={}", ripgraph::memprof::stack_committed() / 1024);
            r
        })?;
    let joined = handle.join();
    #[cfg(feature = "dhat-heap")]
    drop(ripgraph::DHAT_PROFILER.lock().unwrap().take());
    #[cfg(feature = "memprof")]
    ripgraph::memprof::ckpt("after_join");
    #[cfg(feature = "memprof")]
    eprintln!("[memprof] exit{}", ripgraph::memprof::stage_fields());
    #[cfg(feature = "memprof")]
    {
        ripgraph::memprof::TRACE_ON.store(false, std::sync::atomic::Ordering::Relaxed);
        ripgraph::memprof::dump_trace();
    }
    #[cfg(feature = "memprof")]
    if std::env::var_os("RG_PAUSE_EXIT").is_some() {
        std::thread::sleep(std::time::Duration::from_secs(6));
    }
    match joined {
        Ok(Err(e)) if is_broken_pipe_err(&e) => std::process::exit(0),
        Ok(res) => res,
        Err(payload) => {
            if is_broken_stdout_msg(panic_msg(payload.as_ref())) {
                std::process::exit(0);
            }
            std::panic::resume_unwind(payload)
        }
    }
}

fn run_cli() -> Result<()> {
    let cli = Cli::parse();
    #[cfg(feature = "memprof")]
    ripgraph::memprof::ckpt("after_parse");
    if cli.global {
        std::env::set_var("RIPGRAPH_STORAGE", "global");
    }
    if cli.timings {
        std::env::set_var("RIPGRAPH_TIMINGS", "1");
    }

    if !matches!(&cli.command, Commands::Watch { .. } | Commands::Ui { export: None, .. }) {
        ripgraph::enable_one_shot_graph_cleanup();
    }
    match cli.command {
        Commands::Index {
            path,
            commits,
            force,
            threads,
            json,
        } => {
            configure_rayon_threads(threads);
            let (root, _) = resolve_repo_root(path.or(cli.repo))?;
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
                        "skipped": stats.skipped,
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
        Commands::Sync {
            files,
            threads,
            json,
        } => {
            configure_rayon_threads(threads);
            let (root, cwd) = resolve_repo_root(cli.repo)?;
            let norm_files: Vec<String> = files
                .iter()
                .map(|f| ripgraph::normalize_spec_from_cwd(&root, &cwd, f))
                .collect();
            let stats = ripgraph::sync_files(&root, &norm_files)?;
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
            let (root, _) = resolve_repo_root(cli.repo)?;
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
            stdin,
            budget_per_symbol,
            task,
            depth,
            hub_cap,
            budget,
            classifier,
            format,
            no_sync,
            include_tests,
            full,
            direction,
        } => {
            let (root, cwd) = resolve_repo_root(cli.repo)?;
            let options = ImpactOptions { depth, direction: ImpactDirection::from_str(&direction), include_tests, full };
            if stdin {
                use std::io::BufRead;
                let mut queries: Vec<String> = symbols
                    .iter()
                    .map(|s| ripgraph::normalize_spec_from_cwd(&root, &cwd, s))
                    .collect();
                let stdin_handle = std::io::stdin();
                for line in stdin_handle.lock().lines() {
                    let line = line?;
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with('#') {
                        continue;
                    }
                    queries.push(ripgraph::normalize_spec_from_cwd(&root, &cwd, trimmed));
                }
                let stdout = std::io::stdout();
                let mut out_lock = std::io::BufWriter::new(stdout.lock());
                ripgraph::run_impact_stream(
                    &root,
                    &queries,
                    task.as_deref(),
                    options,
                    hub_cap,
                    budget,
                    ClassifierBackend::from_str(&classifier),
                    OutputFormat::from_str(&format),
                    !no_sync,
                    &mut out_lock,
                )?;
            } else {
                let norm_symbols: Vec<String> = symbols
                    .iter()
                    .map(|s| ripgraph::normalize_spec_from_cwd(&root, &cwd, s))
                    .collect();
                let out = ripgraph::run_multi_impact_with_options(
                    &root,
                    &norm_symbols,
                    task.as_deref(),
                    options,
                    hub_cap,
                    budget,
                    budget_per_symbol,
                    ClassifierBackend::from_str(&classifier),
                    OutputFormat::from_str(&format),
                    !no_sync,
                )?;
                print!("{}", out);
            }
        }
        Commands::Slice {
            specs,
            budget,
            format,
            no_sync,
            outline,
        } => {
            let (root, cwd) = resolve_repo_root(cli.repo)?;
            let norm_specs: Vec<String> = specs
                .iter()
                .map(|s| ripgraph::normalize_spec_from_cwd(&root, &cwd, s))
                .collect();
            let out = if outline {
                ripgraph::run_outline(
                    &root,
                    &norm_specs,
                    budget,
                    OutputFormat::from_str(&format),
                    !no_sync,
                )?
            } else {
                ripgraph::run_slice(
                    &root,
                    &norm_specs,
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
            semantic,
            classifier,
        } => {
            let (root, cwd) = resolve_repo_root(cli.repo)?;
            let norm_focus = focus.map(|f| ripgraph::normalize_spec_from_cwd(&root, &cwd, &f));
            let out = ripgraph::run_map_with_options(
                &root,
                norm_focus.as_deref(),
                budget,
                OutputFormat::from_str(&format),
                !no_sync,
                semantic,
                ClassifierBackend::from_str(&classifier),
            )?;
            print!("{}", out);
        }
        Commands::Stats { json } => {
            handle_stats(cli.repo, json)?;
        }
        Commands::Laya { action } => {
            handle_laya(*action)?;
        }
        Commands::Install {
            agent,
            hooks,
            local_hooks,
            shared_hooks,
            dry_run,
            with_laya,
            no_index,
        } => {
            handle_install(
                cli.repo,
                agent,
                hooks,
                local_hooks,
                shared_hooks,
                dry_run,
                with_laya,
                no_index,
            )?;
        }
        Commands::Uninstall {
            remove_index,
            dry_run,
        } => {
            handle_uninstall(cli.repo, remove_index, dry_run)?;
        }
        Commands::Hooks { action } => {
            let (root, _) = resolve_repo_root(cli.repo)?;
            match action {
                HooksCommand::Install => {
                    let hooks = ripgraph::setup::install_git_hooks(&root)?;
                    println!("Installed silent ripgraph sync hooks: {}", hooks.join(", "));
                }
                HooksCommand::Remove => {
                    let removed = ripgraph::setup::remove_git_hooks(&root)?;
                    if removed.is_empty() {
                        println!("No ripgraph git hooks were installed.");
                    } else {
                        println!("Removed ripgraph sync hooks: {}", removed.join(", "));
                    }
                }
                HooksCommand::Status => {
                    for (name, active) in ripgraph::setup::git_hooks_status(&root) {
                        println!(
                            "  {:14} : {}",
                            name,
                            if active { "installed" } else { "not installed" }
                        );
                    }
                }
            }
        }
        Commands::Watch { interval_ms } => {
            let (root, _) = resolve_repo_root(cli.repo)?;
            eprintln!(
                "[ripgraph watch] Watching {} every {} ms (Ctrl+C to stop)...",
                root.display(),
                interval_ms
            );
            let _ = ripgraph::run_watch(&root, interval_ms, None)?;
        }
        Commands::Doctor { json } => {
            handle_doctor(cli.repo, json)?;
        }
        Commands::Diff {
            base,
            budget,
            classifier,
            format,
            tests,
            no_sync,
        } => {
            let (root, _) = resolve_repo_root(cli.repo)?;
            let plain = format.eq_ignore_ascii_case("plain");
            let out = ripgraph::run_diff_with_options(
                &root,
                base.as_deref(),
                budget,
                ClassifierBackend::from_str(&classifier),
                OutputFormat::from_str(&format),
                !no_sync,
                tests,
                plain,
            )?;
            print!("{}", out);
        }
        Commands::Path {
            from,
            to,
            max_hops,
            format,
            no_sync,
        } => {
            let (root, cwd) = resolve_repo_root(cli.repo)?;
            let norm_from = ripgraph::normalize_spec_from_cwd(&root, &cwd, &from);
            let norm_to = ripgraph::normalize_spec_from_cwd(&root, &cwd, &to);
            let out = ripgraph::run_path(
                &root,
                &norm_from,
                &norm_to,
                max_hops,
                OutputFormat::from_str(&format),
                !no_sync,
            )?;
            print!("{}", out);
        }
        Commands::Arch {
            focus,
            budget,
            clusters,
            semantic,
            classifier,
            format,
            no_sync,
        } => {
            let (root, cwd) = resolve_repo_root(cli.repo)?;
            let norm_focus = focus.map(|f| ripgraph::normalize_spec_from_cwd(&root, &cwd, &f));
            let out = ripgraph::run_arch_with_options(
                &root,
                norm_focus.as_deref(),
                budget,
                semantic,
                clusters,
                ClassifierBackend::from_str(&classifier),
                OutputFormat::from_str(&format),
                !no_sync,
            )?;
            print!("{}", out);
        }
        Commands::Dead {
            path_prefix,
            include_exported,
            kind,
            limit,
            format,
            no_sync,
        } => {
            let (root, cwd) = resolve_repo_root(cli.repo)?;
            let norm_pref = path_prefix.map(|p| ripgraph::normalize_spec_from_cwd(&root, &cwd, &p));
            let kf = kind.as_deref().map(parse_symbol_kind_flag);
            let out = ripgraph::run_dead_with_limit(
                &root,
                norm_pref.as_deref(),
                include_exported,
                kf,
                limit,
                OutputFormat::from_str(&format),
                !no_sync,
            )?;
            print!("{}", out);
        }
        Commands::Cycles {
            level,
            include_tests,
            include_type_only,
            format,
            no_sync,
        } => {
            let (root, _) = resolve_repo_root(cli.repo)?;
            let format = OutputFormat::from_str(&format);
            let out = match ripgraph::is_function_level(&level) {
                true => ripgraph::run_call_cycles(&root, include_tests, format, !no_sync)?,
                false => ripgraph::run_cycles_with_options(&root, &level, include_type_only, format, !no_sync)?,
            };
            print!("{}", out);
        }
        Commands::Find {
            kind,
            path_prefix,
            name,
            min_callers,
            max_callers,
            exported,
            unused,
            include_tests,
            limit,
            format,
            no_sync,
        } => {
            let (root, cwd) = resolve_repo_root(cli.repo)?;
            let norm_pref = path_prefix.map(|p| ripgraph::normalize_spec_from_cwd(&root, &cwd, &p));
            let kf = kind.as_deref().map(parse_symbol_kind_flag);
            let filter = ripgraph::graph::FindFilter {
                kind: kf,
                path_prefix: norm_pref.as_deref(),
                name_contains: name.as_deref(),
                min_callers,
                max_callers,
                exported_only: exported,
                unused_only: unused,
                include_tests,
                limit,
            };
            let out = ripgraph::run_find(&root, &filter, OutputFormat::from_str(&format), !no_sync)?;
            print!("{}", out);
        }
        Commands::Report { out, no_sync } => {
            let (root, _) = resolve_repo_root(cli.repo)?;
            let md = ripgraph::run_report(&root, out.as_deref(), !no_sync)?;
            if let Some(p) = out {
                println!("Wrote ripgraph architecture report to {}", p.display());
            } else {
                print!("{}", md);
            }
        }
        Commands::Ui {
            port,
            no_open,
            export,
        } => {
            let (root, _) = resolve_repo_root(cli.repo)?;
            if let Some(out_path) = export {
                ripgraph::ui::export_ui_html(&root, &out_path)?;
                println!(
                    "Exported self-contained offline ripgraph UI to {}",
                    out_path.display()
                );
            } else {
                ripgraph::ui::serve_ui(&root, port, !no_open)?;
            }
        }
    }
    Ok(())
}
