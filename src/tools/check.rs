//! `cargo check` / `clippy` / `fmt --check`, with diagnostics already prioritized.

use std::sync::Mutex;
use std::time::Instant;

use rmcp::schemars;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::diagnostics::{
    Diagnostic, DiagnosticSource, Severity, Summary, assess_fixes, parse_cargo_json,
    trim_diagnostics,
};
use crate::error::MrustError;
use crate::toolchain::{
    CacheKey, DiagnosticCache, Limits, Project, SandboxInfo, fingerprint, resolve_project,
    run_tool, selection_args, validate_features, validate_package_name,
};

const RESPONSE_LIMIT: usize = 80;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CheckParams {
    /// Path to Cargo.toml or to the package/workspace directory.
    pub project_path: String,
    /// Optional package name (`--package`). Never passed through a shell.
    pub package: Option<String>,
    /// Run `cargo clippy` instead of `cargo check`. Compiler errors are still included.
    #[serde(default)]
    pub clippy: bool,
    /// Also run `cargo fmt --check` and surface drift as style diagnostics.
    #[serde(default)]
    pub fmt_check: bool,
    /// When omitted, network is disabled (`--offline` and `CARGO_NET_OFFLINE`).
    pub offline: Option<bool>,
    /// Comma-joined after validation. Each name must be a cargo ident.
    pub features: Option<Vec<String>>,
    #[serde(default)]
    pub no_default_features: bool,
    /// Ignore the in-memory fingerprint cache.
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Compiles,
    Failing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckReport {
    pub status: CheckStatus,
    pub cache_hit: bool,
    pub elapsed_ms: u64,
    pub manifest_path: String,
    pub workspace_root: String,
    pub diagnostics: Vec<Diagnostic>,
    pub summary: Summary,
    pub sandbox: SandboxInfo,
    pub truncated: bool,
    pub next_actions: Vec<String>,
}

impl CheckReport {
    pub fn error_count(&self) -> usize {
        self.summary.errors
    }

    pub fn summary_text(&self) -> String {
        let cache = if self.cache_hit {
            "cache hit"
        } else {
            "cache miss"
        };
        let head = format!(
            "cargo check: {}, {} error(s), {} warning(s) ({cache}, {} ms).",
            match self.status {
                CheckStatus::Compiles => "compiles",
                CheckStatus::Failing => "failed",
            },
            self.summary.errors,
            self.summary.warnings,
            self.elapsed_ms
        );
        let mut lines = vec![head];
        for diagnostic in self
            .diagnostics
            .iter()
            .filter(|d| d.severity.is_error())
            .take(5)
        {
            lines.push(format!(
                "{}. [{}] {} {}:{} {}",
                diagnostic.rank,
                diagnostic.category.as_str(),
                diagnostic.code.as_deref().unwrap_or("-"),
                diagnostic.file().unwrap_or("?"),
                diagnostic.line(),
                diagnostic.message
            ));
        }
        if let Some(action) = self.next_actions.first() {
            lines.push(action.clone());
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CheckRequest {
    pub project: Project,
    pub package: Option<String>,
    pub features: Vec<String>,
    pub no_default_features: bool,
    pub offline: bool,
    pub clippy: bool,
    pub fmt_check: bool,
}

pub async fn cargo_check(
    cache: &Mutex<DiagnosticCache>,
    limits: &Limits,
    params: CheckParams,
) -> Result<CheckReport, MrustError> {
    let request = request_from_params(&params)?;
    let key = cache_key(&request);
    let finger = fingerprint(&request.project.root);
    if !params.refresh {
        if let Some(finger) = finger {
            if let Some(hit) = cache
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .get(&key, finger)
            {
                return Ok(hit);
            }
        }
    }
    let report = run_check(limits, &request).await?;
    if let Some(finger) = finger {
        cache
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(key, finger, report.clone());
    }
    Ok(report)
}

pub(crate) fn request_from_params(params: &CheckParams) -> Result<CheckRequest, MrustError> {
    if let Some(package) = &params.package {
        validate_package_name(package)?;
    }
    let features = params.features.clone().unwrap_or_default();
    validate_features(&features)?;
    Ok(CheckRequest {
        project: resolve_project(&params.project_path)?,
        package: params.package.clone(),
        features,
        no_default_features: params.no_default_features,
        offline: params.offline.unwrap_or(true),
        clippy: params.clippy,
        fmt_check: params.fmt_check,
    })
}

pub(crate) async fn run_check(
    limits: &Limits,
    request: &CheckRequest,
) -> Result<CheckReport, MrustError> {
    let started = Instant::now();
    let mut args = vec![if request.clippy { "clippy" } else { "check" }.to_string()];
    args.push("--message-format=json".to_string());
    if request.clippy {
        args.push("--no-deps".to_string());
    }
    args.extend(selection_args(
        &request.project.manifest,
        request.package.as_deref(),
        &request.features,
        request.no_default_features,
        request.offline,
    ));

    let output = run_tool(
        "cargo",
        &request.project.root,
        &args,
        request.offline,
        limits.check_timeout,
        limits,
    )
    .await?;

    let mut diagnostics = parse_cargo_json(&output.stdout, DiagnosticSource::Rustc);
    if request.clippy && clippy_missing(&output.stderr) {
        diagnostics.push(note(
            "clippy is not installed (`rustup component add clippy`). The result below is from `cargo check`.",
        ));
        let mut fallback = args;
        fallback[0] = "check".to_string();
        fallback.retain(|arg| arg != "--no-deps");
        let again = run_tool(
            "cargo",
            &request.project.root,
            &fallback,
            request.offline,
            limits.check_timeout,
            limits,
        )
        .await?;
        diagnostics = parse_cargo_json(&again.stdout, DiagnosticSource::Rustc);
        if !again.success && !diagnostics.iter().any(|d| d.severity.is_error()) {
            diagnostics.push(cargo_failure(&again.stderr));
        }
    } else if !output.success && !diagnostics.iter().any(|d| d.severity.is_error()) {
        diagnostics.push(cargo_failure(&output.stderr));
    }

    let mut truncated = output.truncated;
    if request.fmt_check {
        let (fmt_diags, fmt_truncated) = rustfmt(limits, request).await?;
        truncated = truncated || fmt_truncated;
        diagnostics.extend(fmt_diags);
    }

    crate::diagnostics::prioritize(&mut diagnostics);
    assess_fixes(
        &mut diagnostics,
        &request.project.root,
        request.project.manifest_dir(),
        false,
    );
    let mut summary = Summary::from_diagnostics(&diagnostics, diagnostics.len(), 0);
    let (diagnostics, omitted) = trim_diagnostics(diagnostics, RESPONSE_LIMIT);
    summary.returned = diagnostics.len();
    summary.omitted = omitted;
    let status = if summary.errors == 0 {
        CheckStatus::Compiles
    } else {
        CheckStatus::Failing
    };
    Ok(CheckReport {
        status,
        cache_hit: false,
        elapsed_ms: started.elapsed().as_millis() as u64,
        manifest_path: request.project.manifest.display().to_string(),
        workspace_root: request.project.root.display().to_string(),
        next_actions: next_actions(&diagnostics),
        diagnostics,
        summary,
        sandbox: SandboxInfo::new(
            &request.project,
            request.offline,
            limits.check_timeout,
            limits,
        ),
        truncated,
    })
}

fn cache_key(request: &CheckRequest) -> CacheKey {
    CacheKey {
        manifest: request.project.manifest.display().to_string(),
        package: request.package.clone(),
        clippy: request.clippy,
        fmt_check: request.fmt_check,
        offline: request.offline,
        features: request.features.join(","),
        no_default_features: request.no_default_features,
    }
}

fn next_actions(diagnostics: &[Diagnostic]) -> Vec<String> {
    let mut actions = Vec::new();
    for diagnostic in diagnostics.iter().filter(|d| d.severity.is_error()).take(3) {
        if let Some(code) = &diagnostic.code {
            actions.push(format!(
                "Call explain_error on {code} before editing (rank {}).",
                diagnostic.rank
            ));
        }
    }
    if diagnostics.iter().any(|d| {
        d.severity.is_error()
            && matches!(
                d.category,
                crate::diagnostics::Category::Ownership | crate::diagnostics::Category::Lifetime
            )
    }) {
        actions.push(
            "Smallest change that satisfies the borrow checker. Do not start with clone or unsafe."
                .into(),
        );
    }
    actions
}

fn note(message: &str) -> Diagnostic {
    Diagnostic {
        rank: 0,
        severity: Severity::Warning,
        category: crate::diagnostics::Category::Other,
        source: DiagnosticSource::Cargo,
        message: message.to_string(),
        code: None,
        primary_span: None,
        related_spans: Vec::new(),
        notes: Vec::new(),
        suggested_fixes: Vec::new(),
        rendered: None,
    }
}

fn cargo_failure(stderr: &str) -> Diagnostic {
    let text = stderr.trim();
    let message = if text.is_empty() {
        "cargo exited with an error and emitted no JSON diagnostics.".to_string()
    } else {
        let tail: String = text
            .chars()
            .rev()
            .take(1_800)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        format!("cargo failed before emitting diagnostics: {tail}")
    };
    Diagnostic {
        rank: 0,
        severity: Severity::Error,
        category: crate::diagnostics::Category::Other,
        source: DiagnosticSource::Cargo,
        message,
        code: None,
        primary_span: None,
        related_spans: Vec::new(),
        notes: Vec::new(),
        suggested_fixes: Vec::new(),
        rendered: None,
    }
}

fn clippy_missing(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    // Also match a localized rustup message ("clippy não ...").
    lower.contains("no such subcommand") && lower.contains("clippy") || lower.contains("clippy não")
}

async fn rustfmt(
    limits: &Limits,
    request: &CheckRequest,
) -> Result<(Vec<Diagnostic>, bool), MrustError> {
    let args = vec![
        "fmt".to_string(),
        "--manifest-path".to_string(),
        request.project.manifest.display().to_string(),
        "--".to_string(),
        "--check".to_string(),
    ];
    let output = run_tool(
        "cargo",
        &request.project.root,
        &args,
        false,
        limits.check_timeout,
        limits,
    )
    .await?;
    if output.success {
        return Ok((Vec::new(), output.truncated));
    }
    let mut diagnostics = Vec::new();
    let blob = format!("{}\n{}", output.stdout, output.stderr);
    if blob.to_ascii_lowercase().contains("no such subcommand")
        || blob.contains("rustfmt") && blob.contains("not installed")
    {
        diagnostics.push(note(
            "rustfmt is not installed (`rustup component add rustfmt`). fmt_check was skipped.",
        ));
        return Ok((diagnostics, output.truncated));
    }
    for line in blob.lines() {
        if let Some(path) = line.strip_prefix("Diff in ") {
            let path = path.trim().trim_end_matches(':');
            diagnostics.push(Diagnostic {
                rank: 0,
                severity: Severity::Warning,
                category: crate::diagnostics::Category::Style,
                source: DiagnosticSource::Rustfmt,
                message: format!("rustfmt mudaria {path}"),
                code: None,
                primary_span: Some(crate::diagnostics::Span {
                    file: path.to_string(),
                    byte_start: None,
                    byte_end: None,
                    line_start: 1,
                    line_end: 1,
                    column_start: 1,
                    column_end: 1,
                    label: None,
                    text: None,
                    is_primary: true,
                }),
                related_spans: Vec::new(),
                notes: Vec::new(),
                suggested_fixes: Vec::new(),
                rendered: None,
            });
        }
    }
    if diagnostics.is_empty() {
        diagnostics.push(note("cargo fmt --check failed without a recognized diff."));
    }
    Ok((diagnostics, output.truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn real_cargo_check_prioritizes_moved_value() {
        let dir = std::env::temp_dir().join(format!(
            "mrust-check-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"mrust_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src").join("main.rs"),
            "fn main() {\n    let s = String::from(\"hi\");\n    let _t = s;\n    println!(\"{s}\");\n}\n",
        )
        .unwrap();

        let request = CheckRequest {
            project: resolve_project(&dir.to_string_lossy()).unwrap(),
            package: None,
            features: Vec::new(),
            no_default_features: false,
            offline: true,
            clippy: false,
            fmt_check: false,
        };
        let report = run_check(&Limits::default(), &request).await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let moved = report
            .diagnostics
            .iter()
            .find(|d| d.code.as_deref() == Some("E0382"));
        let Some(moved) = moved else {
            panic!("missing E0382: {}", report.summary_text());
        };
        assert_eq!(moved.category, crate::diagnostics::Category::Ownership);
        assert_eq!(moved.rank, 1);
        assert!(report.summary.errors >= 1);
        let clones: Vec<_> = moved
            .suggested_fixes
            .iter()
            .filter(|fix| {
                fix.replacements
                    .iter()
                    .any(|replacement| replacement.snippet.contains("clone"))
            })
            .collect();
        assert!(
            !clones.is_empty(),
            "expected a clone suggestion from rustc: {}",
            report.summary_text()
        );
        assert!(
            clones.iter().all(|fix| !fix.safe),
            "clone on E0382 must not be applied automatically"
        );
    }
}
