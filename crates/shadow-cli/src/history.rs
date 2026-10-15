//! Prompt-history navigation (contract 196): the recall state machine over
//! [`shadow_rollout::HistoryLog`] entries plus the submit-time record glue.
//! The navigation is a pure unit (index + draft) so the loop wiring stays a
//! three-line shell per key — CC `useArrowKeyHistory` semantics: index 0 is
//! the draft position, the first Up saves a non-empty draft, and Down past
//! the newest entry restores it.

use shadow_rollout::{HistoryEntry, HistoryLog};

/// The recall navigation state for one interactive session.
#[derive(Debug, Default)]
pub struct HistoryNav {
    /// 0 = the draft position; n = viewing `entries[n-1]`.
    index: usize,
    /// The input saved by the first Up (None when navigation started from
    /// an empty input — there is nothing to restore).
    draft: Option<String>,
}

impl HistoryNav {
    /// A fresh navigation at the draft position.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Steps to the previous (older) entry, saving the current input as
    /// the draft on the FIRST step when it is non-empty. Returns the text
    /// to install, or `None` at the oldest end (nothing changes).
    pub fn previous(&mut self, entries: &[HistoryEntry], current_input: &str) -> Option<String> {
        if self.index == 0 && !current_input.trim().is_empty() {
            self.draft = Some(current_input.to_owned());
        }
        if self.index >= entries.len() {
            return None;
        }
        self.index += 1;
        Some(entries[self.index - 1].display.clone())
    }

    /// Steps to the next (newer) entry; past the newest it restores the
    /// draft (an empty input when no draft was saved) and consumes it.
    /// Returns `None` when already at the draft position.
    pub fn next(&mut self, entries: &[HistoryEntry]) -> Option<String> {
        if self.index == 0 {
            return None;
        }
        self.index -= 1;
        if self.index == 0 {
            return Some(self.draft.take().unwrap_or_default());
        }
        entries
            .get(self.index - 1)
            .map(|entry| entry.display.clone())
    }

    /// Steps the walk for one Up/Down press (the 196 machine): `previous`
    /// recalls the entry older than the cursor (saving the draft on the
    /// first step), `next` walks back toward it. One shape for every
    /// dispatch site — the idle loop and the mid-turn busy arm cannot
    /// drift apart on the recall semantics.
    pub fn walk(
        &mut self,
        entries: &[HistoryEntry],
        previous: bool,
        current_input: &str,
    ) -> Option<String> {
        if previous {
            self.previous(entries, current_input)
        } else {
            self.next(entries)
        }
    }

    /// Resets to the draft position and drops the draft (submit / clear).
    pub fn reset(&mut self) {
        self.index = 0;
        self.draft = None;
    }

    /// Re-syncs the navigation with manual edits (contract 196 fix round,
    /// the spec's 清空复位 rule): a buffer the operator emptied by hand —
    /// Backspace, Ctrl+U, delete-forward — returns the recall to the draft
    /// position and drops the saved draft, exactly like a submission does.
    /// A no-op at the draft position or with a non-empty buffer, so this is
    /// safe to call once per loop iteration.
    pub fn sync_input(&mut self, current_input: &str) {
        if current_input.is_empty() {
            self.reset();
        }
    }
}

/// Records one accepted submission (contract 196): best-effort — a failed
/// append never blocks the submission path. A blank line records nothing
/// (the store refuses it too).
pub fn record(
    history: Option<&HistoryLog>,
    text: &str,
    session: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) {
    let Some(log) = history else {
        return;
    };
    let session = session.unwrap_or("");
    let _unused = log.append(text, session, now);
}

#[cfg(test)]
mod tests {
    use super::{HistoryLog, HistoryNav, record};
    use std::path::PathBuf;

    fn temp_root() -> (PathBuf, TempRootGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-cli-history-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        (dir.clone(), TempRootGuard { path: dir })
    }

    struct TempRootGuard {
        path: PathBuf,
    }

