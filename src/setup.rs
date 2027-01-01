use crate::laya;
use crate::store::{self, GraphStore};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const HOOK_NAMES: &[&str] = &["post-commit", "post-merge", "post-checkout"];
const HOOK_START: &str = "# ripgraph:start";
const HOOK_END: &str = "# ripgraph:end";

const DOC_START: &str = "<!-- ripgraph:start -->";
const DOC_END: &str = "<!-- ripgraph:end -->";

const AGENT_INSTRUCTIONS: &str = r#"<!-- ripgraph:start -->
## ripgraph — Local AST Code Graph

Use `ripgraph` first for structured code navigation, symbol reading, and blast-radius analysis instead of `cat`/`sed` or blind multi-file grepping:

### Building / Editing
- **Read file structure before editing:** `ripgraph slice --outline file1.rs file2.rs`
- **Read exact symbols or line ranges (replaces `cat`/`sed`):** `ripgraph slice path/to/file.rs:Sym1,Sym2 other.rs:10-40`
- **Locate unfamiliar code by concept or symbol:** `ripgraph query "<task or topic>" --budget 2500`
- **Architecture overview:** `ripgraph arch` (add `--semantic` if Laya is running)

### Reviewing / Refactoring / Cross-File Safety
- **Start every review with diff blast radius:** `ripgraph diff` (or `ripgraph diff --tests` for impacted tests)
- **Find every caller/user before changing or deleting a symbol:**
  `ripgraph impact <SymbolName> --task "<planned change>" --budget 3500` (`--full` lists every caller within 3 steps by file)
- **Audit unused code (internal, exported but unused here, used by tests only):** `ripgraph dead`
- **Trace forward call pipeline:** `ripgraph impact <SymbolName> --direction callees`
- **Shortest call chain between two symbols:** `ripgraph path <FromSymbol> <ToSymbol>` (or `file:line`, for one of several overloads)

### Honest Boundary
- Use `rg` / grep for exact arbitrary string literals, external dependencies outside the repo, or non-code config text.
- `ripgraph` auto-detects the repo root from subfolders and auto-syncs dirty files on read. If Laya is running (`ripgraph laya status`), `--task` adds `[HIGH]/[MEDIUM]/[SAFE]` risk triage.
<!-- ripgraph:end -->"#;

fn upsert_marked_block(existing: &str, start: &str, end: &str, block: &str) -> String {
    if let (Some(s_idx), Some(e_idx)) = (existing.find(start), existing.find(end)) {
        if e_idx >= s_idx {
            let after_end = e_idx + end.len();
            let mut out = String::new();
            out.push_str(&existing[..s_idx]);
            out.push_str(block);
            out.push_str(&existing[after_end..]);
            return out;
        }
    }
    if existing.trim().is_empty() {
        format!("{}\n", block)
    } else if existing.ends_with('\n') {
        format!("{}\n{}\n", existing, block)
    } else {
        format!("{}\n\n{}\n", existing, block)
    }
}

fn strip_marked_block(existing: &str, start: &str, end: &str) -> Option<String> {
    let s_idx = existing.find(start)?;
    let e_idx = existing.find(end)?;
    if e_idx < s_idx {
        return None;
    }
    let after_end = e_idx + end.len();
    let before = existing[..s_idx].trim_end_matches('\n');
    let after = existing[after_end..].trim_start_matches('\n');
    let mut out = String::new();
    if !before.is_empty() {
        out.push_str(before);
        out.push('\n');
    }
    if !after.is_empty() {
        out.push_str(after);
    }
    Some(out)
}

fn git_hooks_dir(repo_root: &Path) -> Option<PathBuf> {
    crate::git::resolve_git_common_dir(repo_root).map(|d| d.join("hooks"))
}

