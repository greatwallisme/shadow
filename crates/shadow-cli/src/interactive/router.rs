//! The keyboard router: the `UiAction` vocabulary and its single decision
//! point (`key_router`), plus the host-slash entry shape.
//!
//! This module DECIDES what a key means; it never acts. Every arm returns a
//! `UiAction` that the loop's key path executes, which is what keeps the
//! key -> action mapping reviewable in one place (contract 131's single
//! entry).
//!
//! THE BODIES ARE MOVED VERBATIM (opt-cli §四 target). Only the four-space
//! de-indent is mechanical: the arm order IS the keymap, so nothing was
//! reordered.

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};

use super::is_ctrl_c;

/// The interactive loop's UI actions (contract 131): the single output of
/// [`key_router`] — the loop only executes the returned action, so key
/// routing stays a pure, directly testable function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    /// Scroll the timeline by `delta` rows (positive = down).
    Scroll(i16),
    /// Scroll the timeline by one page in `direction` (positive = down):
    /// the executing site resolves the row count from the real viewport
    /// height (`Model::page_scroll_step`, REQ-SHADOW-055-CLI). A fixed `±5`
    /// step is what the operator reported as a quarter-screen page.
    ScrollPage(i16),
    /// Jump to the newest content and re-arm auto-follow
    /// (`Ctrl+G`, REQ-SHADOW-055-CLI). Distinct from `Scroll(+max)`: only
    /// this arm re-arms follow unconditionally, so streaming content keeps
    /// arriving in view.
    ScrollToBottom,
    /// Exit the interactive session (double Ctrl-C or a quit command).
    Exit,
    /// Interrupt the in-flight turn.
    Interrupt,
    /// Toggle the `?` help overlay.
    HelpToggle,
    /// Toggle the session task panel (contract 174 revision, 2026-09-24).
    ToggleTaskPanel,
    /// Submit the composed prompt line.
    Submit(String),
    /// Append a character to the prompt.
    Char(char),
    /// Append pasted text (bracketed paste: an IME commit or a clipboard
    /// paste arrives as one whole string and must not be dropped).
    Insert(String),
    /// Remove the last prompt character.
    Backspace,
    /// Move the edit caret one char left (contract 152).
    CaretLeft,
    /// Move the edit caret one char right (contract 152).
    CaretRight,
    /// Move the edit caret to its hard line's start (contract 195 on the
    /// 152 key: single-line buffers keep the buffer-start semantics).
    CaretHome,
    /// Move the edit caret to its hard line's end (contract 195 on the
    /// 152 key: single-line buffers keep the buffer-end semantics).
    CaretEnd,
    /// Delete the char after the edit caret (contract 152).
    DeleteForward,
    /// Insert a newline at the caret (contract 195): `Ctrl+Enter` /
    /// `Alt+Enter` insert verbatim; the plain-Enter backslash fallback
    /// (`eat_backslash`) removes the `\` before the caret first — CC's
    /// universal newline fallback for terminals that cannot distinguish a
    /// modified Enter.
    Newline {
        /// Eat the `\` immediately before the caret (plain-Enter fallback).
        eat_backslash: bool,
    },
    /// Move the edit caret up one hard line (contract 195; false falls
    /// through to history in the router's decision).
    CaretUp,
    /// Move the edit caret down one hard line (contract 195).
    CaretDown,
    /// Recall the previous prompt-history entry (contract 196).
    HistoryPrevious,
    /// Recall the next prompt-history entry / return to the draft
    /// (contract 196).
    HistoryNext,
    /// Delete from the caret back to its hard line's start (`Ctrl+U`,
    /// contract 195 — readline unixLineDiscard).
    KillToLineStart,
    /// Toggle the newest tool card's expanded state (Ctrl-O, contract 151).
    ToggleLatestTool,
    /// Open the live subagent view over the newest task card's latest row
    /// (Ctrl-R, contract 213); executing it while the view is open closes
    /// it, and no owning card makes it inert.
    OpenSubagentView,
    /// Cycle the runtime permission mode (shift+tab, contract 182).
    CycleMode,
    /// Discard the IDE selection pill without touching the prompt buffer
    /// (REQ-SHADOW-049-PILL). Triggered by `Ctrl+X`, or by Backspace on an
    /// empty buffer. A display-only action: the buffer text and the caret
    /// stay exactly where they were.
    DismissIdePill,
    /// No action (e.g. the first Ctrl-C armed the exit confirmation).
    None,
}