    impl Drop for TempRootGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn seeded(displays: &[&str]) -> (HistoryLog, (PathBuf, TempRootGuard)) {
        let (dir, guard) = temp_root();
        let log = HistoryLog::new(&dir);
        let base = chrono::Utc::now();
        for (i, display) in displays.iter().enumerate() {
            log.append(
                display,
                "s1",
                base + chrono::Duration::minutes(i64::try_from(i).expect("fits")),
            )
            .expect("append succeeds");
        }
        (log, (dir, guard))
    }

    #[test]
    fn test_up_recalls_most_recent_prompt() {
        // Contract 196: Up from an empty input installs the newest entry.
        let (log, _guard) = seeded(&["older", "newer"]);
        let entries = log.recent("s1");
        let mut nav = HistoryNav::new();
        let installed = nav.previous(&entries, "").expect("recalls the newest");
        assert_eq!(installed, "newer");
        let installed = nav.previous(&entries, "").expect("recalls the next");
        assert_eq!(installed, "older");
        assert!(nav.previous(&entries, "").is_none(), "oldest end stops");
    }

    #[test]
    fn test_first_up_preserves_nonempty_draft() {
        // Contract 196: the first Up from a non-empty input saves the
        // draft before installing the entry.
        let (log, _guard) = seeded(&["entry"]);
        let entries = log.recent("s1");
        let mut nav = HistoryNav::new();
        let installed = nav.previous(&entries, "my draft").expect("recalls");
        assert_eq!(installed, "entry");
        // Down past the newest restores the saved draft.
        let restored = nav.next(&entries).expect("returns to draft");
        assert_eq!(restored, "my draft");
    }

    #[test]
    fn test_down_returns_to_preserved_draft() {
        // Contract 196: a two-step walk returns through the entries and
        // then to the draft, which is consumed on restore.
        let (log, _guard) = seeded(&["e2", "e1"]);
        let entries = log.recent("s1");
        let mut nav = HistoryNav::new();
        let _ = nav.previous(&entries, "draft text").expect("e1");
        let installed = nav.previous(&entries, "").expect("e2");
        assert_eq!(installed, "e2");
        let installed = nav.next(&entries).expect("back to e1");
        assert_eq!(installed, "e1");
        let restored = nav.next(&entries).expect("draft restored");
        assert_eq!(restored, "draft text");
        assert!(nav.next(&entries).is_none(), "already at the draft");
    }

    #[test]
    fn test_down_past_newest_restores_empty_input() {
        // Contract 196: navigation started from an empty input has no
        // draft — Down past the newest restores an empty buffer.
        let (log, _guard) = seeded(&["only"]);
        let entries = log.recent("s1");
        let mut nav = HistoryNav::new();
        let _ = nav.previous(&entries, "").expect("recalls only");
        let restored = nav.next(&entries).expect("restores empty");
        assert_eq!(restored, "");
    }

    #[test]
    fn test_history_nav_sync_input_resets_on_clear() {
        // Contract 196 fix round (the spec's 清空复位 rule): a manually
        // emptied buffer returns the recall to the draft position and drops
        // the saved draft — Up starts from the newest again, and Down can
        // never resurrect text the operator deleted. A non-empty buffer
        // never disturbs the walk.
        let (log, _guard) = seeded(&["e2", "e1"]);
        let entries = log.recent("s1");
        let mut nav = HistoryNav::new();
        assert_eq!(nav.previous(&entries, "draft").expect("e1"), "e1");
        assert_eq!(nav.previous(&entries, "").expect("e2"), "e2");
        nav.sync_input("e2 edited");
        assert_eq!(nav.next(&entries).expect("e1"), "e1");
        // The operator empties the line by hand (Backspace / Ctrl+U): the
        // recall restarts from the newest and the saved draft is gone.
        nav.sync_input("");
        assert_eq!(
            nav.previous(&entries, "").expect("fresh e1"),
            "e1",
            "a cleared buffer ends the dead-Up state"
        );
        assert_eq!(
            nav.next(&entries).expect("draft position"),
            "",
            "the cleared draft never resurrects"
        );
    }

    #[test]
    fn test_history_missing_file_noop() {
        // Contract 196: no history file — Up/Down are no-ops, no panic.
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        assert!(log.recent("s1").is_empty(), "missing file reads empty");
        let entries = log.recent("s1");
        let mut nav = HistoryNav::new();
        assert!(nav.previous(&entries, "input").is_none());
        assert!(nav.next(&entries).is_none());
    }

