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
    QuestionPayload,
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
                if let Some(preview) = &annotation.annotation.preview {
                    parts.push(format!("selected preview:\n{preview}"));
                }
                if let Some(notes) = &annotation.annotation.notes {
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

/// Interactive question surface (contract 189): the tool's future parks on
/// [`QuestionGate::ask`] until the operator decides. Core defines only the
/// contract — each face installs its own gate (the TUI dialog gate, the rpc
/// notification gate, the serve frame gate); a headless assembly installs
/// nothing and the call fails with the no-interactive-user error. This is a
/// separate trait from [`super::ApprovalGate`] on purpose: Allow/Deny cannot
/// carry structured answers (CC backfills through permission `updatedInput`
/// for the same effect).
pub trait QuestionGate: Send + Sync + std::fmt::Debug {
    /// Presents the questions and resolves with the operator's outcome.
    fn ask<'a>(&'a self, payload: &'a QuestionPayload) -> BoxFuture<'a, QuestionOutcome>;
}

/// The park callback invoked when a question parks: receives the payload and
/// the park's correlation id (the `ToolCall` call_id when the event bus was
/// attached, a fallback token otherwise).
pub type QuestionNotify = Box<dyn Fn(&QuestionPayload, &str) + Send + Sync>;

/// One parked question: the resolution channel plus its correlation id and
/// payload.
struct ParkedQuestion {
    call_id: String,
    payload: QuestionPayload,
    sender: tokio::sync::oneshot::Sender<QuestionOutcome>,
}

/// The shared park-slot gate every face composes (contract 189): one slot —
/// the orchestrator serializes question calls behind the
/// `is_concurrency_safe = false` barrier, so at most one park exists at any
/// instant (the same single-slot invariant the approval gate relies on). The
/// correlation id is learned from the agent event bus: the `ToolCall` event
/// for this question is broadcast before the orchestrator runs the tool, so
/// draining the private receiver at park time yields the real call_id — which
/// is exactly the id the serve WebUI (rendering from the `ToolCall` frame)
/// answers with.
pub struct ParkQuestionGate {
    slot: std::sync::Mutex<Option<ParkedQuestion>>,
    notify: QuestionNotify,
    /// The gate's private bus subscription for call_id learning; attached
    /// after `AgentLoop` construction (`attach_bus`), before any turn runs.
    bus: std::sync::Mutex<Option<tokio::sync::broadcast::Receiver<shadow_protocol::Event>>>,
    /// Fallback park-token counter for the (unreachable-by-construction) case
    /// of a park with no bus attached.
    fallback: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for ParkQuestionGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The park callback and slot are closure/channel state with no
        // meaningful debug face; the parked-ness is the observable truth.
        let parked = self.slot.lock().expect("question slot lock").is_some();
        f.debug_struct("ParkQuestionGate")
            .field("parked", &parked)
            .finish_non_exhaustive()
    }
}

