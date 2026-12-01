//! Bounded loop: it only writes a `MachineApplicable` suggestion that does not introduce `unsafe`.
//! If a round does not reduce the error count, the file is restored from its snapshot.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rmcp::schemars;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::diagnostics::{
    Applicability, Diagnostic, Replacement, Severity, SuggestedFix, Summary, assess_fixes,
    resolve_span_file,
};
use crate::error::MrustError;
use crate::toolchain::DiagnosticCache;
use crate::toolchain::Limits;

use super::check::{CheckParams, CheckReport, CheckStatus, request_from_params, run_check};

const HARD_MAX_ITERS: u32 = 5;
const HARD_MAX_SECS: u64 = 300;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FixLoopParams {
    /// Path to Cargo.toml or to the package/workspace directory.
    pub project_path: String,
    pub package: Option<String>,
    /// Iterations of apply + recheck. Default 3, hard cap 5.
    pub max_iterations: Option<u32>,
    /// Wall clock budget for the whole loop. Default 120s, hard cap 300s.
    pub timeout_secs: Option<u64>,
    /// Plan the first safe diff and do not write.
    #[serde(default)]
    pub dry_run: bool,
    /// Permit a machine-applicable edit that contains the token `unsafe`.
    #[serde(default)]
    pub allow_unsafe: bool,
    /// When omitted, cargo runs offline.
    pub offline: Option<bool>,
    pub features: Option<Vec<String>>,
    #[serde(default)]
    pub no_default_features: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ClippyParams {
    pub project_path: String,
    pub package: Option<String>,
    pub offline: Option<bool>,
    pub features: Option<Vec<String>>,
    #[serde(default)]
    pub no_default_features: bool,
    /// Write only safe machine-applicable clippy/rustc fixes, then recheck once.
    #[serde(default)]
    pub apply_safe: bool,
    #[serde(default)]
    pub allow_unsafe: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileDiff {
    pub path: String,
    pub unified: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RejectedFix {
    pub code: Option<String>,
    pub message: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Iteration {
    pub index: u32,
    pub kept: bool,
    pub errors_before: usize,
    pub errors_after: usize,
    pub applied: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct FixReport {
    pub status: String,
    pub stop_reason: String,
    pub iterations_run: u32,
    pub max_iterations: u32,
    pub elapsed_ms: u64,
    pub dry_run: bool,
    pub diffs: Vec<FileDiff>,
    pub iterations: Vec<Iteration>,
    pub rejected: Vec<RejectedFix>,
    pub remaining: Vec<Diagnostic>,
    pub summary: Summary,
}

impl FixReport {
    pub fn summary_text(&self) -> String {
        format!(
            "fix-until-compiles: {} ({}). {} iteration(s), {} diff(s), {} error(s) left.",
            self.status,
            self.stop_reason,
            self.iterations_run,
            self.diffs.len(),
            self.summary.errors
        )
    }
}

#[derive(Debug, Serialize)]
pub struct ClippyReport {
    pub status: CheckStatus,
    pub apply_safe: bool,
    pub safe_fixes: usize,
    pub rejected: Vec<RejectedFix>,
    pub diffs: Vec<FileDiff>,
    pub diagnostics: Vec<Diagnostic>,
    pub summary: Summary,
}

impl ClippyReport {
    pub fn summary_text(&self) -> String {
        format!(
            "clippy: {:?}, {} safe fix(es), {} rejected, {} diff(s).",
            self.status,
            self.safe_fixes,
            self.rejected.len(),
            self.diffs.len()
        )
    }
}

pub async fn fix_until_compiles(
    cache: &Mutex<DiagnosticCache>,
    limits: &Limits,
    params: FixLoopParams,
) -> Result<FixReport, MrustError> {
    let max_iterations = params.max_iterations.unwrap_or(3).clamp(1, HARD_MAX_ITERS);
    let budget = Duration::from_secs(params.timeout_secs.unwrap_or(120).clamp(1, HARD_MAX_SECS));
    let started = Instant::now();
    let deadline = started + budget;
    let allow_unsafe = params.allow_unsafe;
    let request = request_from_params(&CheckParams {
        project_path: params.project_path,
        package: params.package,
        clippy: false,
        fmt_check: false,
        offline: params.offline,
        features: params.features,
        no_default_features: params.no_default_features,
        refresh: true,
    })?;

    let mut current = fresh_check(limits, &request, allow_unsafe, deadline).await?;
    if current.error_count() == 0 {
        return Ok(finish(
            Stop {
                status: "compiles",
                reason: "already compiled".into(),
                iterations_run: 0,
                dry_run: params.dry_run,
                diffs: Vec::new(),
                iterations: Vec::new(),
                rejected: Vec::new(),
            },
            max_iterations,
            started,
            current,
        ));
    }

    let mut diffs = Vec::new();
    let mut iterations = Vec::new();
    let mut stop_status = "still_failing";
    let mut stop_reason = "no safe fix".to_string();

    for index in 1..=max_iterations {
        if Instant::now() >= deadline {
            stop_status = "budget_exhausted";
            stop_reason = "timeout do loop".into();
            break;
        }
        let rejected = rejected_fixes(&current.diagnostics);
        let outcome =
            apply_safe_fixes(&request.project, &current.diagnostics, params.dry_run, true)?;
        if outcome.applied.is_empty() {
            let reason = if rejected.is_empty() {
                "the compiler offered no machine-applicable fix inside the workspace"
            } else {
                "no suggestion passed the filter (applicability, unsafe, path, span)"
            };
            return Ok(finish(
                Stop {
                    status: "no_safe_fix",
                    reason: reason.into(),
                    iterations_run: index - 1,
                    dry_run: params.dry_run,
                    diffs,
                    iterations,
                    rejected,
                },
                max_iterations,
                started,
                current,
            ));
        }
        if params.dry_run {
            let errors = current.error_count();
            return Ok(finish(
                Stop {
                    status: "dry_run",
                    reason: "no file was written".into(),
                    iterations_run: 1,
                    dry_run: true,
                    diffs: outcome.diffs,
                    iterations: vec![Iteration {
                        index: 1,
                        kept: false,
                        errors_before: errors,
                        errors_after: errors,
                        applied: outcome.applied,
                    }],
                    rejected,
                },
                max_iterations,
                started,
                current,
            ));
        }

        let before = current.error_count();
        let next = match fresh_check(limits, &request, allow_unsafe, deadline).await {
            Ok(report) => report,
            Err(MrustError::Timeout { .. }) => {
                restore(&outcome.snapshots)?;
                stop_status = "budget_exhausted";
                stop_reason = "timed out during recheck; the round was reverted".into();
                iterations.push(Iteration {
                    index,
                    kept: false,
                    errors_before: before,
                    errors_after: before,
                    applied: outcome.applied,
                });
                break;
            }
            Err(err) => {
                restore(&outcome.snapshots)?;
                return Err(err);
            }
        };
        let progressed = next.error_count() < before;
        if !progressed {
            restore(&outcome.snapshots)?;
            let reason = if next.error_count() > before {
                "the round increased the error count and was reverted"
            } else {
                "the round did not reduce the errors and was reverted"
            };
            iterations.push(Iteration {
                index,
                kept: false,
                errors_before: before,
                errors_after: next.error_count(),
                applied: outcome.applied,
            });
            stop_status = "reverted";
            stop_reason = reason.into();
            break;
        }

        diffs.extend(outcome.diffs);
        iterations.push(Iteration {
            index,
            kept: true,
            errors_before: before,
            errors_after: next.error_count(),
            applied: outcome.applied,
        });
        current = next;
        if current.error_count() == 0 {
            stop_status = "compiles";
            stop_reason = "cargo check reported no errors".into();
            break;
        }
        if index == max_iterations {
            stop_status = "budget_exhausted";
            stop_reason = format!("hit the cap of {max_iterations} iterations");
        }
    }

    if !diffs.is_empty() {
        let manifest = request.project.manifest.display().to_string();
        cache
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .invalidate_manifest(&manifest);
    }

    let rejected = rejected_fixes(&current.diagnostics);
    Ok(finish(
        Stop {
            status: stop_status,
            reason: stop_reason,
            iterations_run: iterations.len() as u32,
            dry_run: false,
            diffs,
            iterations,
            rejected,
        },
        max_iterations,
        started,
        current,
    ))
}

pub async fn clippy_suggest(
    cache: &Mutex<DiagnosticCache>,
    limits: &Limits,
    params: ClippyParams,
) -> Result<ClippyReport, MrustError> {
    let allow_unsafe = params.allow_unsafe;
    let apply = params.apply_safe;
    let mut request = request_from_params(&CheckParams {
        project_path: params.project_path,
        package: params.package,
        clippy: true,
        fmt_check: false,
        offline: params.offline,
        features: params.features,
        no_default_features: params.no_default_features,
        refresh: true,
    })?;
    let mut report = run_check(limits, &request).await?;
    assess_fixes(
        &mut report.diagnostics,
        &request.project.root,
        request.project.manifest_dir(),
        allow_unsafe,
    );
    let rejected = rejected_fixes(&report.diagnostics);
    let safe_fixes = report
        .diagnostics
        .iter()
        .flat_map(|diagnostic| &diagnostic.suggested_fixes)
        .filter(|fix| fix.safe)
        .count();
    let mut diffs = Vec::new();
    if apply && safe_fixes > 0 {
        let outcome = apply_safe_fixes(&request.project, &report.diagnostics, false, false)?;
        diffs = outcome.diffs;
        if !outcome.snapshots.is_empty() {
            request.clippy = true;
            let again = match run_check(limits, &request).await {
                Ok(report) => report,
                Err(err) => {
                    restore(&outcome.snapshots)?;
                    return Err(err);
                }
            };
            if again.error_count() > report.error_count() {
                restore(&outcome.snapshots)?;
                diffs.clear();
            } else {
                report = again;
                let manifest = request.project.manifest.display().to_string();
                cache
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .invalidate_manifest(&manifest);
            }
        }
    }
    Ok(ClippyReport {
        status: report.status,
        apply_safe: apply,
        safe_fixes,
        rejected,
        diffs,
        summary: report.summary,
        diagnostics: report.diagnostics,
    })
}

async fn fresh_check(
    limits: &Limits,
    request: &super::check::CheckRequest,
    allow_unsafe: bool,
    deadline: Instant,
) -> Result<CheckReport, MrustError> {
    if Instant::now() >= deadline {
        return Err(MrustError::Timeout {
            tool: "fix-until-compiles",
            secs: 0,
        });
    }
    let mut report = run_check(limits, request).await?;
    assess_fixes(
        &mut report.diagnostics,
        &request.project.root,
        request.project.manifest_dir(),
        allow_unsafe,
    );
    Ok(report)
}

struct Stop {
    status: &'static str,
    reason: String,
    iterations_run: u32,
    dry_run: bool,
    diffs: Vec<FileDiff>,
    iterations: Vec<Iteration>,
    rejected: Vec<RejectedFix>,
}

fn finish(stop: Stop, max_iterations: u32, started: Instant, current: CheckReport) -> FixReport {
    FixReport {
        status: stop.status.to_string(),
        stop_reason: stop.reason,
        iterations_run: stop.iterations_run,
        max_iterations,
        elapsed_ms: started.elapsed().as_millis() as u64,
        dry_run: stop.dry_run,
        diffs: stop.diffs,
        iterations: stop.iterations,
        rejected: stop.rejected,
        summary: current.summary,
        remaining: current.diagnostics,
    }
}

fn rejected_fixes(diagnostics: &[Diagnostic]) -> Vec<RejectedFix> {
    let mut rejected = Vec::new();
    for diagnostic in diagnostics.iter().filter(|d| d.severity.is_error()) {
        for fix in &diagnostic.suggested_fixes {
            if fix.safe {
                continue;
            }
            rejected.push(RejectedFix {
                code: diagnostic.code.clone(),
                message: fix.message.clone(),
                reason: fix
                    .reject_reason
                    .clone()
                    .unwrap_or_else(|| "not safe".into()),
            });
            if rejected.len() == 20 {
                return rejected;
            }
        }
    }
    rejected
}

struct Snapshot {
    path: PathBuf,
    bytes: Vec<u8>,
}

struct ApplyOutcome {
    diffs: Vec<FileDiff>,
    applied: Vec<String>,
    snapshots: Vec<Snapshot>,
}

struct Planned {
    path: PathBuf,
    relative: String,
    rank: usize,
    start: usize,
    end: usize,
    snippet: String,
    label: String,
}

fn apply_safe_fixes(
    project: &crate::toolchain::Project,
    diagnostics: &[Diagnostic],
    dry_run: bool,
    errors_only: bool,
) -> Result<ApplyOutcome, MrustError> {
    let mut groups = Vec::new();
    for diagnostic in diagnostics {
        if errors_only && !diagnostic.severity.is_error() {
            continue;
        }
        if !diagnostic.severity.is_error() && diagnostic.severity != Severity::Warning {
            continue;
        }
        for fix in diagnostic.suggested_fixes.iter().filter(|fix| fix.safe) {
            if let Some(group) = plan_fix(project, diagnostic, fix) {
                groups.push(group);
            }
        }
    }
    // Stable order: the most urgent diagnostic wins conflicts.
    groups.sort_by_key(|group| group.first().map(|item| item.rank).unwrap_or(usize::MAX));
    let planned = select_groups(groups);

    let mut by_file: Vec<(PathBuf, String, Vec<Planned>)> = Vec::new();
    for item in planned {
        if let Some(group) = by_file.iter_mut().find(|group| group.0 == item.path) {
            group.2.push(item);
        } else {
            by_file.push((item.path.clone(), item.relative.clone(), vec![item]));
        }
    }

    let mut diffs = Vec::new();
    let mut applied = Vec::new();
    let mut snapshots = Vec::new();
    for (path, relative, reps) in by_file {
        let original = std::fs::read(&path)
            .map_err(|source| MrustError::io(path.display().to_string(), source))?;
        if std::str::from_utf8(&original).is_err() {
            continue;
        }
        let updated = match apply_bytes(&original, &reps) {
            Some(updated) => updated,
            None => continue,
        };
        if updated == original {
            continue;
        }
        let Some(old) = std::str::from_utf8(&original).ok() else {
            continue;
        };
        let Some(new) = std::str::from_utf8(&updated).ok() else {
            continue;
        };
        let unified = diff::unified(&relative, old, new);
        if unified.is_empty() {
            continue;
        }
        if !dry_run {
            if let Err(source) = std::fs::write(&path, &updated) {
                restore(&snapshots)?;
                return Err(MrustError::io(path.display().to_string(), source));
            }
            snapshots.push(Snapshot {
                path: path.clone(),
                bytes: original,
            });
        }
        for rep in &reps {
            applied.push(rep.label.clone());
        }
        diffs.push(FileDiff {
            path: relative,
            unified,
        });
    }
    Ok(ApplyOutcome {
        diffs,
        applied,
        snapshots,
    })
}

/// A suggestion is atomic: if one span cannot be planned, none of them are kept.
fn plan_fix(
    project: &crate::toolchain::Project,
    diagnostic: &Diagnostic,
    fix: &SuggestedFix,
) -> Option<Vec<Planned>> {
    if fix.applicability != Applicability::MachineApplicable || fix.replacements.is_empty() {
        return None;
    }
    fix.replacements
        .iter()
        .map(|replacement| plan_one(project, diagnostic, replacement))
        .collect()
}

fn plan_one(
    project: &crate::toolchain::Project,
    diagnostic: &Diagnostic,
    replacement: &Replacement,
) -> Option<Planned> {
    let path = resolve_span_file(&project.root, project.manifest_dir(), &replacement.file).ok()?;
    let start = replacement.byte_start? as usize;
    let end = replacement.byte_end? as usize;
    if start > end {
        return None;
    }
    let label = format!(
        "{} {} ({}:{})",
        diagnostic.code.as_deref().unwrap_or("-"),
        fix_preview(&replacement.snippet),
        replacement.line_start,
        replacement.column_start
    );
    let relative = path
        .strip_prefix(&project.root)
        .unwrap_or(path.as_path())
        .to_string_lossy()
        .replace('\\', "/");
    Some(Planned {
        path,
        relative,
        rank: diagnostic.rank,
        start,
        end,
        snippet: replacement.snippet.clone(),
        label,
    })
}

fn fix_preview(snippet: &str) -> String {
    let flat: String = snippet.chars().take(80).collect();
    flat.replace('\n', " ")
}

/// Accepts whole suggestions, in the given order. A span identical to one already
/// accepted (rustc repeats `mut ` for every assignment to the same variable) is
/// dropped without rejecting the suggestion; any other conflict drops the whole suggestion.
fn select_groups(groups: Vec<Vec<Planned>>) -> Vec<Planned> {
    let mut kept: Vec<Planned> = Vec::new();
    for group in groups {
        let mut fresh: Vec<Planned> = Vec::new();
        let mut conflict = false;
        for item in group {
            if kept
                .iter()
                .chain(&fresh)
                .any(|other| same_edit(other, &item))
            {
                continue;
            }
            if kept
                .iter()
                .chain(&fresh)
                .any(|other| conflicts(other, &item))
            {
                conflict = true;
                break;
            }
            fresh.push(item);
        }
        if !conflict {
            kept.extend(fresh);
        }
    }
    kept
}

fn same_edit(left: &Planned, right: &Planned) -> bool {
    left.path == right.path
        && left.start == right.start
        && left.end == right.end
        && left.snippet == right.snippet
}

/// An insertion (start == end) conflicts with any span it touches, including the edges:
/// the final order would be ambiguous. Non-empty spans conflict only when they overlap.
fn conflicts(left: &Planned, right: &Planned) -> bool {
    if left.path != right.path {
        return false;
    }
    if left.start == left.end || right.start == right.end {
        left.start <= right.end && right.start <= left.end
    } else {
        left.start < right.end && right.start < left.end
    }
}

fn apply_bytes(original: &[u8], reps: &[Planned]) -> Option<Vec<u8>> {
    let mut ordered: Vec<&Planned> = reps.iter().collect();
    ordered.sort_by_key(|rep| std::cmp::Reverse(rep.start));
    let mut bytes = original.to_vec();
    for rep in ordered {
        if rep.end > bytes.len() || rep.start > rep.end {
            return None;
        }
        let snippet = rep.snippet.as_bytes();
        if rep.end - rep.start > 2_000 && snippet.is_empty() {
            return None;
        }
        if snippet.len() > 8 * 1024 {
            return None;
        }
        bytes.splice(rep.start..rep.end, snippet.iter().copied());
    }
    Some(bytes)
}

fn restore(snapshots: &[Snapshot]) -> Result<(), MrustError> {
    for snapshot in snapshots.iter().rev() {
        std::fs::write(&snapshot.path, &snapshot.bytes)
            .map_err(|source| MrustError::io(snapshot.path.display().to_string(), source))?;
    }
    Ok(())
}

mod diff {
    pub fn unified(path: &str, old: &str, new: &str) -> String {
        if old == new {
            return String::new();
        }
        let old_lines: Vec<&str> = old.lines().collect();
        let new_lines: Vec<&str> = new.lines().collect();
        if old_lines.len().saturating_mul(new_lines.len()) > 1_500 * 1_500 {
            return format!(
                "--- a/{path}\n+++ b/{path}\n@@ diff omitido ({} -> {} linhas) @@\n",
                old_lines.len(),
                new_lines.len()
            );
        }
        let script = script(&old_lines, &new_lines);
        format_unified(path, &script)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Keep,
        Del,
        Ins,
    }

    struct Row<'a> {
        kind: Kind,
        text: &'a str,
    }

    fn script<'a>(old: &'a [&'a str], new: &'a [&'a str]) -> Vec<Row<'a>> {
        let n = old.len();
        let m = new.len();
        let mut dp = vec![vec![0_u32; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i][j] = if old[i] == new[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let mut rows = Vec::new();
        let mut i = 0;
        let mut j = 0;
        while i < n && j < m {
            if old[i] == new[j] {
                rows.push(Row {
                    kind: Kind::Keep,
                    text: old[i],
                });
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                rows.push(Row {
                    kind: Kind::Del,
                    text: old[i],
                });
                i += 1;
            } else {
                rows.push(Row {
                    kind: Kind::Ins,
                    text: new[j],
                });
                j += 1;
            }
        }
        while i < n {
            rows.push(Row {
                kind: Kind::Del,
                text: old[i],
            });
            i += 1;
        }
        while j < m {
            rows.push(Row {
                kind: Kind::Ins,
                text: new[j],
            });
            j += 1;
        }
        rows
    }

    fn format_unified(path: &str, rows: &[Row<'_>]) -> String {
        let mut changed = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            if row.kind != Kind::Keep {
                changed.push(index);
            }
        }
        if changed.is_empty() {
            return String::new();
        }
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for index in changed {
            let start = index.saturating_sub(3);
            let end = (index + 4).min(rows.len());
            if let Some(last) = ranges.last_mut() {
                if start <= last.1 {
                    last.1 = end;
                    continue;
                }
            }
            ranges.push((start, end));
        }
        let mut out = format!("--- a/{path}\n+++ b/{path}\n");
        for (start, end) in ranges {
            let slice = &rows[start..end];
            let old_start = rows[..start]
                .iter()
                .filter(|row| row.kind != Kind::Ins)
                .count()
                + 1;
            let new_start = rows[..start]
                .iter()
                .filter(|row| row.kind != Kind::Del)
                .count()
                + 1;
            let old_len = slice.iter().filter(|row| row.kind != Kind::Ins).count();
            let new_len = slice.iter().filter(|row| row.kind != Kind::Del).count();
            out.push_str(&format!(
                "@@ -{old_start},{old_len} +{new_start},{new_len} @@\n"
            ));
            for row in slice {
                let sign = match row.kind {
                    Kind::Keep => ' ',
                    Kind::Del => '-',
                    Kind::Ins => '+',
                };
                out.push(sign);
                out.push_str(row.text);
                out.push('\n');
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::{Applicability, DiagnosticSource, Span, SuggestedFix};
    use crate::toolchain::resolve_project;

    fn diagnostic(
        file: &str,
        snippet: &str,
        applicability: Applicability,
        start: u32,
        end: u32,
    ) -> Diagnostic {
        Diagnostic {
            rank: 1,
            severity: Severity::Error,
            category: crate::diagnostics::Category::Type,
            source: DiagnosticSource::Rustc,
            message: "mismatched types".into(),
            code: Some("E0308".into()),
            primary_span: Some(Span {
                file: file.into(),
                byte_start: Some(start),
                byte_end: Some(end),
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
            suggested_fixes: vec![SuggestedFix {
                message: "aplicar".into(),
                applicability,
                safe: false,
                reject_reason: None,
                replacements: vec![Replacement {
                    file: file.into(),
                    byte_start: Some(start),
                    byte_end: Some(end),
                    line_start: 1,
                    line_end: 1,
                    column_start: 1,
                    column_end: 1,
                    snippet: snippet.into(),
                    applicability,
                }],
            }],
            rendered: None,
        }
    }

    #[test]
    fn applies_machine_fix_and_rejects_unsafe_and_escape() {
        let dir = std::env::temp_dir().join(format!("mrust-fix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"fixfix\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let source = dir.join("src").join("main.rs");
        std::fs::write(&source, "abcdef\n").unwrap();
        let project = resolve_project(&dir.to_string_lossy()).unwrap();
        let file = source.display().to_string();

        let mut safe = diagnostic(&file, "XYZ", Applicability::MachineApplicable, 0, 3);
        assess_fixes(
            std::slice::from_mut(&mut safe),
            &project.root,
            project.manifest_dir(),
            false,
        );
        assert!(safe.suggested_fixes[0].safe);
        let outcome = apply_safe_fixes(&project, std::slice::from_ref(&safe), false, true).unwrap();
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "XYZdef\n");
        assert!(outcome.diffs[0].unified.contains("-abc"));
        assert!(outcome.diffs[0].unified.contains("+XYZ"));

        let mut unsafe_fix = diagnostic(
            &file,
            " unsafe { 1 }",
            Applicability::MachineApplicable,
            0,
            3,
        );
        assess_fixes(
            std::slice::from_mut(&mut unsafe_fix),
            &project.root,
            project.manifest_dir(),
            false,
        );
        assert!(!unsafe_fix.suggested_fixes[0].safe);
        assert!(
            unsafe_fix.suggested_fixes[0]
                .reject_reason
                .as_deref()
                .unwrap()
                .contains("unsafe")
        );

        let outside = std::env::temp_dir().join(format!("mrust-outside-{}.rs", std::process::id()));
        std::fs::write(&outside, "zzzz\n").unwrap();
        let mut escaped = diagnostic(
            &outside.display().to_string(),
            "nope",
            Applicability::MachineApplicable,
            0,
            1,
        );
        assess_fixes(
            std::slice::from_mut(&mut escaped),
            &project.root,
            project.manifest_dir(),
            false,
        );
        assert!(!escaped.suggested_fixes[0].safe);

        let mut maybe = diagnostic(&file, "nope", Applicability::MaybeIncorrect, 0, 3);
        assess_fixes(
            std::slice::from_mut(&mut maybe),
            &project.root,
            project.manifest_dir(),
            false,
        );
        assert!(!maybe.suggested_fixes[0].safe);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&outside);
    }

    fn planned(rank: usize, start: usize, end: usize, snippet: &str) -> Planned {
        Planned {
            path: PathBuf::from("src/lib.rs"),
            relative: "src/lib.rs".into(),
            rank,
            start,
            end,
            snippet: snippet.into(),
            label: format!("{rank}"),
        }
    }

    #[test]
    fn identical_insertions_from_two_errors_apply_once() {
        // `let x = 1; x = 2; x = 3;` produces two E0384s, both inserting `mut ` at 4..4.
        let groups = vec![
            vec![planned(1, 4, 4, "mut ")],
            vec![planned(2, 4, 4, "mut ")],
        ];
        let kept = select_groups(groups);
        assert_eq!(kept.len(), 1);
        let bytes = apply_bytes(b"let x = 1;", &kept).unwrap();
        assert_eq!(bytes, b"let mut x = 1;");
    }

    #[test]
    fn conflicting_fix_is_dropped_whole() {
        let groups = vec![
            vec![planned(1, 0, 3, "AAA")],
            // The second suggestion has one free span and one that collides: none of it is kept.
            vec![planned(2, 6, 7, "Z"), planned(2, 3, 3, "ins")],
        ];
        let kept = select_groups(groups);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].snippet, "AAA");
    }

    #[tokio::test]
    async fn real_loop_adds_mut_once_for_double_reassignment() {
        let dir = std::env::temp_dir().join(format!(
            "mrust-loop-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"mrust_loop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let lib = dir.join("src").join("lib.rs");
        std::fs::write(
            &lib,
            "pub fn f() -> i32 {\n    let x = 1;\n    x = 2;\n    x = 3;\n    x\n}\n",
        )
        .unwrap();

        let report = fix_until_compiles(
            &Mutex::new(crate::toolchain::DiagnosticCache::default()),
            &Limits::default(),
            FixLoopParams {
                project_path: dir.to_string_lossy().into_owned(),
                package: None,
                max_iterations: None,
                timeout_secs: None,
                dry_run: false,
                allow_unsafe: false,
                offline: None,
                features: None,
                no_default_features: false,
            },
        )
        .await
        .unwrap();
        let source = std::fs::read_to_string(&lib).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(report.status, "compiles", "{}", report.summary_text());
        assert!(source.contains("let mut x = 1;"), "{source}");
        assert!(!source.contains("mut mut"), "{source}");
    }

    #[test]
    fn diff_marks_the_changed_line() {
        let diff = diff::unified("src/main.rs", "a\nb\nc\n", "a\nB\nc\n");
        assert!(diff.contains("-b\n"), "{diff}");
        assert!(diff.contains("+B\n"), "{diff}");
        assert!(diff.contains("@@ "));
    }
}
