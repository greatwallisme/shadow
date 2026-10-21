//! The live subagent run view (contract 213): the in-process per-subagent
//! event buffer plus the modal view state that renders it.
//!
//! The buffer is filled from the SAME events the apply path already
//! receives (contract 187 live forwarding) — every origin-bearing event is
//! projected into semantic faces here, so the view is pure presentation
//! over data the TUI already holds: no file IO, no core changes, no new
//! wire vocabulary. Faces carry no color; the renderer maps them onto the
//! palette at draw time (the same Model/render split every timeline block
//! uses).

use std::collections::VecDeque;

use crossterm::event::{KeyCode, KeyModifiers};

use super::{Event, EventKind, tool_arg_summary};

/// How many visible events one subagent's stream buffer keeps. A long
/// running child must never grow the model without bound, and the view is
/// a LIVE surface — the newest history is the part an operator reads.
/// 4096 covers every run observed in practice many times over; raising it
/// costs memory per child, lowering it truncates long delegations.
pub const SUBAGENT_STREAM_CAP: usize = 4096;

/// How many bytes one merged [`StreamFace::Text`] block may hold before
/// the merge breaks and a new block starts (review fix): consecutive text
/// merging into ONE block is what keeps a delta stream readable, but the
/// cap counts blocks — a text-only run would grow a single unbounded
/// `String` and never trigger it. 64 KiB is an order of magnitude above
/// any screen the operator reads at once and bounds the worst case.
pub const SUBAGENT_TEXT_MERGE_MAX: usize = 64 * 1024;

/// How many subagents keep a stream at once. The per-subagent cap bounds
/// each stream; this one bounds the map, so a session that fans out
/// thousands of delegations cannot accumulate thousands of live buffers.
/// Eviction is oldest-inserted (the vec's natural scan order).
pub const SUBAGENT_STREAM_MAP_CAP: usize = 128;

/// How many bytes of face text one subagent's stream buffer keeps
/// (2026-10-21 memory fix). The block caps above bound COUNTS, and their
/// product (4096 blocks x 64 KiB) allowed a single stream to reach 256 MiB.
/// The buffer is a live tail; the complete transcript is the child's run log
/// on disk, which the view and the expanded card hydrate from on open.
pub const SUBAGENT_STREAM_BYTES_CAP: usize = 1024 * 1024;

/// How many bytes ALL subagent stream buffers keep together (2026-10-21):
/// a wide fan-out evicts its oldest streams past this, the same oldest-first
/// order [`SUBAGENT_STREAM_MAP_CAP`] uses.
pub const SUBAGENT_STREAMS_TOTAL_BYTES_CAP: usize = 8 * 1024 * 1024;

/// How many TRAILING stream blocks the live view unfolds per frame
/// (2026-10-20). The buffer keeps up to [`SUBAGENT_STREAM_CAP`] blocks so a
/// late-open hydration can replay a whole run, but unfolding EVERY block
/// into `Line`s and word-wrapping them on every repaint is what let the view
/// fall behind the event bus: a 53-minute delegation held 408 blocks / 2.1 MB
/// of reasoning (~13k folded rows), so each repaint re-laid-out the entire
/// history and the consumer never caught up. Painting a bounded tail keeps
/// per-frame work O(window) while follow mode still shows the newest lines.
pub const SUBAGENT_VIEW_PAINT_BLOCKS: usize = 96;

/// The stop request's operator-facing state inside the view (2026-10-20).
/// `x` used to report ONLY through the main timeline, so an operator looking
/// at the modal saw nothing happen. The view now carries the
/// requested/finished face itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StopRequestState {
    /// No stop requested for the selected row in this view session.
    #[default]
    Idle,
    /// `x` was pressed and the runner accepted the id: the child ends at its
    /// next checkpoint (a request, never an outcome).
    Requested,
    /// The runner had no live delegation under that id (already finished).
    NotRunning,
    /// No runner exists on this entry point (a bare embedder / test double).
    Unavailable,
}

impl StopRequestState {
    /// The footer's stop face, or empty when nothing was requested (an idle
    /// view must never claim a stop happened).
    #[must_use]
    pub fn footer_text(self) -> &'static str {
        match self {
            Self::Idle => "",
            Self::Requested => "stopping the selected delegation (ends at its next checkpoint)",
            Self::NotRunning => "that delegation is not running any more",
            Self::Unavailable => "stop is unavailable on this entry point",
        }
    }
}

