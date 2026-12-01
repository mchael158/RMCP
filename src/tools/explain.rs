//! `rustc --explain` plus the local knowledge base, with an optional source excerpt.

use std::path::Path;

use rmcp::schemars;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::diagnostics::{ErrorKnowledge, explain_locally, normalize_code};
use crate::error::MrustError;
use crate::toolchain::{Limits, resolve_project, run_tool};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExplainParams {
    /// Compiler code: `E0382`, `e0382` or `0382`.
    pub code: String,
    /// Required when `file` is set, so the snippet cannot leave the workspace.
    pub project_path: Option<String>,
    /// Source file, relative to the workspace root or absolute inside it.
    pub file: Option<String>,
    /// 1-based line used as the center of the snippet.
    pub line: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct ExplainReport {
    pub code: String,
    pub knowledge: Option<ErrorKnowledge>,
    pub rustc_explain: Option<String>,
    pub rustc_error: Option<String>,
    pub snippet: Option<Snippet>,
}

#[derive(Debug, Serialize)]
pub struct Snippet {
    pub file: String,
    pub line: u32,
    pub text: String,
}

impl ExplainReport {
    pub fn summary_text(&self) -> String {
        let title = self
            .knowledge
            .as_ref()
            .map(|entry| entry.title)
            .unwrap_or("no local entry");
        let first = self
            .knowledge
            .as_ref()
            .and_then(|entry| entry.idiomatic_fixes.first().copied())
            .unwrap_or("Read rustc --explain and the span before editing.");
        format!("{code} — {title}. First step: {first}", code = self.code)
    }
}

pub async fn explain_error(
    limits: &Limits,
    params: ExplainParams,
) -> Result<ExplainReport, MrustError> {
    let code = normalize_code(&params.code).ok_or_else(|| MrustError::InvalidName {
        kind: "error code",
        value: params.code.clone(),
    })?;
    let knowledge = explain_locally(&code);
    let (rustc_explain, rustc_error) = rustc_explain(limits, &code).await;
    let snippet = match (&params.file, params.line, &params.project_path) {
        (Some(file), Some(line), Some(project)) => Some(read_snippet(project, file, line)?),
        (Some(_), _, None) => {
            return Err(MrustError::Message(
                "to read a snippet, pass project_path (the read stays inside the workspace)."
                    .into(),
            ));
        }
        _ => None,
    };
    Ok(ExplainReport {
        code,
        knowledge,
        rustc_explain,
        rustc_error,
        snippet,
    })
}

async fn rustc_explain(limits: &Limits, code: &str) -> (Option<String>, Option<String>) {
    let cwd = std::env::temp_dir();
    match run_tool(
        "rustc",
        &cwd,
        &[String::from("--explain"), code.to_string()],
        true,
        limits.explain_timeout,
        limits,
    )
    .await
    {
        Ok(output) if output.success => {
            let text = output.stdout.trim();
            let body = if text.is_empty() {
                output.stderr.trim()
            } else {
                text
            };
            (Some(truncate(body, 12_000)), None)
        }
        Ok(output) => (None, Some(truncate(output.stderr.trim(), 1_000))),
        Err(err) => (None, Some(err.to_string())),
    }
}

fn read_snippet(project_path: &str, file: &str, line: u32) -> Result<Snippet, MrustError> {
    let project = resolve_project(project_path)?;
    let path = crate::diagnostics::resolve_span_file(&project.root, project.manifest_dir(), file)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|source| MrustError::io(path.display().to_string(), source))?;
    let start = line.saturating_sub(8).max(1);
    let mut excerpt = String::new();
    for (index, source_line) in text.lines().enumerate() {
        let number = index as u32 + 1;
        if number < start {
            continue;
        }
        if number > line + 8 {
            break;
        }
        let marker = if number == line { '>' } else { ' ' };
        excerpt.push_str(&format!("{marker} {number:4} {source_line}\n"));
    }
    Ok(Snippet {
        file: display_rel(&project.root, &path),
        line,
        text: excerpt,
    })
}

fn display_rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let trimmed: String = value.chars().take(max).collect();
    format!("{trimmed}\n… (truncado)")
}