    #[test]
    fn test_history_navigation_edit_keeps_index() {
        // Contract 196: editing a recalled entry does NOT reset the index;
        // the next Up continues from the current position.
        let (log, _guard) = seeded(&["e2", "e1"]);
        let entries = log.recent("s1");
        let mut nav = HistoryNav::new();
        let first = nav.previous(&entries, "").expect("e1");
        let mut line = crate::editing::LineEdit::from_text(first);
        line.insert(" edited");
        // The loop does not touch the nav on edits; the next Up moves on.
        let second = nav.previous(&entries, line.text()).expect("e2");
        assert_eq!(second, "e2");
        // But a non-empty edit WOULD have been the draft only if taken at
        // index 0 — at index 1 the draft stays whatever was saved then.
        let restored = nav.next(&entries).expect("back");
        assert_eq!(restored, "e1");
    }

    #[test]
    fn test_walk_dispatch_and_hand_clear_reset() {
        // The shared walk shape (idle loop + mid-turn busy arm): previous
        // walks oldest-ward, next walks back — and the 清空复位 rule resets
        // the walk when the buffer is emptied by hand, so the next Up
        // restarts at the newest entry instead of skipping the viewed one.
        let (log, _guard) = seeded(&["e2", "e1"]);
        let entries = log.recent("s1");
        let mut nav = HistoryNav::new();
        let first = nav.walk(&entries, true, "").expect("e1");
        assert_eq!(first, "e1");
        let second = nav.walk(&entries, true, &first).expect("e2");
        assert_eq!(second, "e2");
        // Hand-emptied buffer: the reset returns to the draft position.
        nav.sync_input("");
        assert!(
            nav.walk(&entries, false, "").is_none(),
            "next at the draft position is a no-op"
        );
        assert_eq!(
            nav.walk(&entries, true, "")
                .expect("restarts at the newest"),
            "e1"
        );
    }

    #[test]
    fn test_recalled_prompt_edits_and_resubmits() {
        // Contract 196: a recalled entry is editable; submitting records
        // the EDITED text as the new newest entry.
        let (log, _guard) = seeded(&["fix the bug"]);
        let entries = log.recent("s1");
        let mut nav = HistoryNav::new();
        let recalled = nav.previous(&entries, "").expect("recalls");
        let mut line = crate::editing::LineEdit::from_text(recalled);
        line.insert(" now");
        // The loop's submit face: reset + record.
        nav.reset();
        record(Some(&log), line.text(), Some("s1"), chrono::Utc::now());
        assert_eq!(log.recent("s1")[0].display, "fix the bug now");
        nav.previous(&log.recent("s1"), "")
            .expect("newest is the edit");
    }

    #[test]
    fn test_submit_appends_history_entry() {
        // Contract 196: an accepted submission lands in history.jsonl with
        // the display text and the submitting session.
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        record(Some(&log), "修复登录页", Some("sess-1"), chrono::Utc::now());
        let entries = log.recent("sess-1");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].display, "修复登录页");
        assert_eq!(entries[0].session, "sess-1");
        // A blank submission records nothing.
        record(Some(&log), "   ", Some("sess-1"), chrono::Utc::now());
        assert_eq!(log.recent("sess-1").len(), 1);
        // No log: recording is a no-op.
        record(None, "x", Some("s"), chrono::Utc::now());
    }

    #[test]
    fn test_slash_line_recorded_verbatim() {
        // Contract 196: a slash command line is stored as typed — the
        // skill expansion happens downstream of this hook.
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        record(Some(&log), "/init 补测试", Some("s1"), chrono::Utc::now());
        assert_eq!(log.recent("s1")[0].display, "/init 补测试");
    }

    #[test]
    fn test_bang_line_recorded_verbatim() {
        // Contract 196: a `!` bang line is stored as typed.
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        record(
            Some(&log),
            "!cargo test -p shadow-core",
            Some("s1"),
            chrono::Utc::now(),
        );
        assert_eq!(log.recent("s1")[0].display, "!cargo test -p shadow-core");
    }
}
