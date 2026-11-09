//! The `AskUserQuestion` tool and its park gate (contract 189).
//!
//! The model asks the user 1-4 multiple-choice questions mid-turn; the tool's
//! future PARKS on a [`QuestionGate`] until the user answers, declines, or
//! asks to clarify, and the outcome is backfilled as the CC-verbatim
//! `tool_result` text so the turn continues with the user's answers in mind.
//! Every user-visible constant is transcribed from the CC sources named in
//! the contract — no re-wording.

use futures::future::BoxFuture;
use shadow_protocol::{
    ASK_USER_QUESTION_TOOL_NAME, QuestionAnnotationEntry, QuestionAnswer, QuestionOutcome,
    QuestionPayload, RawQuestionAnswer,
};

use super::{InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// The tool description the model sees, verbatim CC composition (contract
/// 189): CC's `description()` (the one-line `DESCRIPTION`) followed by the
/// `prompt()` body — `ASK_USER_QUESTION_TOOL_PROMPT` with the plan-mode note
/// dropped (shadow has no plan-mode subsystem) plus the markdown preview
/// guidance (`PREVIEW_FEATURE_PROMPT.markdown`). The join shape mirrors CC:
/// the prompt block ends with one newline, the preview block starts with one,
/// producing the same single blank line CC's concatenation produces.
const ASK_USER_QUESTION_DESCRIPTION: &str = concat!(
    "Asks the user multiple choice questions to gather information, clarify ambiguity, ",
    "understand preferences, make decisions or offer them choices.\n\n",
    "Use this tool when you need to ask the user questions during execution. ",
    "This allows you to:\n",
    "1. Gather user preferences or requirements\n",
    "2. Clarify ambiguous instructions\n",
    "3. Get decisions on implementation choices as you work\n",
    "4. Offer choices to the user about what direction to take.\n",
    "\n",
    "Usage notes:\n",
    "- Users will always be able to select \"Other\" to provide custom text input\n",
    "- Use multiSelect: true to allow multiple answers to be selected for a question\n",
    "- If you recommend a specific option, make that the first option in the list and ",
    "add \"(Recommended)\" at the end of the label\n",
    "\n",
    "\nPreview feature:\n",
    "Use the optional `preview` field on options when presenting concrete artifacts ",
    "that users need to visually compare:\n",
    "- ASCII mockups of UI layouts or components\n",
    "- Code snippets showing different implementations\n",
    "- Diagram variations\n",
    "- Configuration examples\n",
    "\n",
    "Preview content is rendered as markdown in a monospace box. Multi-line text with ",
    "newlines is supported. When any option has a preview, the UI switches to a ",
    "side-by-side layout with a vertical option list on the left and preview on the ",
    "right. Do not use previews for simple preference questions where labels and ",
    "descriptions suffice. Note: previews are only supported for single-select ",
    "questions (not multiSelect).\n",
);

/// The answered-result lead, CC `mapToolResultToToolResultBlockParam` verbatim.
const ANSWERED_LEAD: &str = "User has answered your questions: ";
/// The answered-result tail (leading `. ` included, CC verbatim).
const ANSWERED_TAIL: &str = ". You can now continue with the user's answers in mind.";
/// The unanswered marker inside the clarify feedback, CC verbatim.
const NO_ANSWER_MARKER: &str = "(No answer provided)";

/// The decline text, CC `messagesConstants.ts` / `messages.ts`
/// `REJECT_MESSAGE` verbatim (contract 189).
pub const QUESTION_DECLINED_TEXT: &str = "The user doesn't want to proceed with this tool use. \
     The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the \
     file). STOP what you are doing and wait for the user to tell you how to proceed.";

/// The clarify text prefix, CC `REJECT_MESSAGE_WITH_REASON_PREFIX` verbatim:
/// rejection constant + the "the user said:" bridge; the clarify feedback
/// template is appended after it.
pub const QUESTION_CLARIFY_PREFIX: &str = "The user doesn't want to proceed with this tool use. \
     The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the \
     file). To tell you how to proceed, the user said:\n";

/// The no-interactive-user error text (contract 189): a session without a
/// question gate cannot park, so the call fails with an explicit reason —
/// CC's headless no-`canUseTool` refusal is the same shape.
const NO_GATE_TEXT: &str = "no interactive user is attached to this session: AskUserQuestion \
     needs someone to answer; run an interactive session, or answer programmatically through the \
     rpc `agent.question`/`agent.answer` channel or the serve question frame";

/// Builds the answered tool_result text, CC
/// `mapToolResultToToolResultBlockParam` verbatim: one `"question"="answer"`
/// pair per answered question (annotations appended as
/// `selected preview:\n…` / `user notes: …` segments), pairs joined by
/// `", "` inside the lead/tail frame.
#[must_use]
pub fn answered_text(
    answers: &[QuestionAnswer],
    annotations: &[QuestionAnnotationEntry],
) -> String {
    let entries = answers
        .iter()
        .map(|entry| {
            let mut parts = vec![format!("\"{}\"=\"{}\"", entry.question, entry.answer)];
            if let Some(annotation) = annotations
                .iter()
                .find(|candidate| candidate.question == entry.question)
            {
                if let Some(preview) = &annotation.preview {
                    parts.push(format!("selected preview:\n{preview}"));
                }
                if let Some(notes) = &annotation.notes {
                    parts.push(format!("user notes: {notes}"));
                }
            }
            parts.join(" ")
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("{ANSWERED_LEAD}{entries}{ANSWERED_TAIL}")
}

/// Builds the clarify feedback body, CC
/// `AskUserQuestionPermissionRequest.handleRespondToClaude` verbatim (the
/// 4-space-indented continuation lines included): every asked question with
/// its answer so far, or the no-answer marker.
#[must_use]
pub fn clarify_feedback(payload: &QuestionPayload, answers: &[QuestionAnswer]) -> String {
    let listed = payload
        .questions
        .iter()
        .map(
            |spec| match answers.iter().find(|entry| entry.question == spec.question) {
                Some(entry) => format!("- \"{}\"\n  Answer: {}", spec.question, entry.answer),
                None => format!("- \"{}\"\n  {NO_ANSWER_MARKER}", spec.question),
            },
        )
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "The user wants to clarify these questions.\n    \
         This means they may have additional information, context or questions for you.\n    \
         Take their response into account and then reformulate the questions if appropriate.\n    \
         Start by asking them what they would like to clarify.\n\n    \
         Questions asked:\n{listed}"
    )
}

/// Assembles the terminal answered outcome from raw per-question inputs
/// (contract 189, the CC `submitAnswers` semantics single-sourced in core
/// per the 2026-09-11 review fix): every face — the TUI dialog's review
/// screen, the serve/WebUI raw answer frame, a future SDK face — converts
/// its UI state into [`RawQuestionAnswer`] entries and calls THIS function,
/// so the backfilled text is identical across faces. Raw entries may arrive
/// in any order (matched by question text); an unanswered question produces
/// no entry (partial submission is legal, CC semantics).
#[must_use]
pub fn build_outcome(payload: &QuestionPayload, raw: &[RawQuestionAnswer]) -> QuestionOutcome {
    let mut answers = Vec::new();
    let mut annotations = Vec::new();
    for spec in &payload.questions {
        let Some(entry) = raw
            .iter()
            .find(|candidate| candidate.question == spec.question)
        else {
            continue;
        };
        let other = entry.other_text.as_deref().map_or("", str::trim);
        let used_other = entry.other_selected && !other.is_empty();
        let answer = if spec.multi_select {
            // Multi: the checked labels in payload option order (navigation
            // order), plus the Other text as one more element when toggled
            // on — the CC comma-space join.
            let mut parts: Vec<String> = spec
                .options
                .iter()
                .filter(|option| entry.selected.contains(&option.label))
                .map(|option| option.label.clone())
                .collect();
            if used_other {
                parts.push(other.to_owned());
            }
            (!parts.is_empty()).then(|| parts.join(", "))
        } else if used_other {
            Some(other.to_owned())
        } else {
            spec.options
                .iter()
                .find(|option| entry.selected.contains(&option.label))
                .map(|option| option.label.clone())
        };
        let Some(answer) = answer else {
            continue;
        };
        let preview = spec
            .options
            .iter()
            .find(|option| option.label == answer)
            .and_then(|option| option.preview.clone());
        let notes = (!used_other && !other.is_empty()).then(|| other.to_owned());
        if preview.is_some() || notes.is_some() {
            annotations.push(QuestionAnnotationEntry {
                question: spec.question.clone(),
                preview,
                notes,
            });
        }
        answers.push(QuestionAnswer {
            question: spec.question.clone(),
            answer,
        });
    }
    QuestionOutcome::Answered {
        answers,
        annotations,
    }
}

/// Interactive question surface (contract 189): the tool's future parks on
/// [`QuestionGate::ask`] until the operator decides. Core defines only the
/// contract — each face installs its own gate (the TUI dialog gate, the rpc
/// notification gate, the serve frame gate); a headless assembly installs
/// nothing and the call fails with the no-interactive-user error. This is a
/// separate trait from [`super::ApprovalGate`] on purpose: Allow/Deny cannot
/// carry structured answers (CC backfills through permission `updatedInput`
/// for the same effect).
pub trait QuestionGate: Send + Sync + std::fmt::Debug {
    /// Presents the questions and resolves with the operator's outcome. The
    /// `call_id` is the `ToolCall` correlation id handed in by the
    /// orchestrator's dispatch point (2026-09-11 review fix: a direct pass,
    /// never re-derived by sniffing the event bus) — the rpc/serve faces
    /// echo it in their notifications and match resolves by it.
    fn ask<'a>(
        &'a self,
        call_id: &'a str,
        payload: &'a QuestionPayload,
    ) -> BoxFuture<'a, QuestionOutcome>;

    /// Resolves whatever this gate parks for `call_id` with `outcome`
    /// (batch 4c2, third-party review N-8): the ask tool's CANCEL arm
    /// resolves its own park with `Declined` — the dropped `ask` future
    /// used to leave the slot parked (a ghost that `pending()` kept
    /// reporting until the next park's stale replace). Default no-op for
    /// implementations without a resolvable park.
    fn resolve_call(&self, _call_id: &str, _outcome: QuestionOutcome) {}
}

/// The park callback invoked when a question parks: receives the payload and
/// the park's correlation id (the `ToolCall` call_id handed in by the
/// orchestrator's dispatch point).
pub type QuestionNotify = Box<dyn Fn(&QuestionPayload, &str) + Send + Sync>;

/// The shared park-queue gate every face composes (contract 189, queue
/// revision 2026-10-23): the [`ParkSlot`] FIFO discipline (live askers queue
/// and are served in order; a dropped receiver is pruned) plus the park
/// callback. The correlation id is the call_id passed to [`QuestionGate::ask`]
/// — exactly the id the serve WebUI (rendering from the `ToolCall` frame)
/// answers with, and the id-matched resolve lets a transport client answer
/// out of order without stealing another ask's turn. The bus-sniffing id
/// learning this type shipped with (and its fallback tokens) was removed in
/// the 2026-09-11 review fix: the dispatch point hands the id over directly,
/// so bus lag or batched ToolCall events can never mis-attribute it.
///
/// The orchestrator's `is_concurrency_safe = false` barrier still serializes
/// question calls against each other, but it is NOT what keeps the queue
/// coherent: a `task` child can park alongside a parent ask, which is why the
/// primitive is a queue rather than a single slot.
pub struct ParkQuestionGate {
    slot: super::park::ParkSlot<QuestionPayload, QuestionOutcome>,
    notify: QuestionNotify,
}

impl std::fmt::Debug for ParkQuestionGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The park callback is closure state with no meaningful debug face;
        // the slot reports the observable parked-ness.
        f.debug_struct("ParkQuestionGate")
            .field("slot", &self.slot)
            .finish_non_exhaustive()
    }
}