pub fn install_git_hooks(repo_root: &Path) -> Result<Vec<String>> {
    let Some(hooks_dir) = git_hooks_dir(repo_root) else {
        bail!(
            "Not a git repository (missing .git directory at {}).",
            repo_root.display()
        );
    };
    fs::create_dir_all(&hooks_dir)?;

    let hook_block = format!(
        "{}\nif command -v ripgraph >/dev/null 2>&1; then\n  (ripgraph sync >/dev/null 2>&1 &)\nfi\n{}",
        HOOK_START, HOOK_END
    );

    let mut installed = Vec::new();
    for name in HOOK_NAMES {
        let p = hooks_dir.join(name);
        let existing = fs::read_to_string(&p).unwrap_or_else(|_| "#!/bin/sh\n".to_string());
        let updated = upsert_marked_block(&existing, HOOK_START, HOOK_END, &hook_block);
        fs::write(&p, updated).with_context(|| format!("writing git hook {}", p.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&p)?.permissions();
            perms.set_mode(perms.mode() | 0o111);
            let _ = fs::set_permissions(&p, perms);
        }
        installed.push((*name).to_string());
    }
    Ok(installed)
}

pub fn remove_git_hooks(repo_root: &Path) -> Result<Vec<String>> {
    let Some(hooks_dir) = git_hooks_dir(repo_root) else {
        return Ok(Vec::new());
    };
    let mut removed = Vec::new();
    for name in HOOK_NAMES {
        let p = hooks_dir.join(name);
        let Ok(content) = fs::read_to_string(&p) else {
            continue;
        };
        if let Some(cleaned) = strip_marked_block(&content, HOOK_START, HOOK_END) {
            let trimmed = cleaned.trim();
            if trimmed.is_empty() || trimmed == "#!/bin/sh" || trimmed == "#!/usr/bin/env sh" {
                let _ = fs::remove_file(&p);
            } else {
                fs::write(&p, cleaned)?;
            }
            removed.push((*name).to_string());
        }
    }
    Ok(removed)
}

pub fn git_hooks_status(repo_root: &Path) -> Vec<(String, bool)> {
    let Some(hooks_dir) = git_hooks_dir(repo_root) else {
        return HOOK_NAMES.iter().map(|n| ((*n).to_string(), false)).collect();
    };
    HOOK_NAMES
        .iter()
        .map(|name| {
            let p = hooks_dir.join(name);
            let active = fs::read_to_string(&p)
                .map(|c| c.contains(HOOK_START))
                .unwrap_or(false);
            ((*name).to_string(), active)
        })
        .collect()
}

fn install_claude_post_tool_hook(repo_root: &Path, local_only: bool) -> Result<PathBuf> {
    let dir = repo_root.join(".claude");
    fs::create_dir_all(&dir)?;
    let filename = if local_only {
        "settings.local.json"
    } else {
        "settings.json"
    };
    let path = dir.join(filename);
    let mut root: Value = if path.is_file() {
        serde_json::from_str(&fs::read_to_string(&path)?).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };
    if !root.is_object() {
        root = json!({});
    }

    let hooks = root
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let post_tool = hooks
        .as_object_mut()
        .unwrap()
        .entry("PostToolUse")
        .or_insert_with(|| json!([]));
    if !post_tool.is_array() {
        *post_tool = json!([]);
    }
    let arr = post_tool.as_array_mut().unwrap();
    let already = arr.iter().any(|item| item.to_string().contains("ripgraph sync"));
    if !already {
        arr.push(json!({
            "matcher": "Edit|Write|MultiEdit",
            "hooks": [
                {
                    "type": "command",
                    "command": "ripgraph sync >/dev/null 2>&1 || true"
                }
            ]
        }));
    }
    fs::write(&path, serde_json::to_string_pretty(&root)?)?;
    Ok(path)
}

