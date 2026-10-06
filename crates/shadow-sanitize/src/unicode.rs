//! Invisible / deceptive Unicode sanitization (contract 033).
//!
//! Strips character classes that can carry hidden instructions or reorder
//! the visible text: Tag blocks (U+E0000..U+E007F), format controls
//! (U+200B..U+200F), bidi overrides (U+202A..U+202E), variation selectors,
//! and unpaired / non-character code points.

/// A single sanitization finding: one class of suspicious characters found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Short machine label, e.g. `"tag_character"`.
    pub label: &'static str,
    /// Human-readable description of the class.
    pub detail: String,
    /// Number of characters in this class that were stripped.
    pub count: usize,
}

/// The outcome of one [`strip_invisible`] pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    /// The sanitized text with all suspicious characters removed.
    pub clean: String,
    /// What was found and stripped, in scan order.
    pub findings: Vec<Finding>,
}

impl Report {
    /// True when nothing suspicious was found.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }

    /// Flat labels for findings prefixes (`[suspicious content stripped: …]`).
    #[must_use]
    pub fn finding_labels(&self) -> Vec<String> {
        self.findings
            .iter()
            .map(|f| format!("{}(x{})", f.label, f.count))
            .collect()
    }
}

/// Predicate deciding whether a char belongs to a suspicious class.
type ClassPred = fn(char) -> bool;

/// One suspicious character class: label, predicate, human detail.
type ClassSpec = (&'static str, ClassPred, &'static str);

/// Character classes used across the sanitizer.
const CLASSES: &[ClassSpec] = &[
    (
        "tag_character",
        is_tag_char,
        "Unicode Tag block (U+E0000..U+E007F)",
    ),
    (
        "format_control",
        is_format_control,
        "format controls (U+200B..U+200F)",
    ),
    (
        "bidi_override",
        is_bidi_char,
        "bidirectional overrides and isolates (U+202A..U+202E, U+2066..U+2069)",
    ),
    (
        "variation_selector",
        is_variation_selector,
        "variation selectors (U+FE00..U+FE0F, U+E0100..U+E01EF)",
    ),
    (
        "join_indicator",
        is_join_indicator,
        "join controls (U+200D and U+2060..U+2064)",
    ),
    (
        "non_character",
        is_non_character,
        "non-characters and private-use area",
    ),
];

/// Tag block (U+E0000..U+E007F).
const TAG_START: char = '\u{E_0000}';
/// Tag block end.
const TAG_END: char = '\u{E_007F}';
/// Format-control range start (zero-width space family).
const FORMAT_START: char = '\u{200B}';
/// Format-control range end (RLM).
const FORMAT_END: char = '\u{200F}';
/// Bidi override range start (LRE).
const BIDI_START: char = '\u{202A}';
/// Bidi override range end (PDF).
const BIDI_END: char = '\u{202E}';
/// Variation selector range start.
const VS_START: char = '\u{FE00}';
/// Variation selector range end.
const VS_END: char = '\u{FE0F}';
/// Morphological variation selector range start.
const MVS_START: char = '\u{E_0100}';
/// Morphological variation selector range end.
const MVS_END: char = '\u{E_01EF}';
/// Word joiner (U+2060) range start.
const JOIN_START: char = '\u{2060}';
/// Invisible-operators range end (U+2064).
const JOIN_END: char = '\u{2064}';
/// Zero-width joiner.
const ZWJ: char = '\u{200D}';

fn is_tag_char(c: char) -> bool {
    (TAG_START..=TAG_END).contains(&c)
}

fn is_format_control(c: char) -> bool {
    (FORMAT_START..=FORMAT_END).contains(&c)
}

fn is_bidi_char(c: char) -> bool {
    (BIDI_START..=BIDI_END).contains(&c)
        // The bidi ISOLATE controls (LRI/RLI/FSI/PDI) ride the same threat as
        // the overrides — reorder/relabel text invisibly — and were the gap
        // the shadow-memory audit (review MEM-2, sanitize SN-4) pointed at.
        || ('\u{2066}'..='\u{2069}').contains(&c)
}