impl ParkQuestionGate {
    /// Creates a gate whose park callback is `notify`.
    #[must_use]
    pub fn new(notify: QuestionNotify) -> Self {
        Self {
            slot: super::park::ParkSlot::new(),
            notify,
        }
    }

    /// Resolves the FRONT ask, whatever its id (the TUI face: the displayed
    /// question is the single routing source). Returns the resolved ask's
    /// payload, or `None` when nothing live is parked — the dialog then
    /// closes, because the queue and the display move together.
    pub fn resolve(&self, outcome: QuestionOutcome) -> Option<QuestionPayload> {
        self.slot.resolve(outcome)
    }

    /// Resolves the park with the given correlation id (the rpc / serve
    /// faces). `Err` carries the operator-facing reason when no park matches
    /// — an unknown or stale call_id must not disturb a different in-flight
    /// park.
    pub fn resolve_call(&self, call_id: &str, outcome: QuestionOutcome) -> Result<(), String> {
        match self.slot.resolve_id(call_id, outcome) {
            super::park::ParkResolve::Matched => Ok(()),
            super::park::ParkResolve::Mismatch { parked } => Err(format!(
                "call_id `{call_id}` does not match the parked question `{parked}`"
            )),
            super::park::ParkResolve::Empty => {
                Err(format!("no question is parked for call_id `{call_id}`"))
            }
        }
    }

