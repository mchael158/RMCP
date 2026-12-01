//! Turns `cargo --message-format=json` into a [`Diagnostic`].
//!
//! Applicable suggestions usually live on child spans (`help:`), not on the
//! primary message. The parser folds those children into the top-level diagnostic.

use serde::Deserialize;

use super::{
    Applicability, Diagnostic, DiagnosticSource, Replacement, Severity, Span, SuggestedFix,
    prioritizer::{classify, prioritize},
};

#[derive(Debug, Deserialize)]
struct CargoEnvelope {
    reason: String,
    message: Option<RustcMessage>,
}

#[derive(Debug, Deserialize)]
struct RustcMessage {
    #[serde(default)]
    message: String,
    code: Option<ErrorCode>,
    #[serde(default)]
    level: String,
    #[serde(default)]
    spans: Vec<RustcSpan>,
    #[serde(default)]
    children: Vec<RustcMessage>,
    rendered: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ErrorCode {
    code: String,
}

#[derive(Debug, Deserialize)]
struct RustcSpan {
    #[serde(default)]
    file_name: String,
    byte_start: Option<u32>,
    byte_end: Option<u32>,
    #[serde(default)]
    line_start: u32,
    #[serde(default)]
    line_end: u32,
    #[serde(default)]
    column_start: u32,
    #[serde(default)]
    column_end: u32,
    #[serde(default)]
    is_primary: bool,
    #[serde(default)]
    text: Vec<SpanText>,
    label: Option<String>,
    suggested_replacement: Option<String>,
    suggestion_applicability: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SpanText {
    text: String,
}

struct Builder {
    primary: Option<Span>,
    related: Vec<Span>,
    notes: Vec<String>,
    fixes: Vec<SuggestedFix>,
}

/// Parses cargo stdout. Lines that are not `compiler-message` JSON are ignored.
pub fn parse_cargo_json(stdout: &str, source: DiagnosticSource) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(envelope) = serde_json::from_str::<CargoEnvelope>(line) else {
            continue;
        };
        if envelope.reason != "compiler-message" {
            continue;
        }
        let Some(message) = envelope.message else {
            continue;
        };
        if let Some(diagnostic) = from_message(message, source) {
            diagnostics.push(diagnostic);
        }
    }
    dedup(&mut diagnostics);
    prioritize(&mut diagnostics);
    diagnostics
}

/// Cargo repeats the same message when one file is built for more than one target
/// (lib plus its unit test, several bins). Without this, the error count doubles.
fn dedup(diagnostics: &mut Vec<Diagnostic>) {
    let mut seen = std::collections::HashSet::new();
    diagnostics.retain(|diagnostic| {
        let span = diagnostic.primary_span.as_ref();
        seen.insert((
            diagnostic.severity,
            diagnostic.code.clone(),
            diagnostic.message.clone(),
            span.map(|span| span.file.clone()),
            span.map(|span| {
                (
                    span.byte_start,
                    span.byte_end,
                    span.line_start,
                    span.column_start,
                )
            }),
        ))
    });
}

fn from_message(message: RustcMessage, mut source: DiagnosticSource) -> Option<Diagnostic> {
    let severity = Severity::parse(&message.level);
    if matches!(severity, Severity::Note | Severity::Help) {
        return None;
    }
    let code = message.code.as_ref().map(|code| code.code.clone());
    if code
        .as_deref()
        .is_some_and(|code| code.starts_with("clippy::"))
    {
        source = DiagnosticSource::Clippy;
    }
    let mut builder = Builder {
        primary: None,
        related: Vec::new(),
        notes: Vec::new(),
        fixes: Vec::new(),
    };
    absorb(&message, &message.message, &mut builder, true);
    let category = classify(code.as_deref(), &message.message, source);
    Some(Diagnostic {
        rank: 0,
        severity,
        category,
        source,
        message: message.message,
        code,
        primary_span: builder.primary,
        related_spans: builder.related,
        notes: builder.notes,
        suggested_fixes: builder.fixes,
        rendered: message.rendered.map(|rendered| truncate(&rendered, 2_000)),
    })
}

fn absorb(message: &RustcMessage, fix_message: &str, builder: &mut Builder, top: bool) {
    let label = if message.message.is_empty() {
        fix_message
    } else {
        message.message.as_str()
    };
    let mut replacements = Vec::new();
    for span in &message.spans {
        if let Some(snippet) = &span.suggested_replacement {
            replacements.push(to_replacement(span, snippet));
            continue;
        }
        let parsed = to_span(span);
        if top && span.is_primary && builder.primary.is_none() {
            builder.primary = Some(parsed);
        } else if builder.related.len() < 8 {
            builder.related.push(parsed);
        }
    }
    if top && builder.primary.is_none() {
        if let Some(span) = message
            .spans
            .iter()
            .find(|span| span.suggested_replacement.is_none())
        {
            builder.primary = Some(to_span(span));
        }
    }
    if !replacements.is_empty() && builder.fixes.len() < 6 {
        let applicability = replacements
            .iter()
            .map(|replacement| replacement.applicability)
            .reduce(Applicability::least_safe)
            .unwrap_or(Applicability::Unspecified);
        builder.fixes.push(SuggestedFix {
            message: truncate(label, 500),
            applicability,
            safe: false,
            reject_reason: None,
            replacements,
        });
    }
    if !top && !message.message.is_empty() && builder.notes.len() < 12 {
        builder.notes.push(truncate(&message.message, 500));
    }
    for child in &message.children {
        absorb(child, label, builder, false);
    }
}