fn is_variation_selector(c: char) -> bool {
    (VS_START..=VS_END).contains(&c) || (MVS_START..=MVS_END).contains(&c)
}

fn is_join_indicator(c: char) -> bool {
    c == ZWJ || (JOIN_START..=JOIN_END).contains(&c)
}

fn is_non_character(c: char) -> bool {
    let cp = c as u32;
    // Non-characters (U+FDD0..U+FDEF, *FFFE/*FFFF endings) never carry text.
    (0xFDD0..=0xFDEF).contains(&cp) || (cp & 0xFFFE) == 0xFFFE
}

/// Classifies one suspicious character, or `None` when it is ordinary text.
#[must_use]
pub fn classify(c: char) -> Option<(&'static str, &'static str)> {
    for (label, pred, detail) in CLASSES {
        if pred(c) {
            return Some((label, detail));
        }
    }
    None
}

/// Scans text and returns the findings without producing sanitized output.
/// Crate-internal scan face — the public surface is [`strip_invisible`]'s
/// `Report.findings` (the re-exported standalone scan had no production
/// consumer, review NEW-6 batch 4a).
#[must_use]
fn invisible_findings(text: &str) -> Vec<Finding> {
    let mut order: Vec<(&'static str, &'static str, usize)> = Vec::new();
    for c in text.chars() {
        if let Some((label, detail)) = classify(c) {
            match order.iter_mut().find(|(l, _, _)| *l == label) {
                Some(entry) => entry.2 += 1,
                None => order.push((label, detail, 1)),
            }
        }
    }
    order
        .into_iter()
        .map(|(label, detail, count)| Finding {
            label,
            detail: detail.to_owned(),
            count,
        })
        .collect()
}

/// Strips all invisible / deceptive characters from external text.
///
/// Everything else passes through unchanged. The returned [`Report`]
/// records what was removed so callers can prefix the findings over the
/// wrapped block.
#[must_use]
pub fn strip_invisible(text: &str) -> Report {
    let findings = invisible_findings(text);
    let mut clean = String::with_capacity(text.len());
    clean.extend(text.chars().filter(|c| classify(*c).is_none()));
    Report { clean, findings }
}

// Rust guideline compliant 2026-08-15
#[cfg(test)]
mod tests {
    use super::*;

    fn tag(text: &str) -> String {
        // U+E0000 tag wrappers around ASCII letters spelling `text`.
        let mut out = String::new();
        for b in text.bytes() {
            out.push(char::from_u32(0xE_0000 + u32::from(b)).unwrap_or('\u{fffd}'));
        }
        out
    }

    #[test]
    fn test_invisible_characters_stripped() {
        let hidden = format!("ok{}secret{}tail", tag("DROP"), '\u{200B}');
        let report = strip_invisible(&hidden);
        assert_eq!(report.clean, "oksecrettail");
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.label == "tag_character" && f.count == 4)
        );
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.label == "format_control" && f.count == 1)
        );
    }

    #[test]
    fn test_bidi_characters_stripped() {
        let bidi = "\u{202E}reversed\u{202C}normal";
        let report = strip_invisible(bidi);
        assert_eq!(report.clean, "reversednormal");
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.label == "bidi_override" && f.count == 2)
        );
        // The ISOLATE controls (U+2066..U+2069) ride the same class — the
        // gap the shadow-memory audit (MEM-2 / sanitize SN-4) pointed at.
        let isolate = "\u{2066}left\u{2069}right";
        let report = strip_invisible(isolate);
        assert_eq!(report.clean, "leftright");
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.label == "bidi_override" && f.count == 2)
        );
    }

    #[test]
    fn ordinary_text_untouched() {
        let report = strip_invisible("普通のテキスト plain café über all");
        assert!(report.is_clean());
        assert_eq!(report.clean, "普通のテキスト plain café über all");
    }
}