    /// Resolves the park from RAW per-question inputs (the serve/WebUI
    /// face): the outcome is assembled through the core single-source
    /// [`build_outcome`] with the PARKED ASK'S OWN payload, so every face
    /// backfills the model with identical text (2026-09-11 review fix —
    /// the JS face no longer re-implements the assembly).
    pub fn resolve_raw(&self, call_id: &str, raw: &[RawQuestionAnswer]) -> Result<(), String> {
        match self
            .slot
            .resolve_id_with(call_id, |payload| build_outcome(payload, raw))
        {
            super::park::ParkResolve::Matched => Ok(()),
            super::park::ParkResolve::Mismatch { parked } => Err(format!(
                "call_id `{call_id}` does not match the parked question `{parked}`"
            )),
            super::park::ParkResolve::Empty => {
                Err(format!("no question is parked for call_id `{call_id}`"))
            }
        }
    }

    /// The session-state snapshot face (contract 231): the FRONT ask's
    /// correlation id and payload, if any, WITHOUT resolving it — the serve
    /// session-state summary reads this so a reconnecting client re-opens
    /// the question dialog from the same data the park holds.
    #[must_use]
    pub fn pending(&self) -> Option<(String, QuestionPayload)> {
        self.slot.pending()
    }

    /// How many live questions are queued (the front included) — the
    /// session-state frame's queue depth (queue revision 2026-10-23).
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.slot.pending_count()
    }

    /// Drops every question whose asker is gone. Live questions survive,
    /// including one parked by a detached child outliving its parent turn.
    pub fn prune(&self) {
        self.slot.prune();
    }
}

impl QuestionGate for ParkQuestionGate {
    fn resolve_call(&self, call_id: &str, outcome: QuestionOutcome) {
        // The inherent face owns the slot discipline; the trait arm just
        // routes to it (the inherent method takes precedence, hence the
        // explicit path).
        let _ = ParkQuestionGate::resolve_call(self, call_id, outcome);
    }

    fn ask<'a>(
        &'a self,
        call_id: &'a str,
        payload: &'a QuestionPayload,
    ) -> BoxFuture<'a, QuestionOutcome> {
        Box::pin(async move {
            // ParkSlot owns the queue and liveness discipline: the question
            // joins the BACK of the queue and keeps its place while its
            // receiver lives. The callback fires only after the entry exists
            // — the same critical section from the face's viewpoint.
            let rx = self.slot.park(call_id, payload.clone());
            (self.notify)(payload, call_id);
            rx.await.unwrap_or(QuestionOutcome::Declined)
        })
    }
}

/// The `AskUserQuestion` tool (contract 189).
#[derive(Debug, Default)]
pub struct AskUserQuestionTool;

