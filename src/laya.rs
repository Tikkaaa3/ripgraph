use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Default official Laya Q8_0 GGUF model hosted by ggml-org on HuggingFace (~429 MB).
pub const DEFAULT_LAYA_MODEL_URL: &str =
    "https://huggingface.co/ggml-org/Laya-GGUF/resolve/main/Laya-Q8_0.gguf";
pub const DEFAULT_LAYA_MODEL_FILENAME: &str = "Laya-Q8_0.gguf";
pub const LLAMA_CPP_RELEASES_API: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases/latest";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayaConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub llama_server_path: Option<String>,
    #[serde(default)]
    pub model_path: Option<String>,
    #[serde(default = "default_threads")]
    pub threads: usize,
    #[serde(default)]
    pub gpu_layers: usize,
    #[serde(default = "default_ctx")]
    pub ctx_size: usize,
}

fn default_host() -> String {
    "127.0.0.1".to_string()
}

fn default_port() -> u16 {
    8081
}

fn default_threads() -> usize {
    thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4)
}

fn default_ctx() -> usize {
    4096
}

impl Default for LayaConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            llama_server_path: None,
            model_path: None,
            threads: default_threads(),
            gpu_layers: 0,
            ctx_size: default_ctx(),
        }
    }
}

impl LayaConfig {
    pub fn endpoint_url(&self) -> String {
        format!("http://{}:{}", self.host, self.port)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayaStatus {
    pub running: bool,
    pub endpoint: String,
    pub health_ms: Option<u128>,
    pub managed_pid: Option<u32>,
    pub model_path: Option<String>,
    pub model_exists: bool,
    pub llama_server_path: Option<String>,
    pub llama_server_exists: bool,
    pub config_path: String,
    pub log_path: String,
    pub env_override: Option<String>,
}

/// Base directory for ripgraph user state: `$RIPGRAPH_HOME` or `~/.ripgraph`.
pub fn ripgraph_home_dir() -> PathBuf {
    if let Ok(custom) = env::var("RIPGRAPH_HOME") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(home) = env::var("USERPROFILE").or_else(|_| env::var("HOME")) {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".ripgraph");
        }
    }
    env::temp_dir().join(".ripgraph")
}

pub fn laya_dir() -> PathBuf {
    ripgraph_home_dir().join("laya")
}

pub fn config_path() -> PathBuf {
    laya_dir().join("config.json")
}

pub fn pid_path() -> PathBuf {
    laya_dir().join("laya.pid")
}

pub fn log_path() -> PathBuf {
    laya_dir().join("laya.log")
}

pub fn load_config() -> LayaConfig {
    let path = config_path();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(cfg) = serde_json::from_str::<LayaConfig>(&raw) {
            return cfg;
        }
    }
    LayaConfig::default()
}

pub fn save_config(cfg: &LayaConfig) -> Result<()> {
    let dir = laya_dir();
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let body = serde_json::to_string_pretty(cfg)?;
    fs::write(config_path(), body).with_context(|| "writing laya config.json")?;
    Ok(())
}

/// Resolve the effective Laya base URL (`RIPGRAPH_LAYA_URL` > `~/.ripgraph/laya/config.json` > `http://127.0.0.1:8081`).
pub fn effective_laya_url() -> String {
    if let Ok(url) = env::var("RIPGRAPH_LAYA_URL") {
        let trimmed = url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let cfg = load_config();
    cfg.endpoint_url()
}

pub fn check_health_latency(base_url: &str) -> Option<u128> {
    #[cfg(windows)]
    if crate::loopback::closed(base_url) {
        return None;
    }
    let url = format!("{}/health", base_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(250))
        .timeout_read(Duration::from_millis(400))
        .build();
    let t0 = Instant::now();
    match agent.get(&url).call() {
        Ok(resp) if resp.status() == 200 => Some(t0.elapsed().as_millis()),
        _ => None,
    }
}

fn read_pid_file() -> Option<u32> {
    fs::read_to_string(pid_path())
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
}

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

fn llama_server_binary_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// Locate an already-installed `llama-server` binary in `~/.ripgraph/laya/bin` or on `PATH`.
pub fn detect_llama_server() -> Option<PathBuf> {
    let bin_name = llama_server_binary_name();
    let local_bin = laya_dir().join("bin").join(bin_name);
    if local_bin.is_file() {
        return Some(local_bin);
    }
    // Check PATH
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn download_file_with_progress(url: &str, dest: &Path, label: &str) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("part");
    eprintln!("[ripgraph laya] Downloading {} from {} ...", label, url);

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", concat!("ripgraph/", env!("CARGO_PKG_VERSION")))
        .call()
        .with_context(|| format!("downloading {}", url))?;

    let total_bytes: Option<u64> = resp
        .header("Content-Length")
        .and_then(|h| h.parse::<u64>().ok());

    let mut reader = resp.into_reader();
    let mut out = File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_report = Instant::now();

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        downloaded += n as u64;
        if last_report.elapsed() >= Duration::from_secs(2) {
            if let Some(tot) = total_bytes {
                let pct = (downloaded as f64 / tot.max(1) as f64) * 100.0;
                eprintln!(
                    "  ... {:.1} / {:.1} MB ({:.0}%)",
                    downloaded as f64 / 1_048_576.0,
                    tot as f64 / 1_048_576.0,
                    pct
                );
            } else {
                eprintln!("  ... {:.1} MB", downloaded as f64 / 1_048_576.0);
            }
            last_report = Instant::now();
        }
    }
    out.flush()?;
    drop(out);
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&tmp, dest).with_context(|| format!("moving {} -> {}", tmp.display(), dest.display()))?;
    eprintln!(
        "[ripgraph laya] Saved {} ({:.1} MB) -> {}",
        label,
        downloaded as f64 / 1_048_576.0,
        dest.display()
    );
    Ok(())
}

