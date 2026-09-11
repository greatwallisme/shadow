//! AskUserQuestion shared wire types (contract 189).
//!
//! The question payload IS the `ToolCall` event's `arguments` (single source,
//! CC-shaped: no dedicated event kind, no wire-version bump) and the answer
//! lands in the session JSONL through the ordinary `ToolResult` text. These
//! types are the one definition shared by the tool (shadow-core), the rpc
//! notification / answer params, the serve answer frame and the TUI dialog —
//! no face may re-shape the payload independently.
//!
//! Unknown-field strictness: the model-facing input denies unknown fields at
//! every nesting level of `QuestionPayload`, and the answer-side structs
//! (`QuestionAnswer`, `QuestionAnnotationEntry`, `RawQuestionAnswer`) deny
//! them too. The internally tagged `QuestionOutcome` enum is the one serde
//! limitation — unknown variant CONTENT keys are ignored (a `kind` typo is an
//! unknown-variant error and a missing required variant key is a missing-field
//! error, but an optional-key typo inside a variant is dropped); faces that
//! need full strictness rely on the struct layers above. `answers` /
//! `annotations` are host-side backfill structures that never travel through
//! the model's JSON, so a model emitting them is a schema violation, not a
//! silent passthrough.

use serde::{Deserialize, Serialize};

/// The registered tool name (contract 189): CC's PascalCase spelling is kept
/// verbatim — model habit transfer outranks shadow's lowercase built-in
/// convention.
pub const ASK_USER_QUESTION_TOOL_NAME: &str = "AskUserQuestion";

/// The header chip width cap (CC `ASK_USER_QUESTION_TOOL_CHIP_WIDTH`).
pub const QUESTION_HEADER_MAX_CHARS: usize = 12;

/// Questions per call: 1..=4 (CC schema bounds).
pub const QUESTIONS_MAX: usize = 4;
/// Options per question: 2..=4 (CC schema bounds; "Other" is appended by the
/// presenting UI and never counts against the model-provided bounds).
pub const OPTIONS_MAX: usize = 4;

/// One selectable option of a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionOption {
    /// Concise option text (1-5 words, CC usage note).
    pub label: String,
    /// What the option means / its consequences or trade-offs.
    pub description: String,
    /// Optional artifact preview (mockup / code / diagram), rendered
    /// side-by-side for single-select questions when any option carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// One question asked of the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionSpec {
    /// The full question sentence.
    pub question: String,
    /// The navigation-bar chip label (at most
    /// [`QUESTION_HEADER_MAX_CHARS`] chars).
    pub header: String,
    /// The selectable options (2..=4).
    pub options: Vec<QuestionOption>,
    /// Whether multiple answers may be selected. CC wire name
    /// (`multiSelect`) is kept for model compatibility.
    #[serde(rename = "multiSelect", default)]
    pub multi_select: bool,
}

/// The validated `AskUserQuestion` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionPayload {
    /// The questions (1..=4, question texts globally unique).
    pub questions: Vec<QuestionSpec>,
}

/// One answered question, in question order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionAnswer {
    /// The question text (the key CC's answer record uses).
    pub question: String,
    /// The chosen answer: one label, an "Other" free-text value, or a
    /// multi-select join (`", "`), pre-joined by the answering face.
    pub answer: String,
}

/// One question's raw answer input (the serve/WebUI uplink shape, before
/// assembly): the checked option labels plus the "Other" box text.
/// shadow-core's single-source builder turns these into the joined
/// [`QuestionAnswer`] and any [`QuestionAnnotationEntry`] annotations, so
/// every face backfills the model with the same text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawQuestionAnswer {
    /// The question text being answered.
    pub question: String,
    /// The checked option labels (any collection order; the builder joins
    /// them in payload option order).
    #[serde(default)]
    pub selected: Vec<String>,
    /// Whether the "Other" row is checked (its text then participates as an
    /// answer element; unchecked leftover text becomes the notes
    /// annotation, CC residual-text semantics).
    #[serde(default)]
    pub other_selected: bool,
    /// The "Other" box text, verbatim (the builder trims and applies the CC
    /// residual-text semantics).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_text: Option<String>,
}