/// The Ctrl-C double-press exit state (contract 131): the first press while
/// idle arms the confirmation, a second press exits, and the loop's timeout
/// disarms it after a few seconds without a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouterState {
    /// Whether the exit confirmation is armed.
    pub exit_pending: bool,
    /// The input band's width in terminal cells, synced from the model
    /// before every dispatch (community bug #3): the ↑/↓ visual-row
    /// decision must see the same wrap width the last draw rendered with.
    /// 80 is the pre-draw default (tests and the very first keystroke).
    pub input_width: u16,
}

impl Default for RouterState {
    fn default() -> Self {
        Self {
            exit_pending: false,
            input_width: 80,
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "the router is one ordered match per contract 131: splitting arms would hide the key-surface precedence the keyboard contract pins"
)]
#[must_use]
pub(crate) fn key_router(
    event: &Event,
    state: &mut RouterState,
    running: bool,
    prompt: &str,
    caret: usize,
) -> UiAction {
    match event {
        // A kitty-protocol Release half (REPORT_EVENT_TYPES, contract 130)
        // produces no action AND never touches the exit confirmation: the
        // Press that armed it is still standing, and disarming here would
        // let the key's own release swallow the double-Ctrl-C exit (contract
        // 131 — the idle double-press semantics are frozen). `Repeat` keeps
        // flowing so held-key auto-repeat still edits.
        Event::Key(key) if key.kind == KeyEventKind::Release => UiAction::None,
        Event::Key(_) if is_ctrl_c(event) => {
            if running {
                UiAction::Interrupt
            } else if state.exit_pending {
                UiAction::Exit
            } else {
                state.exit_pending = true;
                UiAction::None
            }
        }
        // Esc interrupts a running turn (contract 197, CC `chat:cancel`):
        // the modal views (approval / question / completion / the `!` exec
        // cancel) classify their keys BEFORE the router, so an open view
        // keeps its own Esc semantics. Idle Esc falls through to the
        // fallback as an inert character event.
        Event::Key(key)
            if running && key.kind == KeyEventKind::Press && key.code == KeyCode::Esc =>
        {
            state.exit_pending = false;
            UiAction::Interrupt
        }
        // Bracketed paste (enabled by the terminal guard): Chinese IME
        // commits and clipboard pastes arrive as one `Paste` event instead
        // of per-character keys — insert the whole text rather than letting
        // the fallback discard it.
        Event::Paste(text) => {
            state.exit_pending = false;
            UiAction::Insert(text.clone())
        }
        // Shift+Tab cycles the runtime permission mode (contract 182): the
        // CC-parity key. Idle-only — a running turn keeps its gate stable
        // (the codex `!is_task_running` guard); BackTab is the crossterm
        // code for the shift+tab escape sequence.
        Event::Key(key)
            if key.code == KeyCode::BackTab && key.kind == KeyEventKind::Press && !running =>
        {
            state.exit_pending = false;
            UiAction::CycleMode
        }
        // The mouse wheel scrolls the timeline (contract 195): scroll
        // deltas only, every other mouse event ignored — the wheel never
        // touches the input bar or history. The per-notch row count is the
        // renderer-exported constant (REQ-SHADOW-055-CLI): one symbol, so the
        // step cannot drift from shadow-tui's notion of it.
        Event::Mouse(mouse) => match mouse.kind {
            crossterm::event::MouseEventKind::ScrollUp => {
                UiAction::Scroll(-shadow_tui::render::WHEEL_SCROLL_ROWS)
            }
            crossterm::event::MouseEventKind::ScrollDown => {
                UiAction::Scroll(shadow_tui::render::WHEEL_SCROLL_ROWS)
            }
            _ => UiAction::None,
        },
        // ↑/↓ move the caret between VISUAL rows (display-width rows — a
        // soft-wrapped long line is many rows, community bug #3: the
        // former hard-line check read a wrapped paragraph as one row and
        // hijacked mid-edit Up/Down into prompt history, REPLACING the
        // buffer). Only from the first/last visual row do they fall
        // through to history (contract 195). The layout comes from the
        // renderer-exported single source with the same width the last
        // draw used, so the decision and the screen cannot disagree.
        Event::Key(key) if key.code == KeyCode::Up => {
            let rows = shadow_tui::render::input_visual_rows(prompt, state.input_width, None);
            if shadow_tui::render::input_caret_row(&rows, caret) > 0 {
                UiAction::CaretUp
            } else {
                UiAction::HistoryPrevious
            }
        }
        Event::Key(key) if key.code == KeyCode::Down => {
            let rows = shadow_tui::render::input_visual_rows(prompt, state.input_width, None);
            let index = shadow_tui::render::input_caret_row(&rows, caret);
            if index + 1 < rows.len() {
                UiAction::CaretDown
            } else {
                UiAction::HistoryNext
            }
        }
        // PageUp/PageDown scroll by one page (REQ-SHADOW-055-CLI): the row
        // count comes from the executing site's real viewport height, so a
        // tall terminal moves proportionally more than a short one. The
        // former fixed `±5` read as a quarter-screen page on a normal
        // terminal — the same complaint as the wheel step.
        Event::Key(key) if key.code == KeyCode::PageUp => UiAction::ScrollPage(-1),
        Event::Key(key) if key.code == KeyCode::PageDown => UiAction::ScrollPage(1),
        // Readline line-editing keys (contract 195): Ctrl+A / Ctrl+E jump
        // to the caret's hard line start / end (Home/End aliases), Ctrl+U
        // kills back to the line start (unixLineDiscard).
        Event::Key(key)
            if key.code == KeyCode::Char('a') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::CaretHome
        }
        Event::Key(key)
            if key.code == KeyCode::Char('e') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::CaretEnd
        }
        Event::Key(key)
            if key.code == KeyCode::Char('u') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::KillToLineStart
        }
        // Ctrl+J is the legacy newline alias (contract 195): terminals
        // whose Ctrl+Enter degrades to a bare LF (`\x0a`) arrive here, and
        // CC's historical binding makes it a newline rather than a literal
        // `j`.
        Event::Key(key)
            if key.kind == KeyEventKind::Press
                && key.code == KeyCode::Char('j')
                && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::Newline {
                eat_backslash: false,
            }
        }
        // Ctrl-O cycles the newest tool card's expanded state (contract
        // 151): the 135 keyboard-protocol key, wired to `toggle_tool`.
        Event::Key(key)
            if key.code == KeyCode::Char('o') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::ToggleLatestTool
        }
        // Ctrl+G jumps the timeline to the newest content and re-arms
        // auto-follow (REQ-SHADOW-055-CLI). The operator-facing problem was
        // scrolling back through a long stream by hand; laptop keyboards
        // often lack PageUp/PageDown and MacBook's End needs Fn+Right, so the
        // jump needs a key that exists on every layout. CC binds Ctrl+G to
        // the external editor; shadow has no such surface, so the key is
        // free.
        Event::Key(key)
            if key.code == KeyCode::Char('g') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::ScrollToBottom
        }
        // Ctrl+X discards the IDE selection pill (REQ-SHADOW-049-PILL).
        // shadow has no footer-selection mechanism like the reference
        // implementation's (`footer:next` + `x`), so the dismissal needs a
        // key of its own. The buffer is untouched — the pill was never in it.
        Event::Key(key)
            if key.code == KeyCode::Char('x') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::DismissIdePill
        }
        // Ctrl-T toggles the session task panel (contract 174 revision,
        // 2026-09-24; the CC todo-toggle-panel parity — standard key event,
        // no enhancement-protocol involvement).
        Event::Key(key)
            if key.code == KeyCode::Char('t') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::ToggleTaskPanel
        }
        // Ctrl-R opens the live subagent view over the newest task card
        // (contract 213). No idle-only gate: the view exists precisely to
        // watch a delegation mid-flight. While the view is open the key
        // classifies as Close in the modal dispatch before this router.
        Event::Key(key)
            if key.code == KeyCode::Char('r') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::OpenSubagentView
        }
        // `?` opens the help only while the prompt is empty; inside a
        // prompt it is an ordinary character (so `/quit` types intact).
        Event::Key(key) if key.code == KeyCode::Char('?') && prompt.is_empty() => {
            state.exit_pending = false;
            UiAction::HelpToggle
        }
        Event::Key(key) if key.code == KeyCode::Enter => {
            state.exit_pending = false;
            if key.modifiers.contains(KeyModifiers::CONTROL)
                || key.modifiers.contains(KeyModifiers::ALT)
                || key.modifiers.contains(KeyModifiers::SHIFT)
            {
                // A modified Enter inserts a newline (contract 195); only a
                // kitty-protocol terminal (contract 130) can deliver the
                // distinction — elsewhere the backslash fallback covers it.
                //
                // SHIFT is the third modifier (REQ-SHADOW-055-CLI): CC's
                // universal newline key, which the operator typed expecting a
                // newline and got a submission instead. A legacy terminal
                // cannot report Shift+Enter at all — it sends a bare `\r`
                // with no modifiers — so that path still reaches the
                // submission arm below and no behavior changes there.
                UiAction::Newline {
                    eat_backslash: false,
                }
            } else if caret == prompt.len() && prompt.ends_with('\\') {
                // The universal newline fallback (contract 195, "输入尾部"):
                // a `\` at the INPUT TAIL with the caret sitting at that tail
                // turns the submission into a newline, eating the backslash
                // (CC's mechanism). A caret parked mid-buffer after a literal
                // `\` (a Windows path, a sed escape) never converts the
                // submission — only the append position does.
                UiAction::Newline {
                    eat_backslash: true,
                }
            } else {
                UiAction::Submit(prompt.to_owned())
            }
        }
        Event::Key(key) if key.code == KeyCode::Backspace => {
            state.exit_pending = false;
            UiAction::Backspace
        }
        // Edit-position keys (contract 152): Left/Right move the caret one
        // char, Home/End jump, Delete removes the char after the caret.
        Event::Key(key) if key.code == KeyCode::Left => {
            state.exit_pending = false;
            UiAction::CaretLeft
        }
        Event::Key(key) if key.code == KeyCode::Right => {
            state.exit_pending = false;
            UiAction::CaretRight
        }
        Event::Key(key) if key.code == KeyCode::Home => {
            state.exit_pending = false;
            UiAction::CaretHome
        }
        Event::Key(key) if key.code == KeyCode::End => {
            state.exit_pending = false;
            UiAction::CaretEnd
        }
        Event::Key(key) if key.code == KeyCode::Delete => {
            state.exit_pending = false;
            UiAction::DeleteForward
        }
        Event::Key(key) => {
            state.exit_pending = false;
            if let KeyCode::Char(c) = key.code {
                UiAction::Char(c)
            } else {
                UiAction::None
            }
        }
        _ => UiAction::None,
    }
}

/// One host-handled slash entry surfaced to the completion menu (contract
/// 142 revision): the name, whether the menu lists it, and its
/// description. Hidden names (`quit`, `reset`, `new`) stay routable
/// through `classify_submit` / `route_submit` but are not advertised —
/// hidden means "not in the menu", never "not executable" (alias
/// discipline: one visible entry per behavior; each reference harness
/// exposes exactly one of /exit or /quit — shadow shows /exit and keeps
/// /quit working).
pub(crate) struct HostSlashEntry {
    pub(crate) name: &'static str,
    pub(crate) visible: bool,
    pub(crate) description: &'static str,
}
