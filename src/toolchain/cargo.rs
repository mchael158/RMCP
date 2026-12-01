//! Runner for `cargo` and `rustc`. The process starts with a filtered environment, cwd
//! inside the project, a timeout and, on Unix, its own process group plus a memory cap via `setrlimit`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use super::{find_manifest, workspace_root};
use crate::error::MrustError;

#[derive(Debug, Clone)]
pub struct Limits {
    pub check_timeout: Duration,
    pub explain_timeout: Duration,
    pub memory_limit_mb: u64,
    pub max_output_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            check_timeout: Duration::from_secs(env_u64("MRUST_CHECK_TIMEOUT_SECS", 90)),
            explain_timeout: Duration::from_secs(env_u64("MRUST_EXPLAIN_TIMEOUT_SECS", 15)),
            memory_limit_mb: env_u64("MRUST_MEMORY_LIMIT_MB", 4096),
            max_output_bytes: 8 * 1024 * 1024,
        }
    }
}

impl Limits {
    #[cfg_attr(not(unix), allow(dead_code))]
    pub fn memory_bytes(&self) -> u64 {
        self.memory_limit_mb.saturating_mul(1024 * 1024)
    }
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[derive(Debug, Clone)]
pub struct Project {
    pub manifest: PathBuf,
    pub root: PathBuf,
}

impl Project {
    pub fn manifest_dir(&self) -> &Path {
        self.manifest.parent().unwrap_or(self.root.as_path())
    }
}

pub fn resolve_project(path: &str) -> Result<Project, MrustError> {
    let manifest = find_manifest(path)?;
    let root = workspace_root(&manifest);
    let root = super::canonical(&root)
        .map_err(|source| MrustError::io(root.display().to_string(), source))?;
    let manifest_canon = super::canonical(&manifest)
        .map_err(|source| MrustError::io(manifest.display().to_string(), source))?;
    if !manifest_canon.starts_with(&root) {
        return Err(MrustError::PathEscape(manifest_canon.display().to_string()));
    }
    Ok(Project {
        manifest: manifest_canon,
        root,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxInfo {
    pub offline: bool,
    pub timeout_secs: u64,
    pub memory_limit_mb: u64,
    /// On Windows the memory cap is not enforced: there is no `setrlimit`. The timeout and cwd still apply.
    pub memory_enforced: bool,
    pub workdir: String,
}

impl SandboxInfo {
    pub fn new(project: &Project, offline: bool, timeout: Duration, limits: &Limits) -> Self {
        Self {
            offline,
            timeout_secs: timeout.as_secs(),
            memory_limit_mb: limits.memory_limit_mb,
            memory_enforced: cfg!(unix) && limits.memory_limit_mb > 0,
            workdir: project.root.display().to_string(),
        }
    }
}

#[derive(Debug)]
pub struct CargoOutput {
    #[allow(dead_code)]
    pub status_code: Option<i32>,
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

pub async fn run_tool(
    tool: &'static str,
    cwd: &Path,
    args: &[String],
    offline: bool,
    timeout: Duration,
    limits: &Limits,
) -> Result<CargoOutput, MrustError> {
    let mut command = Command::new(tool);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    apply_env(&mut command, offline);
    apply_unix_sandbox(&mut command, limits);

    let mut child = command.spawn().map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            MrustError::ToolchainMissing { tool }
        } else {
            MrustError::Spawn { tool, source }
        }
    })?;
    let pid = child.id().unwrap_or(0);

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let max = limits.max_output_bytes;
    let read_out = read_capped(stdout, max);
    let read_err = read_capped(stderr, max);

    let joined = async move {
        let (out, err, status) = tokio::join!(read_out, read_err, child.wait());
        (out, err, status)
    };

    match tokio::time::timeout(timeout, joined).await {
        Ok((out, err, status)) => {
            let status = status.map_err(|source| MrustError::Spawn { tool, source })?;
            let (stdout, out_trunc) = out?;
            let (stderr, err_trunc) = err?;
            Ok(CargoOutput {
                status_code: status.code(),
                success: status.success(),
                stdout,
                stderr,
                truncated: out_trunc || err_trunc,
            })
        }
        Err(_) => {
            kill_tree(pid);
            Err(MrustError::Timeout {
                tool,
                secs: timeout.as_secs(),
            })
        }
    }
}

async fn read_capped(
    stream: Option<impl AsyncRead + Unpin>,
    max: usize,
) -> Result<(String, bool), MrustError> {
    let Some(mut stream) = stream else {
        return Ok((String::new(), false));
    };
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    let mut truncated = false;
    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|source| MrustError::io("stdout", source))?;
        if n == 0 {
            break;
        }
        if buf.len() >= max {
            truncated = true;
            continue;
        }
        let room = max - buf.len();
        if n > room {
            buf.extend_from_slice(&chunk[..room]);
            truncated = true;
        } else {
            buf.extend_from_slice(&chunk[..n]);
        }
    }
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

fn apply_env(command: &mut Command, offline: bool) {
    command.env_clear();
    for (key, value) in std::env::vars() {
        if env_allowed(&key) {
            command.env(key, value);
        }
    }
    command.env("CARGO_TERM_COLOR", "never");
    command.env("CARGO_TERM_PROGRESS_WHEN", "never");
    command.env("RUST_BACKTRACE", "0");
    if offline {
        command.env("CARGO_NET_OFFLINE", "true");
    }
}

fn env_allowed(key: &str) -> bool {
    const KEEP: &[&str] = &[
        "PATH",
        "PATHEXT",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "HOMEDRIVE",
        "HOMEPATH",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "TMP",
        "TEMP",
        "TMPDIR",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "CARGO_TARGET_DIR",
        "USER",
        "USERNAME",
        "LANG",
        "LC_ALL",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "PROCESSOR_IDENTIFIER",
        "OS",
    ];
    KEEP.iter().any(|item| key.eq_ignore_ascii_case(item))
}

#[cfg(unix)]
fn apply_unix_sandbox(command: &mut Command, limits: &Limits) {
    use std::os::unix::process::CommandExt;
    let memory = limits.memory_bytes();
    unsafe {
        command.pre_exec(move || {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if memory > 0 {
                let limit = libc::rlimit {
                    rlim_cur: memory,
                    rlim_max: memory,
                };
                let _ = libc::setrlimit(libc::RLIMIT_AS, &limit);
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn apply_unix_sandbox(_command: &mut Command, _limits: &Limits) {}

#[cfg(unix)]
fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
        libc::kill(pid as i32, libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Package and feature selection arguments. Names are already validated and never concatenated into a shell.
pub fn selection_args(
    manifest: &Path,
    package: Option<&str>,
    features: &[String],
    no_default_features: bool,
    offline: bool,
) -> Vec<String> {
    let mut args = vec![
        "--manifest-path".to_string(),
        manifest.display().to_string(),
    ];
    if offline {
        args.push("--offline".to_string());
    }
    if let Some(package) = package {
        args.push("--package".to_string());
        args.push(package.to_string());
    }
    if no_default_features {
        args.push("--no-default-features".to_string());
    }
    if !features.is_empty() {
        args.push("--features".to_string());
        args.push(features.join(","));
    }
    args
}
