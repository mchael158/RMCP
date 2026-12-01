//! Classification and order: ownership > lifetime > type > unresolved name > other > style.

use serde::{Deserialize, Serialize};

use super::{Diagnostic, DiagnosticSource, Severity};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Ownership,
    Lifetime,
    Type,
    Unresolved,
    Other,
    Style,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ownership => "ownership",
            Self::Lifetime => "lifetime",
            Self::Type => "type",
            Self::Unresolved => "unresolved",
            Self::Other => "other",
            Self::Style => "style",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Ownership => 0,
            Self::Lifetime => 1,
            Self::Type => 2,
            Self::Unresolved => 3,
            Self::Other => 4,
            Self::Style => 5,
        }
    }
}

pub fn classify(code: Option<&str>, message: &str, source: DiagnosticSource) -> Category {
    if source == DiagnosticSource::Rustfmt || source == DiagnosticSource::Clippy {
        return Category::Style;
    }
    if let Some(code) = code {
        if let Some(category) = by_code(code) {
            return category;
        }
        if code.starts_with("clippy::") {
            return Category::Style;
        }
    }
    by_message(message)
}

fn by_code(code: &str) -> Option<Category> {
    Some(match code {
        "E0381" | "E0382" | "E0383" | "E0384" | "E0499" | "E0500" | "E0501" | "E0502" | "E0503"
        | "E0504" | "E0505" | "E0506" | "E0507" | "E0508" | "E0509" | "E0594" | "E0596" => {
            Category::Ownership
        }
        "E0106" | "E0261" | "E0309" | "E0310" | "E0311" | "E0312" | "E0491" | "E0495" | "E0515"
        | "E0597" | "E0621" | "E0623" | "E0700" | "E0713" | "E0716" | "E0726" => Category::Lifetime,
        "E0271" | "E0277" | "E0282" | "E0283" | "E0284" | "E0308" | "E0368" | "E0369" | "E0631" => {
            Category::Type
        }
        "E0061" | "E0063" | "E0412" | "E0422" | "E0425" | "E0432" | "E0433" | "E0531" | "E0583"
        | "E0599" | "E0603" | "E0609" | "E0610" => Category::Unresolved,
        _ => return None,
    })
}

fn by_message(message: &str) -> Category {
    let lower = message.to_ascii_lowercase();
    if contains_any(
        &lower,
        &[
            "use of moved value",
            "cannot move",
            "value moved",
            "borrow of moved",
            "cannot borrow",
            "borrowed as",
            "mutable borrow",
            "does not implement `copy`",
        ],
    ) {
        return Category::Ownership;
    }
    if contains_any(
        &lower,
        &[
            "does not live long enough",
            "lifetime",
            "explicit lifetime",
            "temporary value",
        ],
    ) {
        return Category::Lifetime;
    }
    if contains_any(
        &lower,
        &[
            "mismatched types",
            "expected ",
            "trait bound",
            "type annotations needed",
        ],
    ) {
        return Category::Type;
    }
    if contains_any(
        &lower,
        &[
            "cannot find",
            "unresolved import",
            "not found in",
            "no method named",
        ],
    ) {
        return Category::Unresolved;
    }
    Category::Other
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles
        .iter()
        .any(|needle| haystack.contains(&needle.to_ascii_lowercase()))
}

/// Compile errors before warnings. Within the same severity, ownership comes first.
pub fn prioritize(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(|left, right| {
        severity_rank(left.severity)
            .cmp(&severity_rank(right.severity))
            .then(left.category.rank().cmp(&right.category.rank()))
            .then(left.file().unwrap_or("").cmp(right.file().unwrap_or("")))
            .then(left.line().cmp(&right.line()))
            .then(left.message.cmp(&right.message))
    });
    for (index, diagnostic) in diagnostics.iter_mut().enumerate() {
        diagnostic.rank = index + 1;
    }
}

fn severity_rank(severity: Severity) -> u8 {
    if severity.is_error() {
        0
    } else if severity == Severity::Warning {
        1
    } else {
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::{Diagnostic, DiagnosticSource, Severity};

    fn diag(category: Category, severity: Severity, message: &str) -> Diagnostic {
        Diagnostic {
            rank: 0,
            severity,
            category,
            source: DiagnosticSource::Rustc,
            message: message.into(),
            code: None,
            primary_span: None,
            related_spans: Vec::new(),
            notes: Vec::new(),
            suggested_fixes: Vec::new(),
            rendered: None,
        }
    }

    #[test]
    fn ownership_errors_sort_before_lifetimes_types_and_style() {
        let mut diagnostics = vec![
            diag(Category::Style, Severity::Warning, "style"),
            diag(Category::Type, Severity::Error, "type"),
            diag(Category::Ownership, Severity::Error, "own"),
            diag(Category::Lifetime, Severity::Error, "life"),
        ];
        prioritize(&mut diagnostics);
        let order: Vec<_> = diagnostics.iter().map(|d| d.category).collect();
        assert_eq!(
            order,
            vec![
                Category::Ownership,
                Category::Lifetime,
                Category::Type,
                Category::Style
            ]
        );
        assert_eq!(diagnostics[0].rank, 1);
    }

    #[test]
    fn known_codes_map_to_the_borrow_checker_before_style() {
        assert_eq!(
            classify(Some("E0382"), "", DiagnosticSource::Rustc),
            Category::Ownership
        );
        assert_eq!(
            classify(Some("E0597"), "", DiagnosticSource::Rustc),
            Category::Lifetime
        );
        assert_eq!(
            classify(Some("E0308"), "", DiagnosticSource::Rustc),
            Category::Type
        );
        assert_eq!(
            classify(
                Some("clippy::needless_borrow"),
                "",
                DiagnosticSource::Clippy
            ),
            Category::Style
        );
        assert_eq!(
            classify(
                None,
                "cannot borrow `s` as mutable",
                DiagnosticSource::Rustc
            ),
            Category::Ownership
        );
    }
}