fn find_llama_server_in_dir(root: &Path) -> Option<PathBuf> {
    let target = llama_server_binary_name();
    let direct = root.join(target);
    if direct.is_file() {
        return Some(direct);
    }
    let entries = fs::read_dir(root).ok()?;
    for e in entries.flatten() {
        let p = e.path();
        if p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some(target) {
            return Some(p);
        }
        if p.is_dir() {
            if let Some(found) = find_llama_server_in_dir(&p) {
                return Some(found);
            }
        }
    }
    None
}

fn select_llama_cpp_asset(assets: &[serde_json::Value]) -> Option<(String, String)> {
    let (os_needles, arch_needles): (&[&str], &[&str]) = if cfg!(target_os = "windows") {
        (
            &["win-cpu", "win-avx2", "win-noavx"],
            if cfg!(target_arch = "aarch64") {
                &["arm64"]
            } else {
                &["x64"]
            },
        )
    } else if cfg!(target_os = "macos") {
        (
            &["macos"],
            if cfg!(target_arch = "aarch64") {
                &["arm64"]
            } else {
                &["x64"]
            },
        )
    } else {
        (
            &["ubuntu", "linux"],
            if cfg!(target_arch = "aarch64") {
                &["arm64", "aarch64"]
            } else {
                &["x64", "x86_64"]
            },
        )
    };

    for os_n in os_needles {
        for a in assets {
            let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let url = a
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let nl = name.to_ascii_lowercase();
            if nl.contains(os_n)
                && arch_needles.iter().any(|an| nl.contains(an))
                && (nl.ends_with(".zip") || nl.ends_with(".tar.gz") || nl.ends_with(".tgz"))
                && !nl.contains("cudart")
            {
                return Some((name.to_string(), url.to_string()));
            }
        }
    }
    None
}

/// Sanitize a filename extracted from an arbitrary URL so it can never traverse directories
/// or inject shell/PowerShell metacharacters (`..`, `/`, `\`, `'`, `;`, `$`, etc.).
pub fn sanitize_download_filename(raw: &str, fallback: &str) -> String {
    let base = raw
        .split('?')
        .next()
        .unwrap_or(raw)
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() || trimmed.contains("..") {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn extract_archive(archive: &Path, dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)?;
    let name = archive
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let status = if name.ends_with(".zip") && cfg!(windows) {
        // Pass paths via environment variables + `-LiteralPath` so single quotes, `$`, or wildcard
        // characters (`[ ]`) in user profile paths or filenames can NEVER trigger PowerShell injection.
        Command::new("powershell")
            .env("RG_ARCHIVE", archive)
            .env("RG_DEST", dest_dir)
            .args([
                "-NoProfile",
                "-Command",
                "Expand-Archive -LiteralPath $env:RG_ARCHIVE -DestinationPath $env:RG_DEST -Force",
            ])
            .status()
            .context("running PowerShell Expand-Archive")?
    } else if name.ends_with(".zip") {
        Command::new("unzip")
            .args([
                "-o",
                &archive.display().to_string(),
                "-d",
                &dest_dir.display().to_string(),
            ])
            .status()
            .context("running unzip")?
    } else {
        Command::new("tar")
            .args([
                "-xzf",
                &archive.display().to_string(),
                "-C",
                &dest_dir.display().to_string(),
            ])
            .status()
            .context("running tar -xzf")?
    };

    if !status.success() {
        bail!("failed to extract archive {}", archive.display());
    }
    Ok(())
}

fn download_llama_server(custom_url: Option<&str>) -> Result<PathBuf> {
    let bin_dir = laya_dir().join("bin");
    fs::create_dir_all(&bin_dir)?;

    let (asset_name, download_url) = if let Some(u) = custom_url {
        let fname = sanitize_download_filename(u, "llama-server-download");
        (fname, u.to_string())
    } else {
        eprintln!(
            "[ripgraph laya] Looking up latest llama.cpp release from {} ...",
            LLAMA_CPP_RELEASES_API
        );
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(20))
            .build();
        let release: serde_json::Value = agent
            .get(LLAMA_CPP_RELEASES_API)
            .set("User-Agent", concat!("ripgraph/", env!("CARGO_PKG_VERSION")))
            .call()
            .context("fetching llama.cpp latest release metadata")?
            .into_json()?;
        let assets = release
            .get("assets")
            .and_then(|v| v.as_array())
            .context("missing assets in GitHub release response")?;
        select_llama_cpp_asset(assets).context(
            "could not find a matching prebuilt llama.cpp archive for this platform; pass --llama-server <path-or-url>",
        )?
    };

    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".zip") || lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let archive_path = bin_dir.join(&asset_name);
        download_file_with_progress(&download_url, &archive_path, "llama-server archive")?;
        extract_archive(&archive_path, &bin_dir)?;
        let _ = fs::remove_file(&archive_path);
        let bin = find_llama_server_in_dir(&bin_dir).context(
            "archive extracted, but llama-server binary was not found inside it; pass --llama-server <path>",
        )?;
        Ok(bin)
    } else {
        let dest = bin_dir.join(llama_server_binary_name());
        download_file_with_progress(&download_url, &dest, "llama-server")?;
        Ok(dest)
    }
}