fn to_span(span: &RustcSpan) -> Span {
    Span {
        file: span.file_name.clone(),
        byte_start: span.byte_start,
        byte_end: span.byte_end,
        line_start: span.line_start,
        line_end: span.line_end,
        column_start: span.column_start,
        column_end: span.column_end,
        label: span.label.clone().map(|label| truncate(&label, 240)),
        text: span
            .text
            .first()
            .map(|text| truncate(text.text.trim_end(), 240)),
        is_primary: span.is_primary,
    }
}

fn to_replacement(span: &RustcSpan, snippet: &str) -> Replacement {
    Replacement {
        file: span.file_name.clone(),
        byte_start: span.byte_start,
        byte_end: span.byte_end,
        line_start: span.line_start,
        line_end: span.line_end,
        column_start: span.column_start,
        column_end: span.column_end,
        snippet: snippet.to_string(),
        applicability: span
            .suggestion_applicability
            .as_deref()
            .map(Applicability::parse)
            .unwrap_or(Applicability::Unspecified),
    }
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let trimmed: String = value.chars().take(max).collect();
    format!("{trimmed}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(message: serde_json::Value) -> String {
        serde_json::json!({
            "reason": "compiler-message",
            "message": message
        })
        .to_string()
    }

    #[test]
    fn parses_child_suggestion_and_classifies_move() {
        let stdout = envelope(serde_json::json!({
            "message": "use of moved value: `s`",
            "code": { "code": "E0382", "explanation": null },
            "level": "error",
            "spans": [{
                "file_name": "src/main.rs",
                "byte_start": 40,
                "byte_end": 41,
                "line_start": 4,
                "line_end": 4,
                "column_start": 13,
                "column_end": 14,
                "is_primary": true,
                "text": [{ "text": "    println!(\"{s}\");\n", "highlight_start": 13, "highlight_end": 14 }],
                "label": "value used here after move",
                "suggested_replacement": null,
                "suggestion_applicability": null
            }],
            "children": [{
                "message": "consider cloning the value if the performance cost is acceptable",
                "level": "help",
                "spans": [{
                    "file_name": "src/main.rs",
                    "byte_start": 28,
                    "byte_end": 29,
                    "line_start": 3,
                    "line_end": 3,
                    "column_start": 13,
                    "column_end": 14,
                    "is_primary": true,
                    "text": [],
                    "suggested_replacement": ".clone()",
                    "suggestion_applicability": "MaybeIncorrect"
                }]
            }],
            "rendered": "error[E0382]: use of moved value: `s`"
        }));

        let diagnostics = parse_cargo_json(&stdout, DiagnosticSource::Rustc);
        assert_eq!(diagnostics.len(), 1);
        let diagnostic = &diagnostics[0];
        assert_eq!(diagnostic.code.as_deref(), Some("E0382"));
        assert_eq!(diagnostic.category, super::super::Category::Ownership);
        assert_eq!(diagnostic.rank, 1);
        assert_eq!(diagnostic.primary_span.as_ref().unwrap().line_start, 4);
        assert_eq!(diagnostic.suggested_fixes.len(), 1);
        assert_eq!(
            diagnostic.suggested_fixes[0].applicability,
            Applicability::MaybeIncorrect
        );
        assert_eq!(
            diagnostic.suggested_fixes[0].replacements[0].snippet,
            ".clone()"
        );
        assert!(!diagnostic.notes.is_empty());
    }

    #[test]
    fn ignores_artifacts_and_orders_two_errors() {
        let ownership = envelope(serde_json::json!({
            "message": "use of moved value: `s`",
            "code": { "code": "E0382" },
            "level": "error",
            "spans": [{
                "file_name": "src/main.rs",
                "byte_start": 1,
                "byte_end": 2,
                "line_start": 9,
                "line_end": 9,
                "column_start": 1,
                "column_end": 2,
                "is_primary": true,
                "text": [],
                "suggested_replacement": null,
                "suggestion_applicability": null
            }],
            "children": [],
            "rendered": null
        }));
        let types = envelope(serde_json::json!({
            "message": "mismatched types",
            "code": { "code": "E0308" },
            "level": "error",
            "spans": [{
                "file_name": "src/lib.rs",
                "byte_start": 1,
                "byte_end": 2,
                "line_start": 2,
                "line_end": 2,
                "column_start": 1,
                "column_end": 2,
                "is_primary": true,
                "text": [],
                "suggested_replacement": null,
                "suggestion_applicability": null
            }],
            "children": [],
            "rendered": null
        }));
        let stdout = format!(
            "{}\n{{\"reason\":\"compiler-artifact\",\"package_id\":\"x\"}}\n{types}",
            ownership
        );
        let diagnostics = parse_cargo_json(&stdout, DiagnosticSource::Rustc);
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].code.as_deref(), Some("E0382"));
        assert_eq!(diagnostics[1].code.as_deref(), Some("E0308"));

        // The same message emitted for the lib and for the lib test counts once.
        let doubled = format!("{ownership}\n{ownership}\n{types}");
        assert_eq!(parse_cargo_json(&doubled, DiagnosticSource::Rustc).len(), 2);
    }
}
