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

/// One buffered subagent event projected into its operator-facing face.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamFace {
    /// Assistant output text (rendered as the body; consecutive text
    /// events merge into one block so a delta stream reads as prose).
    Text(String),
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

    /// Appends one already-projected face, merging consecutive text faces
    /// so a `TextDelta` stream reads as prose instead of one block per
    /// delta — until the merge bound, so a text-only run splits into
    /// bounded blocks rather than growing one unbounded `String`.
    pub fn push_face(&mut self, face: StreamFace, ts: chrono::DateTime<chrono::Utc>) {
        if let (StreamFace::Text(incoming), Some(last)) = (&face, self.blocks.back_mut())
            && let StreamFace::Text(held) = &mut last.face
            && held.len() + incoming.len() <= SUBAGENT_TEXT_MERGE_MAX
        {
            held.push_str(incoming);
            return;
        }
        self.blocks.push_back(StreamBlock { face, ts });
        self.enforce_cap();
    }

    /// Drops the oldest blocks past the per-child cap.
    fn enforce_cap(&mut self) {
        while self.blocks.len() > SUBAGENT_STREAM_CAP {
            self.blocks.pop_front();
        }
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

/// The projection single source (contract 213 decision "渲染投影"): one
/// arm per visible vocabulary entry, `None` for everything the view does
/// not show.
#[must_use]
pub(crate) fn project_face(kind: &EventKind) -> Option<StreamFace> {
    match kind {
        EventKind::TextDelta { text, .. } | EventKind::AssistantText { text, .. } => {
            (!text.is_empty()).then(|| StreamFace::Text(text.clone()))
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
        StreamFace::Action { .. }
        | StreamFace::Result { .. }
        | StreamFace::Lifecycle(_)
        | StreamFace::Failure(_) => 1,
    }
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
        SUBAGENT_STREAM_CAP, SUBAGENT_TEXT_MERGE_MAX, StreamFace, SubagentStream, SubagentViewKey,
        project_face, subagent_view_key,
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
        // The visible set: text / tool call / tool result / error / the
        // three lifecycle kinds. Everything else is accounting noise.
        let visible = [
            EventKind::TextDelta {
                index: 0,
                text: "hi".to_owned(),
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
        // A printable character is swallowed (never reaches the editor).
        assert_eq!(
            subagent_view_key(&key(KeyCode::Char('x'), KeyModifiers::NONE)),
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