/// One buffered subagent event projected into its operator-facing face.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamFace {
    /// Assistant output text (rendered as the body; consecutive text
    /// events merge into one block so a delta stream reads as prose).
    Text(String),
    /// The child's chain of thought (2026-10-19 revision): a separate face
    /// from [`Self::Text`] so the view can render it dim and italic exactly
    /// like the parent timeline's reasoning block, and so consecutive
    /// reasoning merges into its own block instead of bleeding into the
    /// assistant prose. Before this face every child `ReasoningDelta` fell
    /// through the projection's `_` arm: the view showed a delegation's 287
    /// tool calls and not one line of what it was thinking.
    Reasoning(String),
    /// A tool invocation line.
    Action { tool: String, summary: String },
    /// A tool result line (`ok` / `failed`).
    Result { tool: String, ok: bool },
    /// A lifecycle line (start / stop / the usage rollup), dim.
    Lifecycle(String),
    /// A failure face: an `Error` event, rendered red.
    Failure(String),
}

/// One buffered event; the renderer unfolds its face into one or more
/// lines at draw time. `ts` is the STARTING event's emit timestamp: the
/// identity the log-merge (contract 213 revision) aligns on — a buffered
/// block older than the run log's cursor is already persisted, one newer
/// exists only in the buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamBlock {
    pub face: StreamFace,
    pub ts: chrono::DateTime<chrono::Utc>,
}

/// The per-subagent stream buffer: projected events in arrival order,
/// bounded to [`SUBAGENT_STREAM_CAP`] blocks (oldest dropped) and to
/// [`SUBAGENT_TEXT_MERGE_MAX`] bytes per merged text block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentStream {
    pub blocks: VecDeque<StreamBlock>,
    /// The face-text bytes the blocks hold, kept in step with every push,
    /// merge and eviction.
    bytes: usize,
}

impl SubagentStream {
    /// Projects one event and buffers it when visible. Kinds outside the
    /// visible set (usage ticks, debug traces, cache guards, parent
    /// alerts) are NOT buffered — the view shows what the child did, not
    /// the harness's accounting noise. Returns whether it was recorded.
    pub fn record(&mut self, event: &Event) -> bool {
        let Some(face) = project_face(&event.kind) else {
            return false;
        };
        self.push_face(face, event.ts);
        true
    }

    /// Appends one already-projected face, merging consecutive faces of the
    /// SAME kind so a `TextDelta` stream reads as prose and a
    /// `ReasoningDelta` stream reads as one thought — until the merge
    /// bound, so a text-only run splits into bounded blocks rather than
    /// growing one unbounded `String`. Reasoning never merges into text (or
    /// the reverse): the two render with different styling, so a shared
    /// block would lose the boundary.
    pub fn push_face(&mut self, face: StreamFace, ts: chrono::DateTime<chrono::Utc>) {
        if let Some(last) = self.blocks.back_mut() {
            let merged = match (&face, &mut last.face) {
                (StreamFace::Text(incoming), StreamFace::Text(held))
                | (StreamFace::Reasoning(incoming), StreamFace::Reasoning(held))
                    if held.len() + incoming.len() <= SUBAGENT_TEXT_MERGE_MAX =>
                {
                    held.push_str(incoming);
                    true
                }
                _ => false,
            };
            if merged {
                self.bytes += face_bytes(&face);
                self.enforce_cap();
                return;
            }
        }
        self.bytes += face_bytes(&face);
        self.blocks.push_back(StreamBlock { face, ts });
        self.enforce_cap();
    }

