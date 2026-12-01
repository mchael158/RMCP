//! Diagnostic model and safety checks for compiler suggestions.

mod explainer;
mod parser;
mod prioritizer;

pub use explainer::{ErrorKnowledge, explain_locally, normalize_code};
pub use parser::parse_cargo_json;
pub use prioritizer::{Category, prioritize};

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::MrustError;

/// Where the message came from. Clippy reuses rustc JSON; a `clippy::` code tells them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSource {
    Rustc,
    Clippy,
    Rustfmt,
    Cargo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Failure,
    Ice,
    Note,
    Help,
}

impl Severity {
    pub fn parse(level: &str) -> Self {
        match level {
            "error" => Self::Error,
            "warning" => Self::Warning,
            "failure" => Self::Failure,
            "ice" => Self::Ice,
            "help" => Self::Help,
            _ => Self::Note,
        }
    }

    pub fn is_error(self) -> bool {
        matches!(self, Self::Error | Self::Failure | Self::Ice)
    }
}

/// Applicability as rustc emits it. Only `MachineApplicable` enters the fix loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Applicability {
    MachineApplicable,
    MaybeIncorrect,
    HasPlaceholders,
    Unspecified,
}

impl Applicability {
    pub fn parse(value: &str) -> Self {
        match value {
            "MachineApplicable" => Self::MachineApplicable,
            "MaybeIncorrect" => Self::MaybeIncorrect,
            "HasPlaceholders" => Self::HasPlaceholders,
            _ => Self::Unspecified,
        }
    }