/// Install or configure Laya model + `llama-server` binary (with default HuggingFace URL and local/URL overrides).
pub fn install_laya(
    model_override: Option<&str>,
    llama_server_override: Option<&str>,
    port: Option<u16>,
    force: bool,
) -> Result<LayaConfig> {
    let mut cfg = load_config();
    if let Some(p) = port {
        cfg.port = p;
    }

    // 1. Resolve llama-server binary
    let server_path = if let Some(spec) = llama_server_override {
        if is_url(spec) {
            download_llama_server(Some(spec))?
        } else {
            let p = PathBuf::from(spec);
            if !p.is_file() {
                bail!("--llama-server path does not exist: {}", p.display());
            }
            p
        }
    } else if !force {
        if let Some(existing) = cfg
            .llama_server_path
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .or_else(detect_llama_server)
        {
            eprintln!("[ripgraph laya] Using existing llama-server: {}", existing.display());
            existing
        } else {
            download_llama_server(None)?
        }
    } else {
        download_llama_server(None)?
    };
    cfg.llama_server_path = Some(server_path.display().to_string());

    // 2. Resolve Laya GGUF model
    let models_dir = laya_dir().join("models");
    let model_path = if let Some(spec) = model_override {
        if is_url(spec) {
            let fname = sanitize_download_filename(spec, DEFAULT_LAYA_MODEL_FILENAME);
            let dest = models_dir.join(&fname);
            if force || !dest.is_file() {
                download_file_with_progress(spec, &dest, &fname)?;
            } else {
                eprintln!("[ripgraph laya] Model already present: {}", dest.display());
            }
            dest
        } else {
            let p = PathBuf::from(spec);
            if !p.is_file() {
                bail!("--model path does not exist: {}", p.display());
            }
            eprintln!("[ripgraph laya] Using local model: {}", p.display());
            p
        }
    } else {
        let existing_cfg = cfg
            .model_path
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_file());
        let default_dest = models_dir.join(DEFAULT_LAYA_MODEL_FILENAME);
        if !force {
            if let Some(p) = existing_cfg {
                eprintln!("[ripgraph laya] Using configured model: {}", p.display());
                p
            } else if default_dest.is_file() {
                eprintln!("[ripgraph laya] Using existing model: {}", default_dest.display());
                default_dest
            } else {
                download_file_with_progress(
                    DEFAULT_LAYA_MODEL_URL,
                    &default_dest,
                    DEFAULT_LAYA_MODEL_FILENAME,
                )?;
                default_dest
            }
        } else {
            download_file_with_progress(
                DEFAULT_LAYA_MODEL_URL,
                &default_dest,
                DEFAULT_LAYA_MODEL_FILENAME,
            )?;
            default_dest
        }
    };
    cfg.model_path = Some(model_path.display().to_string());

    save_config(&cfg)?;
    Ok(cfg)
}