    /// Drops the oldest blocks past the per-child block and byte caps. The
    /// newest block always survives: a single block past the byte cap keeps
    /// its trailing bytes only (char-boundary aligned).
    fn enforce_cap(&mut self) {
        while self.blocks.len() > SUBAGENT_STREAM_CAP
            || (self.bytes > SUBAGENT_STREAM_BYTES_CAP && self.blocks.len() > 1)
        {
            if let Some(dropped) = self.blocks.pop_front() {
                self.bytes = self.bytes.saturating_sub(face_bytes(&dropped.face));
            }
        }
        if self.bytes > SUBAGENT_STREAM_BYTES_CAP
            && let Some(last) = self.blocks.back_mut()
            && let StreamFace::Text(text) | StreamFace::Reasoning(text) = &mut last.face
        {
            let excess = self.bytes - SUBAGENT_STREAM_BYTES_CAP;
            let mut cut = excess.min(text.len());
            while !text.is_char_boundary(cut) {
                cut += 1;
            }
            text.drain(..cut);
            self.bytes -= cut;
        }
    }

    /// The face-text bytes this stream holds.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// How many blocks this stream currently holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether the stream holds no blocks.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
}

/// The text bytes one face holds (the byte-cap accounting unit).
fn face_bytes(face: &StreamFace) -> usize {
    match face {
        StreamFace::Text(text)
        | StreamFace::Reasoning(text)
        | StreamFace::Lifecycle(text)
        | StreamFace::Failure(text) => text.len(),
        StreamFace::Action { tool, summary } => tool.len() + summary.len(),
        StreamFace::Result { tool, .. } => tool.len(),
    }
}

/// The projection single source (contract 213 decision "渲染投影"): one
/// arm per visible vocabulary entry, `None` for everything the view does
/// not show.
#[must_use]
pub(crate) fn project_face(kind: &EventKind) -> Option<StreamFace> {
    match kind {
        EventKind::TextDelta { text, .. } | EventKind::AssistantText { text, .. } => {
            (!text.is_empty()).then(|| StreamFace::Text(text.clone()))
        }
        // The child's chain of thought (2026-10-19 revision, contract 213):
        // both wire forms project, like the parent timeline's two arms. The
        // empty-delta guard matches `apply_reasoning_delta` — an empty frame
        // must not open a blank block.
        EventKind::ReasoningDelta { text } | EventKind::ReasoningText { text } => {
            (!text.is_empty()).then(|| StreamFace::Reasoning(text.clone()))
        }
        EventKind::ToolCall {
            tool_name,
            arguments,
            ..
        } => Some(StreamFace::Action {
            tool: tool_name.clone(),
            summary: tool_arg_summary(tool_name, arguments),
        }),
        EventKind::ToolResult { tool_name, ok, .. } => Some(StreamFace::Result {
            tool: tool_name.clone().unwrap_or_default(),
            ok: *ok,
        }),
        EventKind::Error { kind, message } => {
            Some(StreamFace::Failure(format!("{kind}: {message}")))
        }
        EventKind::SubagentStart { agent_name, .. } => {
            Some(StreamFace::Lifecycle(format!("start {agent_name}")))
        }
        EventKind::SubagentStop { ok, .. } => Some(StreamFace::Lifecycle(format!(
            "stop {}",
            if *ok { "ok" } else { "failed" }
        ))),
        EventKind::SubagentUsage {
            completion_tokens,
            duration_ms,
            rounds,
            ..
        } => Some(StreamFace::Lifecycle(format!(
            "{completion_tokens} output tokens · {rounds} rounds · {:.1}s",
            f64::from(u32::try_from(*duration_ms).unwrap_or(u32::MAX)) / 1000.0
        ))),
        _ => None,
    }
}

/// One selectable row of the view: the owning card's subagent row snapshot
/// taken at open time (id + the card's own label).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentViewRow {
    pub subagent_id: String,
    pub label: String,
}

/// The plain-text projection of one stream face (REQ-SHADOW-038-TUI): the
/// exact visible text the live-view overlay colors (`push_stream_face`) and
/// the expanded task card's activity tails render, so the two faces cannot
/// drift — the card tail is a slice of the same vocabulary the view shows.
/// Markers ride the text (`●` actions, `⎿` results); only color differs
/// between the two consumers.
#[must_use]
pub fn stream_face_lines(face: &StreamFace) -> Vec<String> {
    match face {
        StreamFace::Text(text) => text.lines().map(str::to_owned).collect(),
        // The parent timeline's reasoning vocabulary (contract 137/140): the
        // `✻ ` head marker and the two-space continuation indent, so the
        // child's thought reads the same in the view as in the timeline.
        StreamFace::Reasoning(text) => reasoning_face_lines(text),
        StreamFace::Action { tool, summary } => {
            let mut line = format!("\u{25cf} {tool}");
            if !summary.is_empty() {
                line.push(' ');
                line.push_str(summary);
            }
            vec![line]
        }
        StreamFace::Result { tool, ok } => {
            vec![format!(
                "\u{23bf} {tool} {}",
                if *ok { "ok" } else { "failed" }
            )]
        }
        StreamFace::Lifecycle(text) | StreamFace::Failure(text) => vec![text.clone()],
    }
}