/// One question's annotation (CC `annotations`), keyed by question text: the
/// preview of the selected option and the "Other" box's residual text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionAnnotationEntry {
    /// The annotated question text.
    pub question: String,
    /// The selected option's preview, when the answer exactly matches one
    /// option label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// Free-form user notes (the "Other" input's residual text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// The terminal state of one parked question: what the user decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestionOutcome {
    /// The user answered (possibly partially — unanswered questions are
    /// absent from the list, never synthesized).
    Answered {
        /// The answers, question order.
        answers: Vec<QuestionAnswer>,
        /// Per-question annotations, when any carry a preview or notes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<QuestionAnnotationEntry>,
    },
    /// The user refused to answer (Esc).
    Declined,
    /// The user wants to discuss instead of answering; `feedback` carries the
    /// CC feedback template with the asked questions and any answers so far.
    Clarify {
        /// The verbatim CC clarify feedback body.
        feedback: String,
    },
}

/// A payload validation failure naming the offending field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionValidationError {
    /// `questions` outside 1..=4 (carries the actual count).
    QuestionsBounds(usize),
    /// `options` outside 2..=4 (carries the actual count).
    OptionsBounds { question: String, count: usize },
    /// `header` longer than [`QUESTION_HEADER_MAX_CHARS`] chars.
    HeaderTooLong { question: String, chars: usize },
    /// Two questions share the same text.
    DuplicateQuestion(String),
    /// One question has two options with the same label.
    DuplicateLabel { question: String, label: String },
}

impl std::fmt::Display for QuestionValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QuestionsBounds(count) => {
                write!(f, "questions: {count} items (expected 1..={QUESTIONS_MAX})")
            }
            Self::OptionsBounds { question, count } => write!(
                f,
                "options for question \"{question}\": {count} items (expected 2..={OPTIONS_MAX})"
            ),
            Self::HeaderTooLong { question, chars } => write!(
                f,
                "header for question \"{question}\": {chars} chars (max {QUESTION_HEADER_MAX_CHARS})"
            ),
            Self::DuplicateQuestion(question) => {
                write!(f, "questions: duplicate question text \"{question}\"")
            }
            Self::DuplicateLabel { question, label } => write!(
                f,
                "options for question \"{question}\": duplicate label \"{label}\""
            ),
        }
    }
}

impl std::error::Error for QuestionValidationError {}

impl QuestionPayload {
    /// Deserializes the model-facing JSON and validates it: unknown fields
    /// are rejected by serde at every nesting level, then the structural
    /// bounds and uniqueness rules run. The error string names the offending
    /// field either way, so the tool surfaces it as `InvalidArguments`
    /// detail verbatim.
    ///
    /// # Errors
    ///
    /// Returns the serde field-naming error for malformed or unknown-field
    /// JSON, or the [`QuestionValidationError`] text for bounds/uniqueness
    /// violations.
    pub fn parse(value: &serde_json::Value) -> Result<Self, String> {
        let payload: Self = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        payload.validate().map_err(|e| e.to_string())?;
        Ok(payload)
    }