/// Start Laya `llama-server` detached in the background and wait until `/health` returns 200.
pub fn start_laya(
    port: Option<u16>,
    host: Option<&str>,
    gpu_layers: Option<usize>,
    threads: Option<usize>,
    ctx_size: Option<usize>,
    model_override: Option<&str>,
    llama_server_override: Option<&str>,
) -> Result<(LayaConfig, Option<u32>, u128, bool)> {
    let mut cfg = load_config();
    if let Some(p) = port {
        cfg.port = p;
    }
    if let Some(h) = host {
        cfg.host = h.to_string();
    }
    if let Some(g) = gpu_layers {
        cfg.gpu_layers = g;
    }
    if let Some(t) = threads {
        cfg.threads = t.max(1);
    }
    if let Some(c) = ctx_size {
        cfg.ctx_size = c.max(512);
    }
    if let Some(m) = model_override {
        cfg.model_path = Some(m.to_string());
    }
    if let Some(s) = llama_server_override {
        cfg.llama_server_path = Some(s.to_string());
    }

    let endpoint = cfg.endpoint_url();
    if let Some(ms) = check_health_latency(&endpoint) {
        save_config(&cfg)?;
        return Ok((cfg, read_pid_file(), ms, true));
    }

    let server_bin = cfg
        .llama_server_path
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(detect_llama_server)
        .context(
            "llama-server binary not configured or not found. Run `ripgraph laya install` (or pass --llama-server <path>).",
        )?;

    let model_file = cfg
        .model_path
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            let def = laya_dir().join("models").join(DEFAULT_LAYA_MODEL_FILENAME);
            def.is_file().then_some(def)
        })
        .context(
            "Laya GGUF model not configured or not found. Run `ripgraph laya install` (or pass --model <path>).",
        )?;

    cfg.llama_server_path = Some(server_bin.display().to_string());
    cfg.model_path = Some(model_file.display().to_string());
    save_config(&cfg)?;

    let lp = log_path();
    if let Some(parent) = lp.parent() {
        fs::create_dir_all(parent)?;
    }
    let log_out = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&lp)
        .with_context(|| format!("opening {}", lp.display()))?;
    let log_err = log_out.try_clone()?;

    let mut cmd = Command::new(&server_bin);
    cmd.arg("-m")
        .arg(&model_file)
        .args(["--alias", "laya"])
        .args(["-ngl", &cfg.gpu_layers.to_string()]);
    if cfg.gpu_layers == 0 {
        cmd.args(["-dev", "none"]);
    }
    cmd.args(["-t", &cfg.threads.to_string()])
        .args(["-c", &cfg.ctx_size.to_string()])
        .args(["-np", "1"])
        .args(["--host", &cfg.host])
        .args(["--port", &cfg.port.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    }

    let t0 = Instant::now();
    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning {}", server_bin.display()))?;
    let pid = child.id();
    fs::write(pid_path(), pid.to_string())?;

    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            let tail = read_log_tail(20).unwrap_or_default();
            let _ = fs::remove_file(pid_path());
            bail!(
                "llama-server exited early ({}). Recent logs ({}):\n{}",
                status,
                lp.display(),
                tail
            );
        }
        if check_health_latency(&endpoint).is_some() {
            return Ok((cfg, Some(pid), t0.elapsed().as_millis(), false));
        }
        thread::sleep(Duration::from_millis(250));
    }

    let tail = read_log_tail(20).unwrap_or_default();
    bail!(
        "Timed out waiting 30s for Laya at {}/health (pid={}). Recent logs ({}):\n{}",
        endpoint,
        pid,
        lp.display(),
        tail
    );
}

/// Stop the background Laya server tracked in `~/.ripgraph/laya/laya.pid`.
pub fn stop_laya() -> Result<Option<u32>> {
    let Some(pid) = read_pid_file() else {
        return Ok(None);
    };

    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    let _ = fs::remove_file(pid_path());
    Ok(Some(pid))
}

pub fn laya_status() -> LayaStatus {
    let cfg = load_config();
    let env_override = env::var("RIPGRAPH_LAYA_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let endpoint = env_override
        .clone()
        .unwrap_or_else(|| cfg.endpoint_url());
    let health_ms = check_health_latency(&endpoint);
    let model_exists = cfg
        .model_path
        .as_deref()
        .map(|p| Path::new(p).is_file())
        .unwrap_or(false);
    let llama_server_exists = cfg
        .llama_server_path
        .as_deref()
        .map(|p| Path::new(p).is_file())
        .unwrap_or(false);

    LayaStatus {
        running: health_ms.is_some(),
        endpoint,
        health_ms,
        managed_pid: read_pid_file(),
        model_path: cfg.model_path,
        model_exists,
        llama_server_path: cfg.llama_server_path,
        llama_server_exists,
        config_path: config_path().display().to_string(),
        log_path: log_path().display().to_string(),
        env_override,
    }
}

pub fn read_log_tail(lines: usize) -> Result<String> {
    let lp = log_path();
    if !lp.is_file() {
        return Ok(format!(
            "(no log file yet at {} — run `ripgraph laya start` first)\n",
            lp.display()
        ));
    }
    let content = fs::read_to_string(&lp)?;
    let all: Vec<&str> = content.lines().collect();
    let start = all.len().saturating_sub(lines.max(1));
    let mut out = all[start..].join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}