#[derive(Debug, Clone)]
pub struct InstallReport {
    pub updated_files: Vec<String>,
    pub git_hooks: Vec<String>,
    pub claude_hook: Option<String>,
    pub git_exclude_updated: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct UninstallReport {
    pub cleaned_files: Vec<String>,
    pub deleted_files: Vec<String>,
    pub removed_git_hooks: Vec<String>,
    pub removed_claude_hooks: Vec<String>,
    pub git_exclude_cleaned: bool,
    pub index_removed: bool,
    pub dry_run: bool,
}

fn claude_hook_rel_path(local_only: bool) -> &'static str {
    if local_only {
        ".claude/settings.local.json"
    } else {
        ".claude/settings.json"
    }
}

fn remove_claude_post_tool_hook_from(path: &Path, dry_run: bool) -> Result<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let raw = fs::read_to_string(path)?;
    if !raw.contains("ripgraph sync") {
        return Ok(false);
    }
    if dry_run {
        return Ok(true);
    }
    let Ok(mut root) = serde_json::from_str::<Value>(&raw) else {
        return Ok(false);
    };
    let mut changed = false;
    if let Some(obj) = root.as_object_mut() {
        let mut drop_hooks = false;
        if let Some(hooks_obj) = obj.get_mut("hooks").and_then(|v| v.as_object_mut()) {
            let mut drop_post = false;
            if let Some(arr) = hooks_obj
                .get_mut("PostToolUse")
                .and_then(|v| v.as_array_mut())
            {
                let before = arr.len();
                arr.retain(|item| !item.to_string().contains("ripgraph sync"));
                if arr.len() != before {
                    changed = true;
                }
                if arr.is_empty() {
                    drop_post = true;
                }
            }
            if drop_post {
                hooks_obj.remove("PostToolUse");
            }
            if hooks_obj.is_empty() {
                drop_hooks = true;
            }
        }
        if drop_hooks {
            obj.remove("hooks");
        }
        if changed {
            if obj.is_empty() {
                let _ = fs::remove_file(path);
                if let Some(parent) = path.parent() {
                    let _ = fs::remove_dir(parent);
                }
            } else {
                fs::write(path, serde_json::to_string_pretty(&root)?)?;
            }
        }
    }
    Ok(changed)
}

fn remove_git_info_exclude_entry(repo_root: &Path, dry_run: bool) -> Result<bool> {
    let Some(common_git) = crate::git::resolve_git_common_dir(repo_root) else {
        return Ok(false);
    };
    let exclude_path = common_git.join("info").join("exclude");
    if !exclude_path.is_file() {
        return Ok(false);
    }
    let existing = fs::read_to_string(&exclude_path)?;
    let has_entry = existing
        .lines()
        .any(|l| l.trim() == ".ripgraph" || l.trim() == ".ripgraph/");
    if !has_entry {
        return Ok(false);
    }
    if dry_run {
        return Ok(true);
    }
    let filtered: Vec<&str> = existing
        .lines()
        .filter(|l| {
            let t = l.trim();
            t != ".ripgraph"
                && t != ".ripgraph/"
                && t != "# ripgraph local code graph index"
        })
        .collect();
    let mut updated = filtered.join("\n");
    if !updated.is_empty() {
        updated.push('\n');
    }
    fs::write(&exclude_path, updated)?;
    Ok(true)
}

/// One-command agent & repo setup: injects idempotent `ripgraph` guidance into selected agent
/// instruction files (`claude`, `codex`, `cursor`, `windsurf`, or `all`), configures `.git/info/exclude`,
/// and optionally installs silent git hooks + Claude Code `PostToolUse` auto-sync hook
/// (defaulting to gitignored `.claude/settings.local.json` unless shared hooks are opted in).
pub fn install_agent_setup(
    repo_root: &Path,
    agents: &[String],
    with_hooks: bool,
) -> Result<InstallReport> {
    install_agent_setup_with_options(repo_root, agents, with_hooks, true)
}

