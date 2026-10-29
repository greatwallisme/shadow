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
use crate::completion;

/// Consumes one completion-navigation key, or hands it back to the editor.
///
/// Returns `true` when the menu consumed the key. The `false` faces are the
/// two Enter shapes that became a submission.
pub(super) fn dispatch(
    menu: &mut Option<crate::completion::MenuState>,
    prompt: &mut crate::editing::LineEdit,
    sources: &crate::completion::CompletionSources,
    cwd: &std::path::Path,
    model: &mut crate::interactive::Model,
    event: &Event,
) -> bool {
    let Some(nav) = crate::completion::nav_key(event) else {
        return false;
    };
    match nav {
        crate::completion::KeyNav::Up => {
            if let Some(open) = menu.as_mut() {
                open.state.move_up();
            }
            true
        }
        crate::completion::KeyNav::Down => {
            if let Some(open) = menu.as_mut() {
                open.state.move_down();
            }
            true
        }
        crate::completion::KeyNav::ApplyTab => {
            if let Some(open) = &*menu {
                let _ = crate::completion::apply_selection(prompt, open);
            }
            let refreshed =
                crate::completion::refresh_detailed(prompt.text(), prompt.cursor(), sources, cwd);
            report_scan_error(model, refreshed.scan_error);
            *menu = refreshed.menu;
            true
        }
        crate::completion::KeyNav::ApplyEnter => {
            let outcome = menu
                .as_ref()
                .and_then(|open| crate::completion::apply_selection(prompt, open));
            let submits = matches!(outcome, Some(crate::completion::ApplyOutcome::Submit(_)));
            if submits {
                // Fall through: this same Enter now submits the line through
                // the ordinary path (command arm or unknown-command notice).
                *menu = None;
                false
            } else {
                let refreshed = crate::completion::refresh_detailed(
                    prompt.text(),
                    prompt.cursor(),
                    sources,
                    cwd,
                );
                report_scan_error(model, refreshed.scan_error);
                *menu = refreshed.menu;
                true
            }
        }
        crate::completion::KeyNav::Close => {
            *menu = None;
            true
        }
    }
}

/// Surfaces a failed drill (contract 142 revision 2026-10-29b): an unreadable
/// directory otherwise renders as an ordinary no-match, so the operator sees
/// the menu blink out with no cause and no way to tell it from a typo.
fn report_scan_error(model: &mut crate::interactive::Model, error: Option<completion::ScanError>) {
    if let Some(error) = error {
        model.warn_notice(format!("completion: {error}"));
    }
}

/// Whether the menu currently claims navigation keys at all: open, non-empty,
/// and not during an armed exit confirmation (contract 131 — once Ctrl-C has
/// armed the quit, Up/Down must not move a menu selection).
pub(in super::super) fn claims_keys(
    menu: Option<&crate::completion::MenuState>,
    router: RouterState,
) -> bool {
    !router.exit_pending && menu.is_some_and(|open| !open.state.is_empty())
}