/// The rendered line count of one stream face (REQ-SHADOW-038-TUI): the unit
/// the expanded task card's activity tail is capped and elided in. A byte
/// scan only — no line strings are built — so measuring a tail over large
/// hidden [`StreamFace::Text`] blocks stays cheap.
#[must_use]
pub fn face_line_count(face: &StreamFace) -> usize {
    match face {
        StreamFace::Text(text) => text.lines().count(),
        StreamFace::Reasoning(text) => reasoning_face_lines(text).len(),
        StreamFace::Action { .. }
        | StreamFace::Result { .. }
        | StreamFace::Lifecycle(_)
        | StreamFace::Failure(_) => 1,
    }
}

/// The plain-text rows of one reasoning face. Shares the parent timeline's
/// row grammar (`✻ ` head, two-space continuation, blank line for a blank
/// source line) without sharing its `Model`-bound cache: the stream buffer
/// already bounds and merges the source, so this projection is per-draw and
/// cheap.
pub(crate) fn reasoning_face_lines(source: &str) -> Vec<String> {
    if source.is_empty() {
        return Vec::new();
    }
    source
        .lines()
        .enumerate()
        .map(|(index, line)| {
            if index == 0 {
                format!("\u{273b} {line}")
            } else if line.trim().is_empty() {
                String::new()
            } else {
                format!("  {line}")
            }
        })
        .collect()
}

/// The open subagent live view (contract 213): which rows the owning task
/// card offered, the selected row, the scroll offset and the follow flag.
/// Pure display + navigation state — the buffers live on the model, every
/// decision stays with the loop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentViewPanel {
    /// The owning card's rows, card order (oldest first).
    pub rows: Vec<SubagentViewRow>,
    /// The selected row index over `rows`.
    pub selected: usize,
    /// The top-line scroll offset used while NOT following; the renderer
    /// clamps it against the real content height every frame.
    pub scroll: usize,
    /// Whether the view tracks the newest line (the open-time default).
    /// A manual scroll up takes over; scrolling back to the bottom
    /// re-arms it (resolved by the renderer against the clamped offset).
    pub follow: bool,
    /// The memoized wrapped-row total (third-party review 2026-10-05, tui
    /// NT-2): the renderer re-folded EVERY buffered line EVERY frame to
    /// compute the scroll bound. The cache keys on the content width and a
    /// cheap stream signature (block count + last text byte length), and
    /// the renderer recomputes only on a miss — an append or a resize —
    /// instead of O(buffer) folding per frame.
    pub wrapped_rows_memo: Option<WrappedRowsMemo>,
    /// The stop request's face for the selected row (2026-10-20): `x` used
    /// to report only on the main timeline, invisible from inside the modal.
    pub stop_state: StopRequestState,
}

/// The cache key + value of the wrapped-row total behind the live view's
/// scroll bound. See [`SubagentViewPanel::wrapped_rows_memo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrappedRowsMemo {
    /// The content width the rows were folded at.
    pub width: usize,
    /// The stream signature: block count and the LAST block's text byte
    /// length — an append changes one of the two; a resize changes width.
    pub signature: u64,
    /// The folded row total the signature was computed at.
    pub total_rows: usize,
}

impl SubagentViewPanel {
    /// The selected row, when one exists.
    #[must_use]
    pub fn selected_row(&self) -> Option<&SubagentViewRow> {
        self.rows.get(self.selected)
    }

    /// Scrolls one line up: a manual scroll takes over from follow mode.
    pub fn scroll_up(&mut self) {
        self.follow = false;
        self.scroll = self.scroll.saturating_sub(1);
    }