    /// Structural validation (bounds + uniqueness), independent of serde.
    ///
    /// # Errors
    ///
    /// Returns the first violated rule; every variant names its field.
    pub fn validate(&self) -> Result<(), QuestionValidationError> {
        if self.questions.is_empty() || self.questions.len() > QUESTIONS_MAX {
            return Err(QuestionValidationError::QuestionsBounds(
                self.questions.len(),
            ));
        }
        let mut seen_questions = std::collections::HashSet::new();
        for spec in &self.questions {
            if spec.options.len() < 2 || spec.options.len() > OPTIONS_MAX {
                return Err(QuestionValidationError::OptionsBounds {
                    question: spec.question.clone(),
                    count: spec.options.len(),
                });
            }
            let header_chars = spec.header.chars().count();
            if header_chars > QUESTION_HEADER_MAX_CHARS {
                return Err(QuestionValidationError::HeaderTooLong {
                    question: spec.question.clone(),
                    chars: header_chars,
                });
            }
            if !seen_questions.insert(spec.question.as_str()) {
                return Err(QuestionValidationError::DuplicateQuestion(
                    spec.question.clone(),
                ));
            }
            let mut seen_labels = std::collections::HashSet::new();
            for option in &spec.options {
                if !seen_labels.insert(option.label.as_str()) {
                    return Err(QuestionValidationError::DuplicateLabel {
                        question: spec.question.clone(),
                        label: option.label.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ASK_USER_QUESTION_TOOL_NAME, OPTIONS_MAX, QUESTIONS_MAX, QuestionAnnotationEntry,
        QuestionAnswer, QuestionOutcome, QuestionPayload, RawQuestionAnswer,
    };
    use serde_json::json;

    #[test]
    fn test_question_payload_bounds_valid() {
        // One question with two options, four questions with four options,
        // and a header of exactly the chip-width cap all validate and
        // round-trip byte-equal (the payload rebuild value equality).
        let exact_header = "h".repeat(super::QUESTION_HEADER_MAX_CHARS);
        let single = json!({
            "questions": [
                {
                    "question": "Which database?",
                    "header": exact_header,
                    "options": [
                        { "label": "sqlite", "description": "embedded" },
                        { "label": "postgres", "description": "server" }
                    ],
                    "multiSelect": false
                }
            ]
        });
        let payload = QuestionPayload::parse(&single).expect("1 question / 2 options validates");
        assert_eq!(payload.questions[0].header, exact_header);
        let rebuilt = serde_json::to_value(&payload).expect("payload serializes");
        let reparsed = QuestionPayload::parse(&rebuilt).expect("round trip validates");
        assert_eq!(payload, reparsed, "payload rebuild value equality");

        let mut questions = Vec::new();
        for index in 0..QUESTIONS_MAX {
            questions.push(json!({
                "question": format!("Question {index}?"),
                "header": format!("h{index}"),
                "options": (0..OPTIONS_MAX).map(|i| json!({
                    "label": format!("opt{i}"),
                    "description": format!("opt{i} described"),
                })).collect::<Vec<_>>()
            }));
        }
        let maxed = json!({ "questions": questions });
        let payload = QuestionPayload::parse(&maxed).expect("4 questions / 4 options validates");
        assert_eq!(payload.questions.len(), QUESTIONS_MAX);
        assert_eq!(ASK_USER_QUESTION_TOOL_NAME, "AskUserQuestion");
    }

    #[test]
    fn test_question_payload_bounds_rejected() {
        // Zero questions, five questions, one option, five options, a
        // 13-char header and an unknown field: each rejected naming the
        // offending field.
        let cases: Vec<(serde_json::Value, &str)> = vec![
            (json!({ "questions": [] }), "questions: 0 items"),
            (
                json!({
                    "questions": (0..=QUESTIONS_MAX).map(|i| json!({
                        "question": format!("Question {i}?"),
                        "header": format!("h{i}"),
                        "options": [
                            { "label": "a", "description": "a" },
                            { "label": "b", "description": "b" }
                        ]
                    })).collect::<Vec<_>>()
                }),
                "questions: 5 items",
            ),
            (
                json!({
                    "questions": [{
                        "question": "One option?",
                        "header": "h",
                        "options": [{ "label": "a", "description": "a" }]
                    }]
                }),
                "options for question \"One option?\": 1 items",
            ),
            (
                json!({
                    "questions": [{
                        "question": "Five options?",
                        "header": "h",
                        "options": (0..=OPTIONS_MAX).map(|i| json!({
                            "label": format!("opt{i}"),
                            "description": "d"
                        })).collect::<Vec<_>>()
                    }]
                }),
                "options for question \"Five options?\": 5 items",
            ),
            (
                json!({
                    "questions": [{
                        "question": "Long header?",
                        "header": "x".repeat(super::QUESTION_HEADER_MAX_CHARS + 1),
                        "options": [
                            { "label": "a", "description": "a" },
                            { "label": "b", "description": "b" }
                        ]
                    }]
                }),
                "header for question \"Long header?\": 13 chars",
            ),
            (
                json!({
                    "questions": [{
                        "question": "Unknown?",
                        "header": "h",
                        "options": [
                            { "label": "a", "description": "a" },
                            { "label": "b", "description": "b" }
                        ]
                    }],
                    "answers": {}
                }),
                "unknown field",
            ),
        ];
        for (payload, expected_detail) in cases {
            let error =
                QuestionPayload::parse(&payload).expect_err("out-of-bounds payload is rejected");
            assert!(
                error.contains(expected_detail),
                "error names the field: wanted `{expected_detail}` in `{error}`"
            );
        }
    }

    #[test]
    fn test_question_payload_uniqueness_rejected() {
        // Duplicate question texts across questions and duplicate labels
        // within one question are both rejected with uniqueness errors.
        let duplicate_questions = json!({
            "questions": [
                {
                    "question": "Same text?",
                    "header": "h1",
                    "options": [
                        { "label": "a", "description": "a" },
                        { "label": "b", "description": "b" }
                    ]
                },
                {
                    "question": "Same text?",
                    "header": "h2",
                    "options": [
                        { "label": "c", "description": "c" },
                        { "label": "d", "description": "d" }
                    ]
                }
            ]
        });
        let error = QuestionPayload::parse(&duplicate_questions)
            .expect_err("duplicate question text is rejected");
        assert!(
            error.contains("duplicate question text \"Same text?\""),
            "uniqueness error names the question: {error}"
        );

        let duplicate_labels = json!({
            "questions": [{
                "question": "Twin labels?",
                "header": "h",
                "options": [
                    { "label": "same", "description": "first" },
                    { "label": "same", "description": "second" }
                ]
            }]
        });
        let error =
            QuestionPayload::parse(&duplicate_labels).expect_err("duplicate label is rejected");
        assert!(
            error.contains("duplicate label \"same\""),
            "uniqueness error names the label: {error}"
        );
    }

    #[test]
    fn test_answer_wire_unknown_fields_rejected() {
        // Extra keys are denied on every answer-side struct. On the outcome
        // enum a `kind` typo is an unknown-variant error and a missing
        // required variant key is a missing-field error; the internal-tag
        // limitation for optional variant content keys is documented in the
        // module header.
        let raw = json!({
            "question": "Which database?",
            "selected": ["postgres"],
            "other": "pg 14",
            "extra": true
        });
        let error = serde_json::from_value::<RawQuestionAnswer>(raw)
            .expect_err("raw answer denies unknown fields");
        assert!(
            error.to_string().contains("unknown field `extra`"),
            "raw answer names the extra key: {error}"
        );

        let answer = json!({
            "question": "Which database?",
            "answer": "postgres",
            "annotationz": []
        });
        let error = serde_json::from_value::<QuestionAnswer>(answer)
            .expect_err("answer entry denies unknown fields");
        assert!(
            error.to_string().contains("unknown field `annotationz`"),
            "answer entry names the extra key: {error}"
        );

        let entry = json!({
            "question": "Which database?",
            "preview": "schema mock",
            "notez": "leftover"
        });
        let error = serde_json::from_value::<QuestionAnnotationEntry>(entry)
            .expect_err("annotation entry denies unknown fields");
        assert!(
            error.to_string().contains("unknown field `notez`"),
            "annotation entry names the extra key: {error}"
        );

        let outcome = json!({ "kind": "declineds" });
        let error = serde_json::from_value::<QuestionOutcome>(outcome)
            .expect_err("kind typo is an unknown variant");
        assert!(
            error.to_string().contains("unknown variant `declineds`"),
            "kind typo names the variant: {error}"
        );

        let outcome = json!({ "kind": "answered", "annotations": [] });
        let error = serde_json::from_value::<QuestionOutcome>(outcome)
            .expect_err("answered without answers is missing a field");
        assert!(
            error.to_string().contains("missing field `answers`"),
            "missing variant key names the field: {error}"
        );

        let outcome = json!({ "kind": "clarify" });
        let error = serde_json::from_value::<QuestionOutcome>(outcome)
            .expect_err("clarify without feedback is missing a field");
        assert!(
            error.to_string().contains("missing field `feedback`"),
            "missing variant key names the field: {error}"
        );
    }
}