impl ParkQuestionGate {
    /// Creates a gate whose park callback is `notify`.
    #[must_use]
    pub fn new(notify: QuestionNotify) -> Self {
        Self {
            slot: std::sync::Mutex::new(None),
            notify,
            bus: std::sync::Mutex::new(None),
            fallback: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Attaches the event-bus subscription used for call_id learning. Must
    /// run before the first turn; the receiver is the gate's private one.
    pub fn attach_bus(&self, receiver: tokio::sync::broadcast::Receiver<shadow_protocol::Event>) {
        *self.bus.lock().expect("question bus lock") = Some(receiver);
    }

    /// The correlation id for a new park: the most recent unanswered
    /// `AskUserQuestion` `ToolCall` on the private bus subscription, or a
    /// fallback token when no bus is attached (tests, pre-assembly).
    fn next_call_id(&self) -> String {
        let mut bus = self.bus.lock().expect("question bus lock");
        let mut latest = None;
        if let Some(receiver) = bus.as_mut() {
            while let Ok(event) = receiver.try_recv() {
                if let shadow_protocol::EventKind::ToolCall {
                    call_id, tool_name, ..
                } = event.kind
                    && tool_name == ASK_USER_QUESTION_TOOL_NAME
                {
                    latest = Some(call_id);
                }
            }
        }
        latest.unwrap_or_else(|| {
            format!(
                "question-{}",
                self.fallback
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            )
        })
    }

    /// Resolves whatever is parked, whatever its id (the TUI face: the open
    /// dialog is the single routing source). Returns the resolved park's
    /// payload, or `None` when nothing was parked.
    pub fn resolve(&self, outcome: QuestionOutcome) -> Option<QuestionPayload> {
        let taken = self.slot.lock().expect("question slot lock").take();
        taken.map(|parked| {
            let _unused = parked.sender.send(outcome);
            parked.payload
        })
    }

    /// Resolves the park with the given correlation id (the rpc / serve
    /// faces). `Err` carries the operator-facing reason when no park matches
    /// — an unknown or stale call_id must not disturb a different in-flight
    /// park.
    pub fn resolve_call(&self, call_id: &str, outcome: QuestionOutcome) -> Result<(), String> {
        let mut slot = self.slot.lock().expect("question slot lock");
        match slot.as_ref() {
            Some(parked) if parked.call_id == call_id => {
                let parked = slot.take().expect("slot checked above");
                let _unused = parked.sender.send(outcome);
                Ok(())
            }
            Some(parked) => Err(format!(
                "call_id `{call_id}` does not match the parked question `{}`",
                parked.call_id
            )),
            None => Err(format!("no question is parked for call_id `{call_id}`")),
        }
    }
}

impl QuestionGate for ParkQuestionGate {
    fn ask<'a>(&'a self, payload: &'a QuestionPayload) -> BoxFuture<'a, QuestionOutcome> {
        Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let call_id = self.next_call_id();
            {
                let mut slot = self.slot.lock().expect("question slot lock");
                // Defensive, same discipline as the approval gate: the serial
                // barrier means the slot is free. A stale park (a dropped
                // future's slot never resolved) is declined by the
                // replacement — its receiver observes the send, a newer
                // orphan observes a dropped sender -> Declined below.
                if let Some(stale) = slot.replace(ParkedQuestion {
                    call_id: call_id.clone(),
                    payload: payload.clone(),
                    sender: tx,
                }) {
                    let _unused = stale.sender.send(QuestionOutcome::Declined);
                }
            }
            // Same critical section as the park, from the face's viewpoint:
            // the callback fires only after the slot exists.
            (self.notify)(payload, &call_id);
            // A dropped resolver (turn death, session teardown) resolves to
            // Declined: the question is refused when nobody can answer it.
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
            let Some(gate) = ctx.question.as_ref() else {
                return Ok(ToolOutput::error(NO_GATE_TEXT));
            };
            // The park races the owning turn's cancel flag (the
            // `approve_or_cancelled` discipline, contracts 153/169): a
            // cancelled turn declines its parked question instead of hanging
            // — a run task can never be left waiting on an unattended park.
            let cancelled = super::cancel_poller(ctx.cancel.get());
            let asked = gate.ask(&payload);
            let outcome = tokio::select! {
                outcome = asked => outcome,
                () = cancelled => QuestionOutcome::Declined,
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
        QuestionAnnotation, QuestionAnnotationEntry, QuestionAnswer, QuestionOutcome,
        QuestionPayload,
    };

    use super::{QUESTION_CLARIFY_PREFIX, QUESTION_DECLINED_TEXT, answered_text, clarify_feedback};
    use crate::tools::{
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
    async fn test_gate_dropped_park_declines() {
        // A park whose resolver goes away resolves as Declined — the refusal
        // a question gets when nobody can answer it anymore. Two paths: the
        // slot being replaced by a newer park declines the stale one, and a
        // Declined outcome maps onto the CC refusal constant.
        use futures::FutureExt as _;

        let parked: Arc<std::sync::Mutex<Vec<QuestionPayload>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&parked);
        let gate = ParkQuestionGate::new(Box::new(move |payload, _| {
            recorded.lock().expect("parked list").push(payload.clone());
        }));
        let payload = QuestionPayload::parse(&payload_json(1)).expect("valid");
        let mut stale_ask = Box::pin(gate.ask(&payload));
        drive_until_parked(&mut stale_ask, &parked).await;
        // The second park replaces the first slot: the stale sender receives
        // Declined (the defensive replace discipline the approval gate uses).
        let mut second_ask = Box::pin(gate.ask(&payload));
        assert!(
            second_ask.as_mut().now_or_never().is_none(),
            "the second ask parks (pending) after replacing the stale slot"
        );
        let _resolved = gate.resolve(QuestionOutcome::Answered {
            answers: vec![answered("Question 0?", "beta")],
            annotations: Vec::new(),
        });
        assert_eq!(
            stale_ask.await,
            QuestionOutcome::Declined,
            "the replaced park declines"
        );
        assert!(
            matches!(second_ask.await, QuestionOutcome::Answered { .. }),
            "the live park resolves with its own outcome"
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

    impl crate::tools::PermissionGate for DenyAllGate {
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
        // question: the call id rides the asked set — the same exemption the
        // ask-gated approval park uses — and the answer lands long past the
        // budget without a timeout.
        use crate::tools::ToolCallRequest;
        use crate::tools::orchestrator::{ResultLimits, ToolOrchestrator};

        let double = ParkedGate::new();
        let mut ctx = Arc::new(
            ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_question(Arc::clone(&double.gate) as Arc<dyn QuestionGate>),
        );
        Arc::get_mut(&mut ctx).expect("unique arc").timeout = std::time::Duration::from_millis(50);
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
        use crate::tools::ToolCallRequest;
        use crate::tools::orchestrator::{ResultLimits, ToolOrchestrator};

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
        // The asked set mirrors the turn wiring (contract 189): question ids
        // ride the per-call-timeout exemption, so the parks outlive any
        // exec budget while the barrier serializes them.
        let asked = std::collections::HashSet::from(["call-a".to_owned(), "call-b".to_owned()]);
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
                annotation: QuestionAnnotation {
                    preview: Some("+----+\n| sb |\n+----+".to_owned()),
                    notes: Some("keep it compact".to_owned()),
                },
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
        let registry = crate::tooling::builtin_registry();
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
}