    /// Scrolls one line down. Bottom detection needs the content height,
    /// which only the render pass knows — the renderer re-arms follow
    /// when the clamped offset reaches the bottom.
    pub fn scroll_down(&mut self) {
        if !self.follow {
            self.scroll = self.scroll.saturating_add(1);
        }
    }

    /// Scrolls a page (the main timeline's PageUp/PageDown step of 5).
    pub fn page(&mut self, delta: i16) {
        if delta < 0 {
            self.follow = false;
            self.scroll = self.scroll.saturating_sub(delta.unsigned_abs().into());
        } else if !self.follow {
            self.scroll = self
                .scroll
                .saturating_add(usize::from(delta.unsigned_abs()));
        }
    }

    /// Moves to the next row of the owning card, wrapping (the family's
    /// move_down discipline), and re-anchors the scroll at follow mode.
    pub fn switch_next(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.rows.len();
        self.scroll = 0;
        self.follow = true;
        // The stop face belongs to the row that was selected when `x` was
        // pressed; carrying it across a switch would attribute one
        // delegation's stop to another (2026-10-20).
        self.stop_state = StopRequestState::Idle;
        // The memo keys on (width, stream signature) only (third-party
        // review 2026-10-05 batch-review finding): two agents with equal
        // block counts and equal last-block lengths collide, and the new
        // agent's scroll bound would ride the PREVIOUS agent's folded-row
        // total. An agent switch invalidates it outright.
        self.wrapped_rows_memo = None;
    }
}

/// One classified key for the open view (contract 213): presses only —
/// releases never navigate (the family discipline). Every other key
/// classifies as `None` and is swallowed by the loop while the view is
/// open, so the modal can never leak typing into the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentViewKey {
    /// Scroll one line up (leaves follow mode).
    Up,
    /// Scroll one line down.
    Down,
    /// Scroll a page up.
    PageUp,
    /// Scroll a page down.
    PageDown,
    /// Move to the next row of the owning card (Tab).
    Switch,
    /// Request a stop for the SELECTED row's delegation (`x`,
    /// 2026-10-20). The view only reports the intent: the host holds the
    /// runner and decides what a stop means, so the render layer keeps its
    /// no-business-logic boundary.
    StopSelected,
    /// Close the view (Esc / Ctrl-C — the can-never-trap guarantee — or
    /// Ctrl-R again, the toggle).
    Close,
}