    /// The least safe value wins when one suggestion has several spans.
    pub fn least_safe(self, other: Self) -> Self {
        if self == Self::MachineApplicable {
            other
        } else if other == Self::MachineApplicable {
            self
        } else {
            self.max(other)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub file: String,
    pub byte_start: Option<u32>,
    pub byte_end: Option<u32>,
    pub line_start: u32,
    pub line_end: u32,
    pub column_start: u32,
    pub column_end: u32,
    pub label: Option<String>,
    pub text: Option<String>,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replacement {
    pub file: String,
    pub byte_start: Option<u32>,
    pub byte_end: Option<u32>,
    pub line_start: u32,
    pub line_end: u32,
    pub column_start: u32,
    pub column_end: u32,
    pub snippet: String,
    pub applicability: Applicability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedFix {
    pub message: String,
    pub applicability: Applicability,
    /// `true` only when every span is machine-applicable, stays inside the workspace,
    /// does not introduce `unsafe` (unless the request allows it), and has byte offsets.
    pub safe: bool,
    pub reject_reason: Option<String>,
    pub replacements: Vec<Replacement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// 1 is the most urgent, after [`prioritize`].
    pub rank: usize,
    pub severity: Severity,
    pub category: Category,
    pub source: DiagnosticSource,
    pub message: String,
    pub code: Option<String>,
    pub primary_span: Option<Span>,
    pub related_spans: Vec<Span>,
    pub notes: Vec<String>,
    pub suggested_fixes: Vec<SuggestedFix>,
    pub rendered: Option<String>,
}

impl Diagnostic {
    pub fn file(&self) -> Option<&str> {
        self.primary_span.as_ref().map(|span| span.file.as_str())
    }

    pub fn line(&self) -> u32 {
        self.primary_span
            .as_ref()
            .map(|span| span.line_start)
            .unwrap_or(0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub errors: usize,
    pub warnings: usize,
    pub by_category: std::collections::BTreeMap<String, usize>,
    pub returned: usize,
    pub omitted: usize,
}

impl Summary {
    pub fn from_diagnostics(all: &[Diagnostic], returned: usize, omitted: usize) -> Self {
        let mut by_category = std::collections::BTreeMap::new();
        for diagnostic in all {
            *by_category
                .entry(diagnostic.category.as_str().to_string())
                .or_insert(0) += 1;
        }
        Self {
            errors: all.iter().filter(|d| d.severity.is_error()).count(),
            warnings: all
                .iter()
                .filter(|d| d.severity == Severity::Warning)
                .count(),
            by_category,
            returned,
            omitted,
        }
    }
}

/// Response cap. Errors stay; trimming starts at the warnings at the end of the sorted list.
pub fn trim_diagnostics(
    mut diagnostics: Vec<Diagnostic>,
    limit: usize,
) -> (Vec<Diagnostic>, usize) {
    if diagnostics.len() <= limit {
        return (diagnostics, 0);
    }
    let omitted = diagnostics.len() - limit;
    diagnostics.truncate(limit);
    for (index, diagnostic) in diagnostics.iter_mut().enumerate() {
        diagnostic.rank = index + 1;
    }
    (diagnostics, omitted)
}

/// Recomputes `safe` against the real workspace root. The parser only sees the text.
pub fn assess_fixes(
    diagnostics: &mut [Diagnostic],
    root: &Path,
    manifest_dir: &Path,
    allow_unsafe: bool,
) {
    for diagnostic in diagnostics {
        for fix in &mut diagnostic.suggested_fixes {
            match rejection_reason(fix, root, manifest_dir, allow_unsafe, diagnostic.category) {
                Some(reason) => {
                    fix.safe = false;
                    fix.reject_reason = Some(reason);
                }
                None => {
                    fix.safe = true;
                    fix.reject_reason = None;
                }
            }
        }
    }
}

fn rejection_reason(
    fix: &SuggestedFix,
    root: &Path,
    manifest_dir: &Path,
    allow_unsafe: bool,
    category: Category,
) -> Option<String> {
    if fix.applicability != Applicability::MachineApplicable {
        return Some(format!(
            "applicability {:?}: the compiler did not mark this as safe to apply alone",
            fix.applicability
        ));
    }
    if fix.replacements.is_empty() {
        return Some("suggestion has no applicable span".into());
    }
    for replacement in &fix.replacements {
        if !allow_unsafe && contains_unsafe(&replacement.snippet) {
            return Some("the span introduces `unsafe`".into());
        }
        if is_clone_escape(&replacement.snippet)
            && matches!(category, Category::Ownership | Category::Lifetime)
        {
            return Some(
                "automatic clone is skipped on ownership or lifetime errors; restructure the borrow first"
                    .into(),
            );
        }
        if replacement.snippet.len() > 8 * 1024 {
            return Some("replacement is larger than 8 KiB".into());
        }
        let (start, end) = match (replacement.byte_start, replacement.byte_end) {
            (Some(start), Some(end)) if start <= end => (start, end),
            _ => {
                return Some("span has no byte offsets; it cannot be applied safely".into());
            }
        };
        if replacement.snippet.is_empty() && end - start > 2_000 {
            return Some("deletion is too large to apply automatically".into());
        }
        if !is_user_source(&replacement.file) {
            return Some(format!("file is not user source: {}", replacement.file));
        }
        if resolve_span_file(root, manifest_dir, &replacement.file).is_err() {
            return Some(format!(
                "file is outside the workspace or does not exist: {}",
                replacement.file
            ));
        }
    }
    None
}

pub fn contains_unsafe(snippet: &str) -> bool {
    snippet
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .any(|token| token == "unsafe")
}

/// `.clone()` / `clone()` used to escape the borrow checker. Does not match the `Clone` trait or iterator `cloned`.
pub fn is_clone_escape(snippet: &str) -> bool {
    let compact: String = snippet.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.contains(".clone()") || compact.contains("::clone(") || compact == "clone()"
}

pub fn is_user_source(file: &str) -> bool {
    if file.is_empty() || file == "<anon>" || file.starts_with('<') {
        return false;
    }
    let normalized = file.replace('\\', "/");
    if normalized.starts_with("/rustc/") || normalized.contains("/rustlib/") {
        return false;
    }
    if normalized.split('/').any(|part| part == "target") {
        return false;
    }
    matches!(
        Path::new(file).extension().and_then(|ext| ext.to_str()),
        Some("rs" | "toml")
    )
}

/// Resolves `file` (absolute, or relative to the root) and requires it to stay inside `root`.
pub fn resolve_inside(root: &Path, file: &str) -> Result<PathBuf, MrustError> {
    let root = canonicalize_dir(root)?;
    let candidate = Path::new(file);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let canon = crate::toolchain::canonical(&joined)
        .map_err(|source| MrustError::io(joined.display().to_string(), source))?;
    if !canon.starts_with(&root) {
        return Err(MrustError::PathEscape(canon.display().to_string()));
    }
    Ok(canon)
}

pub fn canonicalize_dir(path: &Path) -> Result<PathBuf, MrustError> {
    crate::toolchain::canonical(path)
        .map_err(|source| MrustError::io(path.display().to_string(), source))
}

/// Tries the workspace root and the manifest directory. Cargo emits both shapes.
pub fn resolve_span_file(
    root: &Path,
    manifest_dir: &Path,
    file: &str,
) -> Result<PathBuf, MrustError> {
    let path = Path::new(file);
    let candidates = if path.is_absolute() {
        vec![path.to_path_buf()]
    } else {
        vec![root.join(path), manifest_dir.join(path)]
    };
    let mut last_err = MrustError::PathEscape(file.to_string());
    for candidate in candidates {
        match resolve_inside(root, &candidate.to_string_lossy()) {
            Ok(found) => return Ok(found),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_token_does_not_match_unsafe_cell() {
        assert!(contains_unsafe("let x = unsafe { *p };"));
        assert!(!contains_unsafe("use std::cell::UnsafeCell;"));
        assert!(!contains_unsafe("let unsafely = 1;"));
    }

    #[test]
    fn clone_escape_is_the_call_not_the_trait() {
        assert!(is_clone_escape(".clone()"));
        assert!(is_clone_escape("s.clone()"));
        assert!(!is_clone_escape("#[derive(Clone)]"));
        assert!(!is_clone_escape(".cloned()"));
    }

    #[test]
    fn target_and_rustlib_are_not_user_source() {
        assert!(!is_user_source("target/debug/build/foo.rs"));
        assert!(!is_user_source("/rustc/abc/library/core/src/lib.rs"));
        assert!(is_user_source("src/main.rs"));
    }
}