pub fn install_agent_setup_with_options(
    repo_root: &Path,
    agents: &[String],
    with_hooks: bool,
    local_claude_hooks: bool,
) -> Result<InstallReport> {
    install_agent_setup_dry_run(repo_root, agents, with_hooks, local_claude_hooks, false)
}

pub fn install_agent_setup_dry_run(
    repo_root: &Path,
    agents: &[String],
    with_hooks: bool,
    local_claude_hooks: bool,
    dry_run: bool,
) -> Result<InstallReport> {
    let mut targets: Vec<PathBuf> = Vec::new();
    let mut want_claude = false;

    let normalized: Vec<String> = if agents.is_empty() {
        vec!["claude".to_string(), "codex".to_string()]
    } else {
        agents
            .iter()
            .flat_map(|s| s.split(','))
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    };

    for a in &normalized {
        match a.as_str() {
            "all" => {
                want_claude = true;
                targets.push(repo_root.join("CLAUDE.md"));
                targets.push(repo_root.join("AGENTS.md"));
                targets.push(repo_root.join(".cursor").join("rules").join("ripgraph.mdc"));
                targets.push(repo_root.join(".windsurfrules"));
                targets.push(repo_root.join("GEMINI.md"));
                targets.push(repo_root.join(".clinerules"));
                targets.push(repo_root.join("OPENCODE.md"));
                targets.push(repo_root.join(".rules"));
                targets.push(repo_root.join("CONVENTIONS.md"));
            }
            "claude" | "claude-code" => {
                want_claude = true;
                targets.push(repo_root.join("CLAUDE.md"));
            }
            "codex" | "openai" | "agents" => {
                targets.push(repo_root.join("AGENTS.md"));
            }
            "cursor" => {
                targets.push(repo_root.join(".cursor").join("rules").join("ripgraph.mdc"));
            }
            "windsurf" => {
                targets.push(repo_root.join(".windsurfrules"));
            }
            "gemini" | "gemini-cli" => {
                targets.push(repo_root.join("GEMINI.md"));
            }
            "cline" | "roo" | "roocode" => {
                targets.push(repo_root.join(".clinerules"));
            }
            "opencode" => {
                targets.push(repo_root.join("OPENCODE.md"));
            }
            "zed" => {
                targets.push(repo_root.join(".rules"));
            }
            "aider" => {
                targets.push(repo_root.join("CONVENTIONS.md"));
            }
            other => {
                bail!(
                    "Unknown agent '{}'. Supported: claude, codex, cursor, windsurf, gemini, cline, opencode, zed, aider, all",
                    other
                );
            }
        }
    }

    // Deduplicate preserving order
    let mut seen = std::collections::HashSet::new();
    targets.retain(|p| seen.insert(p.clone()));

    let mut updated_files = Vec::new();
    for path in targets {
        let rel = path
            .strip_prefix(repo_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.display().to_string());
        if !dry_run {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let existing = fs::read_to_string(&path).unwrap_or_default();
            let block =
                if path.extension().and_then(|e| e.to_str()) == Some("mdc") && existing.is_empty() {
                    format!(
                        "---\ndescription: Use ripgraph local AST code graph for navigation and blast-radius analysis\nalwaysApply: true\n---\n\n{}",
                        AGENT_INSTRUCTIONS
                    )
                } else {
                    AGENT_INSTRUCTIONS.to_string()
                };
            let updated = upsert_marked_block(&existing, DOC_START, DOC_END, &block);
            fs::write(&path, updated).with_context(|| format!("writing {}", path.display()))?;
        }
        updated_files.push(rel);
    }

    let git_exclude_updated = if dry_run {
        if let Some(common_git) = crate::git::resolve_git_common_dir(repo_root) {
            let ex_path = common_git.join("info").join("exclude");
            let existing = fs::read_to_string(&ex_path).unwrap_or_default();
            !existing
                .lines()
                .any(|l| l.trim() == ".ripgraph" || l.trim() == ".ripgraph/")
        } else {
            false
        }
    } else {
        store::ensure_git_info_exclude(repo_root).unwrap_or(false)
    };

    let git_hooks = if with_hooks && crate::git::resolve_git_common_dir(repo_root).is_some() {
        if dry_run {
            HOOK_NAMES.iter().map(|n| (*n).to_string()).collect()
        } else {
            install_git_hooks(repo_root)?
        }
    } else {
        Vec::new()
    };

    let claude_hook = if with_hooks && want_claude {
        if dry_run {
            Some(claude_hook_rel_path(local_claude_hooks).to_string())
        } else {
            let p = install_claude_post_tool_hook(repo_root, local_claude_hooks)?;
            Some(
                p.strip_prefix(repo_root)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| p.display().to_string()),
            )
        }
    } else {
        None
    };

    Ok(InstallReport {
        updated_files,
        git_hooks,
        claude_hook,
        git_exclude_updated,
        dry_run,
    })
}