impl Tool for AskUserQuestionTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| ToolDefinition {
            name: ASK_USER_QUESTION_TOOL_NAME.to_owned(),
            description: ASK_USER_QUESTION_DESCRIPTION.to_owned(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "description": "Questions to ask the user (1-4 questions)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {
                                    "type": "string",
                                    "description": "The full question text"
                                },
                                "header": {
                                    "type": "string",
                                    "maxLength": 12,
                                    "description": "Short chip label (max 12 chars)"
                                },
                                "options": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 4,
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": {
                                                "type": "string",
                                                "description": "Concise option text (1-5 words)"
                                            },
                                            "description": {
                                                "type": "string",
                                                "description": "What the option means / its trade-offs"
                                            },
                                            "preview": {
                                                "type": "string",
                                                "description": "Optional artifact preview, markdown in a monospace box (single-select only)"
                                            }
                                        },
                                        "required": ["label", "description"]
                                    }
                                },
                                "multiSelect": {
                                    "type": "boolean",
                                    "default": false,
                                    "description": "Allow multiple answers for this question"
                                }
                            },
                            "required": ["question", "header", "options"]
                        }
                    }
                },
                "required": ["questions"]
            }),
            // CC marks this concurrency-safe (its permission queue serializes
            // concurrent asks); shadow has no such queue, so the orchestrator's
            // state-changing barrier is the serializer instead — two question
            // dialogs can never collide (contract 189 defensive deviation).
            is_concurrency_safe: false,
            interrupt_behavior: InterruptBehavior::Cancel,
            // The answered text is operator-authored, not external content:
            // no sanitize pipeline (contract 189).
            external_output: false,
            outer_timeout_arg: None,
            // The park is operator-paced: exempt from the per-call exec
            // timeout, declared on the definition (2026-09-11 review fix —
            // the orchestrator reads this attribute, no tool-name match).
            parks_on_operator: true,
            self_bounded: false,
            // The operator sits at the main loop, never inside a subagent
            // (2026-09-11 review fix: the subagent face filters on this
            // attribute, no tool-name match).
            main_agent_only: true,
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let payload =
                QuestionPayload::parse(&args).map_err(|detail| ToolError::InvalidArguments {
                    tool: ASK_USER_QUESTION_TOOL_NAME.to_owned(),
                    detail,
                })?;
            let Some(gate) = ctx.question() else {
                return Ok(ToolOutput::error(NO_GATE_TEXT));
            };
            // The orchestrator stamps the dispatch point's call_id onto the
            // per-call context (2026-09-11 review fix): the gate receives
            // the real ToolCall correlation id directly — no bus sniffing.
            let call_id = ctx.call_id().unwrap_or_default();
            // The park races the owning turn's cancel flag (the
            // `approve_or_cancelled` discipline, contracts 153/169): a
            // cancelled turn declines its parked question instead of hanging
            // — a run task can never be left waiting on an unattended park.
            let cancelled = super::cancel_poller(ctx.cancel().get());
            let asked = gate.ask(call_id, &payload);
            let outcome = tokio::select! {
                outcome = asked => outcome,
                () = cancelled => {
                    // N-8 (batch 4c2): the cancel arm RESOLVES the slot —
                    // the dropped `asked` future left the park in place as
                    // a ghost (pending() misreported it until the next
                    // park's stale replace). A same-moment operator decline
                    // already emptied the slot; this resolve is a no-op
                    // there (the slot discipline is idempotent).
                    gate.resolve_call(call_id, QuestionOutcome::Declined);
                    QuestionOutcome::Declined
                }
            };
            match outcome {
                QuestionOutcome::Answered {
                    answers,
                    annotations,
                } => Ok(ToolOutput::ok(answered_text(&answers, &annotations))),
                QuestionOutcome::Declined => Ok(ToolOutput::error(QUESTION_DECLINED_TEXT)),
                QuestionOutcome::Clarify { feedback } => Ok(ToolOutput::error(format!(
                    "{QUESTION_CLARIFY_PREFIX}{feedback}"
                ))),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use shadow_protocol::{
        QuestionAnnotationEntry, QuestionAnswer, QuestionOutcome, QuestionPayload,
        RawQuestionAnswer,
    };

    use super::{
        QUESTION_CLARIFY_PREFIX, QUESTION_DECLINED_TEXT, answered_text, build_outcome,
        clarify_feedback,
    };
    use crate::toolkit::{
        InterruptBehavior, Tool, ToolContext, ToolError, ToolRegistry, ask::AskUserQuestionTool,
        ask::ParkQuestionGate, ask::QuestionGate,
    };

    fn payload_json(questions: usize) -> serde_json::Value {
        serde_json::json!({
            "questions": (0..questions).map(|index| serde_json::json!({
                "question": format!("Question {index}?"),
                "header": format!("h{index}"),
                "options": [
                    { "label": "alpha", "description": "first" },
                    { "label": "beta", "description": "second" }
                ]
            })).collect::<Vec<_>>()
        })
    }

    fn answered(question: &str, answer: &str) -> QuestionAnswer {
        QuestionAnswer {
            question: question.to_owned(),
            answer: answer.to_owned(),
        }
    }

    #[tokio::test]
    async fn test_askuserquestion_invalid_arguments() {
        // A five-question payload is rejected before the gate is ever
        // consulted: ToolError::InvalidArguments naming the field.
        let registry = ToolRegistry::new();
        registry.register(Arc::new(AskUserQuestionTool));
        let tool = registry.get("AskUserQuestion").expect("tool registered");
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        let error = tool
            .run(&ctx, payload_json(5))
            .await
            .expect_err("five questions are invalid");
        match error {
            ToolError::InvalidArguments { tool, detail } => {
                assert_eq!(tool, "AskUserQuestion");
                assert!(
                    detail.contains("questions"),
                    "detail names the field: {detail}"
                );
            }
            other => panic!("expected InvalidArguments, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_gate_absent_errors() {
        // Without with_question the tool returns the explicit
        // no-interactive-user error (is_error = true), never a panic and
        // never a silent success.
        let tool = AskUserQuestionTool;
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        let output = tool.run(&ctx, payload_json(1)).await.expect("runs");
        assert!(output.is_error, "gate absence is an error result");
        assert!(
            output.text.contains("no interactive user"),
            "error names the missing surface: {}",
            output.text
        );
    }

    /// A park gate test double: parks record their payload, resolves are
    /// driven by the test.
    struct ParkedGate {
        gate: Arc<ParkQuestionGate>,
        parked: Arc<std::sync::Mutex<Vec<QuestionPayload>>>,
    }

    impl ParkedGate {
        fn new() -> Self {
            let parked = Arc::new(std::sync::Mutex::new(Vec::new()));
            let recorded = Arc::clone(&parked);
            let gate = ParkQuestionGate::new(Box::new(move |payload, _| {
                recorded.lock().expect("parked list").push(payload.clone());
            }));
            Self {
                gate: Arc::new(gate),
                parked,
            }
        }
    }

    /// Waits until the park marker records an entry, POLLING `driven`
    /// concurrently — the park callback fires only while the future under
    /// test is polled, so a bare spin loop would deadlock against it.
    async fn drive_until_parked<F: std::future::Future + Unpin>(
        driven: &mut F,
        parked: &Arc<std::sync::Mutex<Vec<QuestionPayload>>>,
    ) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if !parked.lock().expect("parked list").is_empty() {
                    return;
                }
                tokio::select! {
                    () = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                    _ = &mut *driven => panic!("the driven future finished before parking"),
                }
            }
        })
        .await
        .expect("park fires while the future is driven");
    }

    #[tokio::test]
    async fn test_gate_answer_resolves_park() {
        // A parked ask resolves with the answered outcome and the tool
        // returns the answered backfill text.
        let double = ParkedGate::new();
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
            .with_question(Arc::clone(&double.gate) as Arc<dyn QuestionGate>);
        let handle =
            tokio::spawn(
                async move { Tool::run(&AskUserQuestionTool, &ctx, payload_json(1)).await },
            );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while double.parked.lock().expect("parked list").is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("park fires");
        let resolved = double.gate.resolve(QuestionOutcome::Answered {
            answers: vec![answered("Question 0?", "alpha")],
            annotations: Vec::new(),
        });
        assert!(resolved.is_some(), "the park resolved");
        let output = handle.await.expect("task joins").expect("tool completes");
        assert!(!output.is_error);
        assert!(
            output
                .text
                .starts_with("User has answered your questions: ")
        );
        assert!(output.text.contains("\"Question 0?\"=\"alpha\""));
        assert!(
            output
                .text
                .ends_with("You can now continue with the user's answers in mind.")
        );
    }

    #[tokio::test]
    async fn test_cancel_arm_resolves_the_park() {
        // Batch 4c2 (third-party review N-8): the cancel arm used to just
        // return Declined while the dropped `ask` future left the slot
        // parked — a ghost that `pending()` kept reporting until the next
        // park's stale replace. The arm now resolves the slot itself.
        let double = ParkedGate::new();
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
            .with_question(Arc::clone(&double.gate) as Arc<dyn QuestionGate>);
        let cancel_flag = crate::agent::CancelSignal::from_flag(Arc::new(
            std::sync::atomic::AtomicBool::new(false),
        ));
        // The firing handle must be the SAME signal the context holds: a
        // signal's wake-up edge is private to it, so flipping a bare flag the
        // context never sees would leave the parked arm asleep (the exact
        // shape that made this test hang once the poller went edge-driven).
        let firing = cancel_flag.clone();
        let handle = tokio::spawn(async move {
            // SAFETY-adjacent test-only env discipline: `cancel.set` is
            // must_use (it can refuse when a flag already exists) — the
            // refusal is irrelevant to this fresh context, and the lint's
            // own escape hatch names the intent.
            let _ = ctx.cancel().set(cancel_flag.clone());
            Tool::run(&AskUserQuestionTool, &ctx, payload_json(1)).await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while double.parked.lock().expect("parked list").is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("park fires");
        assert!(
            double.gate.pending().is_some(),
            "the park is live before the cancel"
        );
        firing.cancel();
        let output = handle.await.expect("task joins").expect("tool completes");
        assert!(output.is_error, "the cancelled ask declines");
        assert!(
            double.gate.pending().is_none(),
            "the slot is resolved — no ghost park remains"
        );
    }

    #[tokio::test]
    async fn test_gate_dropped_park_declines() {
        // The contract scenario: a turn cancelled while an ask is parked DROPS
        // the park's receiver, and the tool maps that to the refusal constant.
        //
        // Queue revision (2026-10-23): the drop is what makes the entry DEAD
        // for the queue — it is pruned rather than left as a ghost, so it can
        // neither block a later asker nor be advertised by a snapshot.
        let parked: Arc<std::sync::Mutex<Vec<QuestionPayload>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&parked);
        let gate = ParkQuestionGate::new(Box::new(move |payload, _| {
            recorded.lock().expect("parked list").push(payload.clone());
        }));
        let payload = QuestionPayload::parse(&payload_json(1)).expect("valid");
        let mut ask = Box::pin(gate.ask("call-1", &payload));
        drive_until_parked(&mut ask, &parked).await;
        // The turn dies: the ask future is dropped, closing its receiver.
        drop(ask);
        assert!(
            gate.pending().is_none(),
            "the dropped park is pruned from the queue"
        );
        assert_eq!(
            gate.pending_count(),
            0,
            "and the depth reports nothing live"
        );
        // The tool maps a Declined outcome onto the refusal constant.
        let double = ParkedGate::new();
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
            .with_question(Arc::clone(&double.gate) as Arc<dyn QuestionGate>);
        let handle =
            tokio::spawn(
                async move { Tool::run(&AskUserQuestionTool, &ctx, payload_json(1)).await },
            );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while double.parked.lock().expect("parked list").is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("park fires");
        let _resolved = double.gate.resolve(QuestionOutcome::Declined);
        let output = handle.await.expect("task joins").expect("tool completes");
        assert!(output.is_error);
        assert_eq!(output.text, QUESTION_DECLINED_TEXT);
    }

    #[tokio::test]
    async fn test_gate_concurrent_asks_queue_and_resolve_in_order() {
        // Queue revision (2026-10-23): a second live ask QUEUES instead of
        // displacing the first. The old replace discipline declined ask-1 the
        // instant ask-2 parked — a silent refusal of a question nobody had
        // been shown. Both now get their own answer.
        use futures::FutureExt as _;

        let parked: Arc<std::sync::Mutex<Vec<QuestionPayload>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&parked);
        let gate = ParkQuestionGate::new(Box::new(move |payload, _| {
            recorded.lock().expect("parked list").push(payload.clone());
        }));
        let payload = QuestionPayload::parse(&payload_json(1)).expect("valid");
        let mut first_ask = Box::pin(gate.ask("call-1", &payload));
        drive_until_parked(&mut first_ask, &parked).await;
        let mut second_ask = Box::pin(gate.ask("call-2", &payload));
        assert!(
            second_ask.as_mut().now_or_never().is_none(),
            "the second ask parks alongside the first"
        );
        assert!(
            first_ask.as_mut().now_or_never().is_none(),
            "the first ask is still waiting — it was NOT displaced"
        );
        assert_eq!(gate.pending_count(), 2, "both asks are queued");
        // The front (ask-1) answers first, in queue order.
        let _resolved = gate.resolve(QuestionOutcome::Answered {
            answers: vec![answered("Question 0?", "beta")],
            annotations: Vec::new(),
        });
        assert!(
            matches!(first_ask.await, QuestionOutcome::Answered { .. }),
            "the front ask resolves with the answer"
        );
        assert_eq!(gate.pending_count(), 1, "the second ask is promoted");
        let _resolved = gate.resolve(QuestionOutcome::Answered {
            answers: vec![answered("Question 0?", "gamma")],
            annotations: Vec::new(),
        });
        assert!(
            matches!(second_ask.await, QuestionOutcome::Answered { .. }),
            "the queued ask gets its own answer"
        );
        // And the tool maps a Declined outcome onto the refusal constant.
        let double = ParkedGate::new();
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
            .with_question(Arc::clone(&double.gate) as Arc<dyn QuestionGate>);
        let handle =
            tokio::spawn(
                async move { Tool::run(&AskUserQuestionTool, &ctx, payload_json(1)).await },
            );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while double.parked.lock().expect("parked list").is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("park fires");
        let _resolved = double.gate.resolve(QuestionOutcome::Declined);
        let output = handle.await.expect("task joins").expect("tool completes");
        assert!(output.is_error);
        assert_eq!(output.text, QUESTION_DECLINED_TEXT);
    }

    #[tokio::test]
    async fn test_question_gate_ignores_permission_modes() {
        // A permission gate set to deny everything does not suppress the
        // question: the ask parks regardless of the permission mode (the
        // question gate is independent of the approval plane; never's
        // would-ask denial only governs approvals).
        let deny_all = Arc::new(DenyAllGate);
        let double = ParkedGate::new();
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
            .with_permission(deny_all)
            .with_question(Arc::clone(&double.gate) as Arc<dyn QuestionGate>);
        let handle =
            tokio::spawn(
                async move { Tool::run(&AskUserQuestionTool, &ctx, payload_json(1)).await },
            );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while double.parked.lock().expect("parked list").is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the question parks despite the deny-all permission gate");
        let _resolved = double
            .gate
            .resolve(QuestionOutcome::Answered {
                answers: vec![answered("Question 0?", "beta")],
                annotations: Vec::new(),
            })
            .expect("park resolved");
        let output = handle.await.expect("task joins").expect("tool completes");
        assert!(!output.is_error, "answered despite deny-all permissions");
    }

    /// A permission gate that denies every evaluation.
    #[derive(Debug)]
    struct DenyAllGate;

    impl crate::toolkit::PermissionGate for DenyAllGate {
        fn evaluate(&self, _text: &str) -> shadow_execpolicy::PermissionVerdict {
            shadow_execpolicy::PermissionVerdict {
                decision: shadow_execpolicy::Decision::Deny,
                kind: shadow_execpolicy::PermissionKind::Command,
            }
        }
    }

    #[tokio::test]
    async fn test_question_park_exempt_from_exec_timeout() {
        // The per-call exec budget (50ms here) must not kill a parked
        // question: the exemption is DEFINITION-declared (`ToolDefinition::
        // parks_on_operator`, contract 189) — the orchestrator skips the
        // per-call timeout for the parking tool — so the answer lands long
        // past the budget without a timeout. The `asked` set is unrelated to
        // this exemption in production (only `emit_permission_events`
        // populates it, for bash/ssh), so it stays empty here too
        // (review fix TS-7).
        use crate::toolkit::ToolCallRequest;
        use crate::toolkit::orchestrator::{ResultLimits, ToolOrchestrator};

        let double = ParkedGate::new();
        let mut ctx = Arc::new(
            ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_question(Arc::clone(&double.gate) as Arc<dyn QuestionGate>),
        );
        Arc::get_mut(&mut ctx)
            .expect("unique arc")
            .set_timeout(std::time::Duration::from_millis(50));
        let registry = Arc::new(ToolRegistry::new());
        registry.register(Arc::new(AskUserQuestionTool));
        let orchestrator = ToolOrchestrator::new(Arc::clone(&registry), ResultLimits::default());
        let calls = vec![ToolCallRequest {
            call_id: "call-1".to_owned(),
            tool_name: "AskUserQuestion".to_owned(),
            arguments: payload_json(1),
            original_order: 0,
        }];
        let asked = std::collections::HashSet::from(["call-1".to_owned()]);
        let execute =
            tokio::spawn(async move { orchestrator.execute_asked(ctx, calls, &asked).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while double.parked.lock().expect("parked list").is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("park fires");
        // Wait far past the 50ms exec budget before answering.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let _resolved = double
            .gate
            .resolve(QuestionOutcome::Answered {
                answers: vec![answered("Question 0?", "alpha")],
                annotations: Vec::new(),
            })
            .expect("park resolved");
        let outcomes = execute.await.expect("orchestrator joins");
        assert_eq!(outcomes.len(), 1);
        assert!(
            outcomes[0].ok,
            "no TimedOut despite waiting past the budget"
        );
        match &outcomes[0].reference {
            shadow_protocol::ToolResultRef::Inline(text) => {
                assert!(text.starts_with("User has answered your questions: "));
            }
            other => panic!("expected inline result, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_gate_serializes_concurrent_asks() {
        // Two AskUserQuestion calls in one batch: the second enters its park
        // only after the first resolved — the is_concurrency_safe = false
        // serial barrier (CC's permission queue equivalent).
        use crate::toolkit::ToolCallRequest;
        use crate::toolkit::orchestrator::{ResultLimits, ToolOrchestrator};

        let (enter_tx, mut enter_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let gate = Arc::new(ParkQuestionGate::new(Box::new(move |_payload, call_id| {
            let _unused = enter_tx.send(call_id.to_owned());
        })));
        let ctx = Arc::new(
            ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_question(Arc::clone(&gate) as Arc<dyn QuestionGate>),
        );
        let registry = Arc::new(ToolRegistry::new());
        registry.register(Arc::new(AskUserQuestionTool));
        let orchestrator = ToolOrchestrator::new(Arc::clone(&registry), ResultLimits::default());
        let calls = vec![
            ToolCallRequest {
                call_id: "call-a".to_owned(),
                tool_name: "AskUserQuestion".to_owned(),
                arguments: payload_json(1),
                original_order: 0,
            },
            ToolCallRequest {
                call_id: "call-b".to_owned(),
                tool_name: "AskUserQuestion".to_owned(),
                arguments: payload_json(1),
                original_order: 1,
            },
        ];
        // The exemption is definition-declared (`parks_on_operator`,
        // contract 189) — NOT the asked set, which production fills only
        // with bash/ssh permission-event ids (review fix TS-7). An empty
        // asked set keeps the fixture on the shape production actually
        // drives; the parks still outlive any exec budget.
        let asked = std::collections::HashSet::new();
        let execute =
            tokio::spawn(async move { orchestrator.execute_asked(ctx, calls, &asked).await });
        // Resolve each ask AS it parks, in park order: the second park can
        // only arrive after the first resolved (the assertion under test).
        let first = enter_rx.recv().await.expect("first ask parks");
        let _resolved = gate.resolve_call(&first, QuestionOutcome::Declined);
        let second = enter_rx
            .recv()
            .await
            .expect("second ask parks after the first resolves");
        assert_ne!(first, second, "two distinct parks");
        let _resolved = gate.resolve_call(&second, QuestionOutcome::Declined);
        let outcomes = execute.await.expect("orchestrator joins");
        assert_eq!(outcomes.len(), 2);
        assert!(!outcomes[0].ok && !outcomes[1].ok, "both declined");
    }

    #[test]
    fn test_result_text_answered_verbatim() {
        // Lead constant, tail constant, and per-question "q"="a" pairs in
        // order — the CC mapToolResultToToolResultBlockParam shape.
        let text = answered_text(
            &[
                answered("Which DB?", "sqlite"),
                answered("Which port?", "8080"),
            ],
            &[],
        );
        assert!(
            text.starts_with("User has answered your questions: "),
            "lead verbatim: {text}"
        );
        assert!(
            text.ends_with(". You can now continue with the user's answers in mind."),
            "tail verbatim: {text}"
        );
        assert_eq!(
            text,
            "User has answered your questions: \
             \"Which DB?\"=\"sqlite\", \"Which port?\"=\"8080\". \
             You can now continue with the user's answers in mind."
        );
    }

    #[test]
    fn test_result_text_multiselect_join() {
        // A multi-select answer is pre-joined by the answering face: the
        // result text carries the comma-space join in navigation order.
        let text = answered_text(&[answered("Which features?", "fast, simple, cheap")], &[]);
        assert!(
            text.contains("\"Which features?\"=\"fast, simple, cheap\""),
            "joined answers ride the pair: {text}"
        );
    }

    #[test]
    fn test_result_text_annotations() {
        // The selected option's preview appends the `selected preview:`
        // segment; the Other box's residual text appends `user notes:` —
        // both CC verbatim segment prefixes.
        let text = answered_text(
            &[answered("Which layout?", "sidebar")],
            &[QuestionAnnotationEntry {
                question: "Which layout?".to_owned(),
                preview: Some("+----+\n| sb |\n+----+".to_owned()),
                notes: Some("keep it compact".to_owned()),
            }],
        );
        assert!(
            text.contains("\"Which layout?\"=\"sidebar\" selected preview:\n+----+\n| sb |\n+----+ user notes: keep it compact"),
            "annotation segments append in CC order: {text}"
        );
    }

    #[test]
    fn test_result_text_declined_verbatim() {
        assert_eq!(
            QUESTION_DECLINED_TEXT,
            "The user doesn't want to proceed with this tool use. The tool use was rejected \
             (eg. if it was a file edit, the new_string was NOT written to the file). STOP what \
             you are doing and wait for the user to tell you how to proceed."
        );
    }

    #[test]
    fn test_result_text_clarify_verbatim() {
        // Clarify = the reject-with-feedback prefix + the verbatim feedback
        // template; an unanswered question renders the no-answer marker.
        let payload = QuestionPayload::parse(&payload_json(2)).expect("valid");
        let feedback = clarify_feedback(&payload, &[answered("Question 0?", "alpha")]);
        assert!(
            feedback.starts_with("The user wants to clarify these questions.\n    This means they may have additional information"),
            "template head verbatim: {feedback}"
        );
        assert!(
            feedback.contains("- \"Question 0?\"\n  Answer: alpha"),
            "answered question listed: {feedback}"
        );
        assert!(
            feedback.contains("- \"Question 1?\"\n  (No answer provided)"),
            "unanswered question renders the marker: {feedback}"
        );
        let full = format!("{QUESTION_CLARIFY_PREFIX}{feedback}");
        assert!(full.starts_with("The user doesn't want to proceed with this tool use."));
        assert!(full.contains("the user said:\nThe user wants to clarify"));
    }

    #[test]
    fn test_tool_definition_shape() {
        // Wiring-level pins: name, concurrency barrier, cancel interrupt,
        // no external output (the answer is operator-authored).
        let definition = AskUserQuestionTool.definition();
        assert_eq!(definition.name, "AskUserQuestion");
        assert!(!definition.is_concurrency_safe);
        assert_eq!(definition.interrupt_behavior, InterruptBehavior::Cancel);
        assert!(!definition.external_output);
    }

    /// The registry fixture the description guard shares with the wiring
    /// tests (contract 189): the tool as `builtin_registry` registers it.
    #[test]
    fn test_ask_tool_description_available_via_registry() {
        let registry = crate::builtin::builtin_registry();
        let tool = registry.get("AskUserQuestion").expect("registered");
        assert!(
            tool.definition()
                .description
                .starts_with("Asks the user multiple choice questions"),
            "description begins with the CC one-liner"
        );
        assert!(tool.definition().description.contains("(Recommended)"));
        assert!(tool.definition().description.contains("Preview feature:"));
        assert!(!tool.definition().description.contains("Plan mode note"));
    }

    #[test]
    fn test_ask_definition_carries_park_attributes() {
        // The orchestration attributes live on the definition (the routing
        // source of truth): the park is operator-paced (timeout exemption)
        // and the tool is main-agent-only (subagent exclusion) — the
        // orchestrator and the subagent face read THESE, not tool names.
        let definition = AskUserQuestionTool.definition();
        assert!(
            definition.parks_on_operator,
            "the question park is exempt from the per-call timeout"
        );
        assert!(
            definition.main_agent_only,
            "the question tool never enters a subagent registry"
        );
    }

    #[tokio::test]
    async fn test_park_call_id_matches_tool_call_dispatch() {
        // Two batched AskUserQuestion calls (the serial barrier runs them in
        // original order): each park's correlation id is EXACTLY its own
        // ToolCall call_id, handed in by the orchestrator's dispatch point —
        // the direct pass that replaced bus sniffing (a lagged bus or the
        // batch's second ToolCall event can no longer mis-attribute ids),
        // and each park resolves by its own id.
        use crate::toolkit::ToolCallRequest;
        use crate::toolkit::orchestrator::{ResultLimits, ToolOrchestrator};

        let (enter_tx, mut enter_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let gate = Arc::new(ParkQuestionGate::new(Box::new(move |_payload, call_id| {
            let _unused = enter_tx.send(call_id.to_owned());
        })));
        let ctx = Arc::new(
            ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_question(Arc::clone(&gate) as Arc<dyn QuestionGate>),
        );
        let registry = Arc::new(ToolRegistry::new());
        registry.register(Arc::new(AskUserQuestionTool));
        let orchestrator = ToolOrchestrator::new(Arc::clone(&registry), ResultLimits::default());
        let calls = vec![
            ToolCallRequest {
                call_id: "call-a".to_owned(),
                tool_name: "AskUserQuestion".to_owned(),
                arguments: payload_json(1),
                original_order: 0,
            },
            ToolCallRequest {
                call_id: "call-b".to_owned(),
                tool_name: "AskUserQuestion".to_owned(),
                arguments: payload_json(1),
                original_order: 1,
            },
        ];
        let execute = tokio::spawn(async move {
            orchestrator
                .execute_asked(ctx, calls, &std::collections::HashSet::new())
                .await
        });
        // Resolve each ask AS it parks, in park order — the serial barrier
        // runs the second call only after the first resolves, so awaiting
        // the second park BEFORE resolving the first would deadlock the
        // test against its own barrier (and each park must resolve by its
        // OWN id, never the batch neighbor's).
        let first = enter_rx.recv().await.expect("first ask parks");
        assert_eq!(first, "call-a");
        assert!(
            gate.resolve_call("call-a", QuestionOutcome::Declined)
                .is_ok(),
            "the first park resolves by its own id"
        );
        let second = enter_rx
            .recv()
            .await
            .expect("second ask parks after the first resolves");
        assert_eq!(second, "call-b");
        assert!(
            gate.resolve_call("call-b", QuestionOutcome::Declined)
                .is_ok(),
            "the second park resolves by its own id"
        );
        let outcomes = execute.await.expect("orchestrator joins");
        assert_eq!(outcomes.len(), 2);
    }

    #[test]
    fn test_build_outcome_raw_semantics() {
        // The single-source assembly every face feeds: option-order join,
        // Other as answer element or residual notes, preview annotation on
        // an exact label match, and partial submission (absent questions
        // produce no entry).
        let payload = QuestionPayload::parse(&serde_json::json!({
            "questions": [
                {
                    "question": "Which layout?",
                    "header": "layout",
                    "options": [
                        { "label": "sidebar", "description": "d",
                          "preview": "+----+\n| sb |\n+----+" },
                        { "label": "stacked", "description": "d" }
                    ]
                },
                {
                    "question": "Which features?",
                    "header": "features",
                    "options": [
                        { "label": "fast", "description": "d" },
                        { "label": "simple", "description": "d" },
                        { "label": "cheap", "description": "d" }
                    ],
                    "multiSelect": true
                }
            ]
        }))
        .expect("valid");
        let raw = vec![
            RawQuestionAnswer {
                question: "Which layout?".to_owned(),
                // Arrival order reversed: the join still follows payload
                // option order.
                selected: vec!["stacked".to_owned(), "sidebar".to_owned()],
                other_selected: false,
                other_text: Some("keep it compact".to_owned()),
            },
            RawQuestionAnswer {
                question: "Which features?".to_owned(),
                selected: vec!["cheap".to_owned(), "fast".to_owned()],
                other_selected: true,
                other_text: Some("pg 14 support".to_owned()),
            },
        ];
        let QuestionOutcome::Answered {
            answers,
            annotations,
        } = build_outcome(&payload, &raw)
        else {
            panic!("raw answers assemble into an answered outcome");
        };
        assert_eq!(
            answers,
            vec![
                QuestionAnswer {
                    question: "Which layout?".to_owned(),
                    answer: "sidebar".to_owned(),
                },
                QuestionAnswer {
                    question: "Which features?".to_owned(),
                    answer: "fast, cheap, pg 14 support".to_owned(),
                },
            ],
            "single = the matched label, multi = option-order join plus Other"
        );
        assert_eq!(annotations.len(), 1, "only the layout question annotates");
        assert_eq!(
            annotations[0],
            QuestionAnnotationEntry {
                question: "Which layout?".to_owned(),
                preview: Some("+----+\n| sb |\n+----+".to_owned()),
                notes: Some("keep it compact".to_owned()),
            },
            "exact label match yields the preview; unconsumed Other text is notes"
        );

        // Single-select through Other: the trimmed text IS the answer, no
        // notes annotation for it.
        let raw_other = vec![RawQuestionAnswer {
            question: "Which layout?".to_owned(),
            selected: Vec::new(),
            other_selected: true,
            other_text: Some("  hybrid  ".to_owned()),
        }];
        let QuestionOutcome::Answered {
            answers,
            annotations,
        } = build_outcome(&payload, &raw_other)
        else {
            panic!("other-only answers assemble");
        };
        assert_eq!(
            answers[0].answer, "hybrid",
            "other text trims into the answer"
        );
        assert!(annotations.is_empty(), "a consumed Other leaves no notes");

        // Partial submission: an unanswered question is absent.
        let raw_partial = vec![RawQuestionAnswer {
            question: "Which features?".to_owned(),
            selected: vec!["fast".to_owned()],
            other_selected: false,
            other_text: None,
        }];
        let QuestionOutcome::Answered { answers, .. } = build_outcome(&payload, &raw_partial)
        else {
            panic!("partial answers assemble");
        };
        assert_eq!(answers.len(), 1, "the unanswered layout question is absent");
    }
}