/// Classifies one terminal event against the view's keys (contract 213).
#[must_use]
pub fn subagent_view_key(event: &crossterm::event::Event) -> Option<SubagentViewKey> {
    let crossterm::event::Event::Key(key) = event else {
        return None;
    };
    if key.kind != crossterm::event::KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Up => Some(SubagentViewKey::Up),
        KeyCode::Down => Some(SubagentViewKey::Down),
        KeyCode::PageUp => Some(SubagentViewKey::PageUp),
        KeyCode::PageDown => Some(SubagentViewKey::PageDown),
        KeyCode::Tab => Some(SubagentViewKey::Switch),
        // `x` stops the selected delegation (2026-10-20). A bare letter is
        // safe here: the view swallows every unlisted key already, so no
        // typing can reach the editor while it is open.
        KeyCode::Char('x') => Some(SubagentViewKey::StopSelected),
        KeyCode::Esc => Some(SubagentViewKey::Close),
        KeyCode::Char('c' | 'r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(SubagentViewKey::Close)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SUBAGENT_STREAM_BYTES_CAP, SUBAGENT_STREAM_CAP, SUBAGENT_TEXT_MERGE_MAX, StreamFace,
        SubagentStream, SubagentViewKey, face_bytes, face_line_count, project_face,
        stream_face_lines, subagent_view_key,
    };
    use crate::render::{Event, EventKind};
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

    fn key(code: KeyCode, modifiers: KeyModifiers) -> crossterm::event::Event {
        crossterm::event::Event::Key(KeyEvent::new_with_kind(
            code,
            modifiers,
            KeyEventKind::Press,
        ))
    }

    /// A distinct fixed ts (the identity the log-merge aligns on).
    fn fixed_ts(index: u64) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(i64::try_from(index).unwrap_or(i64::MAX), 0)
            .expect("fixed epoch ts parses")
    }

    /// One recorded event at that ts.
    fn ev(index: u64, kind: EventKind) -> Event {
        Event {
            seq: index,
            ts: fixed_ts(index),
            turn_id: "child-1".to_owned(),
            kind,
            origin: None,
        }
    }

    #[test]
    fn test_projection_covers_the_visible_vocabulary() {
        // The visible set: text / reasoning / tool call / tool result /
        // error / the three lifecycle kinds. Everything else is accounting
        // noise. Reasoning joins the set on 2026-10-19: it was silently
        // dropped, so a child that thought for minutes showed only tools.
        let visible = [
            EventKind::TextDelta {
                index: 0,
                text: "hi".to_owned(),
            },
            EventKind::ReasoningDelta {
                text: "thinking".to_owned(),
            },
            EventKind::ReasoningText {
                text: "thinking".to_owned(),
            },
            EventKind::ToolCall {
                call_id: "c".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({"command": "ls"}),
            },
            EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "c".to_owned(),
                ok: false,
                tool_name: Some("bash".to_owned()),
                budget_kind: None,
                reference: shadow_protocol::ToolResultRef::Inline("boom".to_owned()),
            },
            EventKind::Error {
                kind: "provider".to_owned(),
                message: "boom".to_owned(),
            },
            EventKind::SubagentStart {
                agent_name: "worker".to_owned(),
                subagent_id: "s".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
            EventKind::SubagentStop {
                subagent_id: "s".to_owned(),
                ok: true,
            },
            EventKind::SubagentUsage {
                prompt_cache_hit_tokens: 0,
                prompt_cache_miss_tokens: 0,
                completion_tokens: 12,
                duration_ms: 1500,
                rounds: 3,
            },
        ];
        for kind in &visible {
            assert!(project_face(kind).is_some(), "must project: {kind:?}");
        }
        let noise = [
            EventKind::SubagentCacheGuard {
                agent_name: "worker".to_owned(),
                previous: 1,
                current: 2,
            },
            EventKind::DebugTrace {
                category: "http".to_owned(),
                message: "x".to_owned(),
            },
        ];
        for kind in &noise {
            assert!(project_face(kind).is_none(), "must stay noise: {kind:?}");
        }
    }

    #[test]
    fn test_text_faces_merge_into_prose() {
        let mut stream = SubagentStream::default();
        let mut index = 0u64;
        for text in ["Hello ", "world", "\nnext line"] {
            index += 1;
            assert!(stream.record(&ev(
                index,
                EventKind::TextDelta {
                    index: 0,
                    text: text.to_owned(),
                }
            )));
        }
        assert_eq!(stream.len(), 1, "consecutive text merges into one block");
        let Some(StreamFace::Text(held)) = stream.blocks.front().map(|b| &b.face) else {
            panic!("text face expected");
        };
        assert_eq!(held, "Hello world\nnext line");
        // The merged block keeps its STARTING event's ts (the merge identity).
        assert_eq!(stream.blocks.front().map(|b| b.ts), Some(fixed_ts(1)));
        // A tool call breaks the merge: the next text starts a new block.
        index += 1;
        assert!(stream.record(&ev(
            index,
            EventKind::ToolCall {
                call_id: "c".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({}),
            }
        )));
        index += 1;
        assert!(stream.record(&ev(
            index,
            EventKind::TextDelta {
                index: 1,
                text: "after".to_owned(),
            }
        )));
        assert_eq!(stream.len(), 3);
    }

    #[test]
    fn test_reasoning_faces_merge_and_stay_separate_from_text() {
        // 2026-10-19: a child's chain of thought is a visible face and
        // merges like text — but never INTO the text block, because the two
        // render with different styling and a shared block would erase the
        // boundary.
        let mut stream = SubagentStream::default();
        assert!(stream.record(&ev(
            1,
            EventKind::ReasoningDelta {
                text: "first ".to_owned(),
            }
        )));
        assert!(stream.record(&ev(
            2,
            EventKind::ReasoningDelta {
                text: "thought".to_owned(),
            }
        )));
        assert_eq!(stream.len(), 1, "consecutive reasoning merges");
        assert_eq!(
            stream.blocks.front().map(|block| &block.face),
            Some(&StreamFace::Reasoning("first thought".to_owned())),
            "the merged block holds the whole thought"
        );
        // Assistant text after reasoning opens its own block.
        assert!(stream.record(&ev(
            3,
            EventKind::TextDelta {
                index: 0,
                text: "answer".to_owned(),
            }
        )));
        assert_eq!(stream.len(), 2, "reasoning and text never share a block");
        assert_eq!(
            stream.blocks.back().map(|block| &block.face),
            Some(&StreamFace::Text("answer".to_owned()))
        );
        // The whole-block replay form folds the same way.
        assert!(stream.record(&ev(
            4,
            EventKind::ReasoningText {
                text: "again".to_owned(),
            }
        )));
        assert_eq!(stream.len(), 3, "the replay form reopens reasoning");
    }

    #[test]
    fn test_reasoning_face_renders_the_timeline_grammar() {
        // The view's reasoning rows carry the same `✻ ` head and two-space
        // continuation the parent timeline uses (contract 137), plus the
        // blank-line pass-through.
        let lines = stream_face_lines(&StreamFace::Reasoning(
            "first line\n\nsecond line".to_owned(),
        ));
        assert_eq!(
            lines,
            vec![
                "\u{273b} first line".to_owned(),
                String::new(),
                "  second line".to_owned(),
            ]
        );
        assert_eq!(
            face_line_count(&StreamFace::Reasoning("a\nb".to_owned())),
            2
        );
    }

    #[test]
    fn test_merged_text_block_is_byte_bounded() {
        // The merge bound (review fix): a text-only run splits into blocks
        // once one block reaches SUBAGENT_TEXT_MERGE_MAX bytes — the buffer
        // never grows one unbounded String.
        let mut stream = SubagentStream::default();
        let chunk = "x".repeat(4096);
        let total = u64::try_from(SUBAGENT_TEXT_MERGE_MAX / chunk.len() + 4).unwrap_or(u64::MAX);
        for index in 0..total {
            stream.record(&ev(
                index,
                EventKind::TextDelta {
                    index: u32::try_from(index).unwrap_or(u32::MAX),
                    text: chunk.clone(),
                },
            ));
        }
        assert!(
            stream.len() >= 2,
            "the merge breaks at the byte bound: {} blocks",
            stream.len()
        );
        let first_len = stream
            .blocks
            .front()
            .map(|b| match &b.face {
                StreamFace::Text(text) => text.len(),
                _ => 0,
            })
            .unwrap_or_default();
        assert!(
            first_len <= SUBAGENT_TEXT_MERGE_MAX,
            "no merged block exceeds the bound: {first_len}"
        );
    }

    #[test]
    fn test_stream_buffer_is_byte_bounded_and_keeps_the_newest_text() {
        // 2026-10-21 memory fix: the block caps alone allowed 256 MiB per
        // stream. A long run stays under the byte cap, the byte count is
        // exact, and the newest text survives (the view is a live tail).
        let mut stream = SubagentStream::default();
        let chunk = "y".repeat(8192);
        for index in 0..2000u64 {
            stream.record(&ev(
                index,
                EventKind::ReasoningDelta {
                    text: format!("{chunk}{index:06}"),
                },
            ));
        }
        assert!(
            stream.bytes() <= SUBAGENT_STREAM_BYTES_CAP,
            "held {} bytes",
            stream.bytes()
        );
        let counted: usize = stream
            .blocks
            .iter()
            .map(|block| face_bytes(&block.face))
            .sum();
        assert_eq!(counted, stream.bytes(), "the byte count tracks the blocks");
        let Some(StreamFace::Reasoning(last)) = stream.blocks.back().map(|b| &b.face) else {
            panic!("reasoning face expected");
        };
        assert!(last.ends_with("001999"), "the newest fragment survives");
    }

    #[test]
    fn test_single_oversized_fragment_keeps_its_tail_on_a_char_boundary() {
        // A fragment larger than the whole budget keeps its trailing bytes,
        // cut on a UTF-8 boundary (multi-byte text must never panic).
        let mut stream = SubagentStream::default();
        let text = "\u{4e2d}".repeat(SUBAGENT_STREAM_BYTES_CAP);
        stream.record(&ev(0, EventKind::ReasoningDelta { text }));
        assert!(stream.bytes() <= SUBAGENT_STREAM_BYTES_CAP);
        let Some(StreamFace::Reasoning(kept)) = stream.blocks.back().map(|b| &b.face) else {
            panic!("reasoning face expected");
        };
        assert!(kept.chars().all(|c| c == '\u{4e2d}'), "no split character");
        assert_eq!(kept.len(), stream.bytes());
    }

    #[test]
    fn test_stream_buffer_is_bounded_to_cap() {
        let mut stream = SubagentStream::default();
        let total = u64::try_from(SUBAGENT_STREAM_CAP + 1000).unwrap_or(u64::MAX);
        for index in 0..total {
            stream.record(&ev(
                index,
                EventKind::ToolCall {
                    call_id: format!("c{index}"),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({}),
                },
            ));
        }
        assert_eq!(stream.len(), SUBAGENT_STREAM_CAP);
        // The oldest blocks were dropped: the front block is the
        // (cap)th call, not the first one.
        let Some(StreamFace::Action { tool, .. }) = stream.blocks.front().map(|b| &b.face) else {
            panic!("action face expected");
        };
        assert_eq!(tool, "bash");
    }

    #[test]
    fn test_key_classification_and_swallowed_typing() {
        assert_eq!(
            subagent_view_key(&key(KeyCode::Up, KeyModifiers::NONE)),
            Some(SubagentViewKey::Up)
        );
        assert_eq!(
            subagent_view_key(&key(KeyCode::PageDown, KeyModifiers::NONE)),
            Some(SubagentViewKey::PageDown)
        );
        assert_eq!(
            subagent_view_key(&key(KeyCode::Tab, KeyModifiers::NONE)),
            Some(SubagentViewKey::Switch)
        );
        assert_eq!(
            subagent_view_key(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(SubagentViewKey::Close)
        );
        assert_eq!(
            subagent_view_key(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(SubagentViewKey::Close)
        );
        assert_eq!(
            subagent_view_key(&key(KeyCode::Char('r'), KeyModifiers::CONTROL)),
            Some(SubagentViewKey::Close)
        );
        // `x` requests a stop for the selected row (2026-10-20).
        assert_eq!(
            subagent_view_key(&key(KeyCode::Char('x'), KeyModifiers::NONE)),
            Some(SubagentViewKey::StopSelected)
        );
        // Another printable character is swallowed (never reaches the
        // editor).
        assert_eq!(
            subagent_view_key(&key(KeyCode::Char('z'), KeyModifiers::NONE)),
            None
        );
        // Releases never navigate.
        let release = crossterm::event::Event::Key(KeyEvent::new_with_kind(
            KeyCode::Down,
            KeyModifiers::NONE,
            KeyEventKind::Release,
        ));
        assert_eq!(subagent_view_key(&release), None);
    }

    #[test]
    fn test_panel_navigation_semantics() {
        use super::SubagentViewPanel;
        use super::SubagentViewRow;
        let panel = SubagentViewPanel {
            rows: vec![
                SubagentViewRow {
                    subagent_id: "a".to_owned(),
                    label: "worker (one)".to_owned(),
                },
                SubagentViewRow {
                    subagent_id: "b".to_owned(),
                    label: "worker (two)".to_owned(),
                },
            ],
            selected: 1,
            scroll: 0,
            follow: true,
            wrapped_rows_memo: None,
            stop_state: super::StopRequestState::Idle,
        };
        let mut panel = panel;
        // Scroll up takes over from follow.
        panel.scroll_up();
        assert!(!panel.follow);
        assert_eq!(panel.scroll, 0, "saturates at the top");
        panel.scroll_down();
        assert_eq!(panel.scroll, 1);
        // Switch wraps and re-arms follow.
        panel.switch_next();
        assert_eq!(panel.selected, 0);
        assert!(panel.follow);
        assert_eq!(
            panel.selected_row().map(|r| r.subagent_id.as_str()),
            Some("a")
        );
        panel.switch_next();
        assert_eq!(panel.selected, 1, "wraps to the start");
        // Page down while following is a no-op (already at the bottom).
        panel.page(5);
        assert!(panel.follow);
        panel.page(-5);
        assert!(!panel.follow);
        assert_eq!(panel.scroll, 0);
    }
}
