//! The completion menu's keyboard ownership (opt-cli §2.4, batch B18).
//!
//! Contract 142: with an open menu the navigation keys belong to completion
//! first — Up/Down move the selection, Tab applies without submitting, Enter
//! applies and a command selection then falls THROUGH to submission on this
//! same key, Esc closes without touching the text.
//!
//! That fallthrough is the reason [`dispatch`] returns a boolean rather than
//! a flow: `false` means "this key is still the editor's" (the plain Enter
//! that submitted the line), and the caller re-dispatches it.

use crossterm::event::Event;

use super::super::RouterState;

/// Consumes one completion-navigation key, or hands it back to the editor.
///
/// Returns `true` when the menu consumed the key. The `false` faces are the
/// two Enter shapes that became a submission.
pub(super) fn dispatch(
    menu: &mut Option<(
        shadow_tui::complete::CompletionState,
        Vec<crate::completion::ItemKind>,
    )>,
    prompt: &mut crate::editing::LineEdit,
    sources: &crate::completion::CompletionSources,
    cwd: &std::path::Path,
    event: &Event,
) -> bool {
    let Some(nav) = crate::completion::nav_key(event) else {
        return false;
    };
    match nav {
        crate::completion::KeyNav::Up => {
            if let Some((state, _)) = menu.as_mut() {
                state.move_up();
            }
            true
        }
        crate::completion::KeyNav::Down => {
            if let Some((state, _)) = menu.as_mut() {
                state.move_down();
            }
            true
        }
        crate::completion::KeyNav::ApplyTab => {
            if let Some((state, kinds)) = &*menu {
                let _ = crate::completion::apply_selection(prompt, state, kinds);
            }
            *menu = crate::completion::refresh(prompt.text(), prompt.cursor(), sources, cwd);
            true
        }
        crate::completion::KeyNav::ApplyEnter => {
            let outcome = menu.as_ref().and_then(|(state, kinds)| {
                crate::completion::apply_selection(prompt, state, kinds)
            });
            let submits = matches!(outcome, Some(crate::completion::ApplyOutcome::Submit(_)));
            if submits {
                // Fall through: this same Enter now submits the line through
                // the ordinary path (command arm or unknown-command notice).
                *menu = None;
                false
            } else {
                *menu = crate::completion::refresh(prompt.text(), prompt.cursor(), sources, cwd);
                true
            }
        }
        crate::completion::KeyNav::Close => {
            *menu = None;
            true
        }
    }
}

/// Whether the menu currently claims navigation keys at all: open, non-empty,
/// and not during an armed exit confirmation (contract 131 — once Ctrl-C has
/// armed the quit, Up/Down must not move a menu selection).
pub(in super::super) fn claims_keys(
    menu: Option<&(
        shadow_tui::complete::CompletionState,
        Vec<crate::completion::ItemKind>,
    )>,
    router: RouterState,
) -> bool {
    !router.exit_pending && menu.is_some_and(|(state, _)| !state.is_empty())
}