/// Cleanly revert everything created by `ripgraph install`: strips ripgraph blocks from agent docs
/// (deleting files that become empty), removes Claude Code PostToolUse hooks from both
/// `.claude/settings.local.json` and `.claude/settings.json`, removes ripgraph git hooks,
/// removes `.ripgraph/` from `.git/info/exclude`, and optionally deletes the index.
pub fn uninstall_agent_setup(
    repo_root: &Path,
    remove_index: bool,
    dry_run: bool,
) -> Result<UninstallReport> {
    let agent_files = [
        ("CLAUDE.md", repo_root.join("CLAUDE.md")),
        ("AGENTS.md", repo_root.join("AGENTS.md")),
        (
            ".cursor/rules/ripgraph.mdc",
            repo_root.join(".cursor").join("rules").join("ripgraph.mdc"),
        ),
        (".windsurfrules", repo_root.join(".windsurfrules")),
        ("GEMINI.md", repo_root.join("GEMINI.md")),
        (".clinerules", repo_root.join(".clinerules")),
        ("OPENCODE.md", repo_root.join("OPENCODE.md")),
        (".rules", repo_root.join(".rules")),
        ("CONVENTIONS.md", repo_root.join("CONVENTIONS.md")),
    ];

    let mut cleaned_files = Vec::new();
    let mut deleted_files = Vec::new();
    for (rel, path) in agent_files {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(stripped) = strip_marked_block(&content, DOC_START, DOC_END) else {
            continue;
        };
        let trimmed = stripped.trim();
        let is_only_mdc_header = rel.ends_with(".mdc")
            && trimmed.starts_with("---")
            && trimmed.ends_with("---")
            && trimmed.contains("ripgraph");
        let would_delete = trimmed.is_empty() || is_only_mdc_header;
        if !dry_run {
            if would_delete {
                let _ = fs::remove_file(&path);
                if rel.ends_with(".mdc") {
                    if let Some(rules_dir) = path.parent() {
                        let _ = fs::remove_dir(rules_dir);
                        if let Some(cursor_dir) = rules_dir.parent() {
                            let _ = fs::remove_dir(cursor_dir);
                        }
                    }
                }
            } else {
                fs::write(&path, stripped)?;
            }
        }
        if would_delete {
            deleted_files.push(rel.to_string());
        } else {
            cleaned_files.push(rel.to_string());
        }
    }

    let mut removed_claude_hooks = Vec::new();
    for rel in [".claude/settings.local.json", ".claude/settings.json"] {
        if remove_claude_post_tool_hook_from(&repo_root.join(rel), dry_run)? {
            removed_claude_hooks.push(rel.to_string());
        }
    }

    let removed_git_hooks = if dry_run {
        git_hooks_status(repo_root)
            .into_iter()
            .filter_map(|(name, active)| if active { Some(name) } else { None })
            .collect()
    } else {
        remove_git_hooks(repo_root)?
    };

    let git_exclude_cleaned = remove_git_info_exclude_entry(repo_root, dry_run)?;

    let mut index_removed = false;
    if remove_index {
        let db_path = store::resolve_db_path(repo_root);
        let local_dir = repo_root.join(".ripgraph");
        if db_path.exists() || local_dir.is_dir() {
            index_removed = true;
            if !dry_run {
                if store::is_global_storage() {
                    if let Some(parent) = db_path.parent() {
                        let _ = fs::remove_dir_all(parent);
                    }
                } else if local_dir.is_dir() {
                    let _ = fs::remove_dir_all(&local_dir);
                }
            }
        }
    }

    Ok(UninstallReport {
        cleaned_files,
        deleted_files,
        removed_git_hooks,
        removed_claude_hooks,
        git_exclude_cleaned,
        index_removed,
        dry_run,
    })
}

/// Comprehensive 1-command diagnostics (`ripgraph doctor`) checking index health, git hygiene,
/// hooks, agent setup, and Laya semantic turbocharger availability.
pub fn run_doctor(repo_root: &Path) -> Result<Value> {
    let db_path = store::resolve_db_path(repo_root);
    let db_exists = db_path.is_file();
    let db_bytes = fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);

    let (files, symbols, edges, stored_head, last_index_skipped) = if db_exists {
        let ro_opt = GraphStore::open_readonly_main(repo_root)
            .ok()
            .filter(|ro| ro.schema_is_current());
        if let Some(st) = ro_opt {
            let (f, s, e) = st.counts().unwrap_or((0, 0, 0));
            let sk = st
                .get_meta("last_index_skipped")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
                .and_then(|s| serde_json::from_str::<crate::model::SkippedSummary>(&s).ok());
            (f, s, e, st.get_meta("git_head").ok().flatten(), sk)
        } else {
            match GraphStore::open(repo_root) {
                Ok(st) => {
                    let (f, s, e) = st.counts().unwrap_or((0, 0, 0));
                    let sk = st
                        .get_meta("last_index_skipped")
                        .ok()
                        .flatten()
                        .filter(|s| !s.is_empty())
                        .and_then(|s| serde_json::from_str::<crate::model::SkippedSummary>(&s).ok());
                    (f, s, e, st.get_meta("git_head").ok().flatten(), sk)
                }
                Err(_) => (0, 0, 0, None, None),
            }
        }
    } else {
        (0, 0, 0, None, None)
    };

    let is_git = repo_root.join(".git").exists();
    let cur_head = crate::git::git_head(repo_root);
    // A file without an ending that is no program.
    let is_text = |rel: &str| {
        crate::script::may_be(rel) && crate::script::language_of_file(&repo_root.join(rel)).is_ok_and(|language| language == crate::model::Language::Unknown)
    };
    let dirty_count = crate::git::dirty_supported_files(repo_root)
        .map(|d| d.iter().filter(|rel| !is_text(rel)).count())
        .unwrap_or(0);
    let index_fresh = db_exists
        && (cur_head.is_none() || cur_head == stored_head)
        && dirty_count == 0;

    let exclude_ok = if let Some(common_git) = crate::git::resolve_git_common_dir(repo_root) {
        let ex_path = common_git.join("info").join("exclude");
        fs::read_to_string(&ex_path)
            .map(|c| c.lines().any(|l| l.trim().contains(".ripgraph")))
            .unwrap_or(false)
    } else {
        true
    };

    let claude_shared_hook = fs::read_to_string(repo_root.join(".claude").join("settings.json"))
        .map(|c| c.contains("ripgraph sync"))
        .unwrap_or(false);
    let claude_local_hook =
        fs::read_to_string(repo_root.join(".claude").join("settings.local.json"))
            .map(|c| c.contains("ripgraph sync"))
            .unwrap_or(false);

    let hooks = git_hooks_status(repo_root);
    let hooks_installed = hooks.iter().filter(|(_, ok)| *ok).count();

    let agent_files = [
        ("CLAUDE.md", repo_root.join("CLAUDE.md")),
        ("AGENTS.md", repo_root.join("AGENTS.md")),
        (
            ".cursor/rules/ripgraph.mdc",
            repo_root.join(".cursor").join("rules").join("ripgraph.mdc"),
        ),
        (".windsurfrules", repo_root.join(".windsurfrules")),
        ("GEMINI.md", repo_root.join("GEMINI.md")),
        (".clinerules", repo_root.join(".clinerules")),
        ("OPENCODE.md", repo_root.join("OPENCODE.md")),
        (".rules", repo_root.join(".rules")),
        ("CONVENTIONS.md", repo_root.join("CONVENTIONS.md")),
    ];
    let configured_agents: Vec<String> = agent_files
        .iter()
        .filter(|(_, p)| {
            fs::read_to_string(p)
                .map(|c| c.contains(DOC_START) || c.contains("ripgraph"))
                .unwrap_or(false)
        })
        .map(|(name, _)| (*name).to_string())
        .collect();

    let grammars = crate::parser::grammar_statuses();
    let failed_grammars: Vec<&str> = grammars
        .iter()
        .filter(|g| !g.ok)
        .map(|g| g.language.as_str())
        .collect();
    let laya_st = laya::laya_status();
    let mut recs: Vec<String> = Vec::new();
    if !failed_grammars.is_empty() {
        recs.push(format!(
            "Tree-sitter grammar load failed for: {}. Check pinned grammar ABI compatibility.",
            failed_grammars.join(", ")
        ));
    }
    if !db_exists {
        recs.push("Run `ripgraph index` to build the local AST code graph.".to_string());
    } else if !index_fresh {
        recs.push(format!(
            "Index has {} dirty file(s) or new commits; run `ripgraph sync` (or auto-sync handles it on next query).",
            dirty_count
        ));
    }
    if is_git && !exclude_ok {
        recs.push("Run `ripgraph index` or `ripgraph install` to add `.ripgraph/` to `.git/info/exclude`.".to_string());
    }
    if configured_agents.is_empty() {
        recs.push("Run `ripgraph install --agent claude,codex --hooks` to wire AI coding agents + auto-sync hooks.".to_string());
    } else if is_git && hooks_installed == 0 {
        recs.push("Run `ripgraph hooks install` for silent automatic post-commit/merge/checkout sync.".to_string());
    }
    if !claude_local_hook && !claude_shared_hook && configured_agents.iter().any(|a| a == "CLAUDE.md") {
        recs.push("Optional: run `ripgraph install --agent claude --hooks` to add a local PostToolUse auto-sync hook in `.claude/settings.local.json`.".to_string());
    }
    if !laya_st.running {
        recs.push("Optional: run `ripgraph laya install && ripgraph laya start` to unlock local semantic risk triage & role labels.".to_string());
    }

    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "repo": repo_root.display().to_string(),
        "storage_mode": if store::is_global_storage() { "global" } else { "local" },
        "index": {
            "path": db_path.display().to_string(),
            "exists": db_exists,
            "bytes": db_bytes,
            "files": files,
            "symbols": symbols,
            "edges": edges,
            "fresh": index_fresh,
            "dirty_files": dirty_count,
            "last_skipped": last_index_skipped,
        },
        "grammars": {
            "all_ok": failed_grammars.is_empty(),
            "languages": grammars,
        },
        "git": {
            "is_repo": is_git,
            "info_exclude_clean": exclude_ok,
            "hooks_installed": hooks_installed,
            "hooks": hooks
                .into_iter()
                .map(|(k, v)| (k, Value::Bool(v)))
                .collect::<serde_json::Map<String, Value>>(),
        },
        "agents": {
            "configured": configured_agents,
            "claude_hook_shared": claude_shared_hook,
            "claude_hook_local": claude_local_hook,
        },
        "laya": laya_st,
        "recommendations": recs,
    }))
}
