//! App actions, the shortcut table (Spec §7.6) and the app-wide handlers.

use std::path::PathBuf;

use gpui::{Action, App, Entity, KeyBinding, Window, actions};
use gpui_component::WindowExt as _;

use crate::shell::quit::request_quit;
use crate::state::AppState;
use crate::ui::modals::{about, install_cli};
use crate::{MainShell, MainWindow, platform};

actions!(
    trlui,
    [
        NewSession,
        NewTerminal,
        ToggleSidebar,
        SearchThreads,
        StopTurn,
        AddProject,
        CloseWindow,
        Quit,
        InstallCli,
        OpenConfigFolder,
        About,
        HideApp
    ]
);

/// Show the Code tab on the worktree at this path.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = trlui, no_json)]
pub struct OpenInCode(pub PathBuf);

/// Off macOS, `ctrl-<letter>` is left to the terminal.
pub fn shortcuts(macos: bool) -> Vec<(&'static str, Box<dyn Action>)> {
    let pick = |mac, other| if macos { mac } else { other };
    let mut keys: Vec<(&'static str, Box<dyn Action>)> = vec![
        (pick("cmd-n", "ctrl-shift-n"), Box::new(NewSession)),
        (pick("cmd-t", "ctrl-shift-t"), Box::new(NewTerminal)),
        (pick("cmd-b", "ctrl-shift-b"), Box::new(ToggleSidebar)),
        (pick("cmd-shift-f", "ctrl-shift-f"), Box::new(SearchThreads)),
        (pick("cmd-.", "ctrl-."), Box::new(StopTurn)),
        (pick("cmd-w", "ctrl-shift-w"), Box::new(CloseWindow)),
        (pick("cmd-q", "ctrl-shift-q"), Box::new(Quit)),
    ];
    if macos {
        keys.push(("cmd-h", Box::new(HideApp)));
    }
    keys
}

pub fn bind_keys(cx: &mut App) {
    let macos = cfg!(target_os = "macos");
    let mut bindings: Vec<KeyBinding> = shortcuts(macos)
        .into_iter()
        .filter_map(|(key, action)| {
            KeyBinding::load(key, action, None, false, None, cx)
                .inspect_err(|e| tracing::error!(%e, key, "invalid key binding"))
                .ok()
        })
        .collect();
    // The text input binds this key too (code actions) at a deeper context.
    let stop = if macos { "cmd-." } else { "ctrl-." };
    bindings.push(KeyBinding::new(stop, StopTurn, Some("Input")));
    cx.bind_keys(bindings);
}

/// Run `f` on the main window after the current dispatch has released it.
fn in_window(cx: &mut App, f: impl FnOnce(&mut Window, &mut App) + 'static) {
    cx.defer(move |cx| {
        let Some(handle) = cx.try_global::<MainWindow>().map(|m| m.0) else {
            return;
        };
        handle.update(cx, |_, window, cx| f(window, cx)).ok();
    });
}

fn quit_window(cx: &mut App) {
    in_window(cx, |window, cx| {
        if let Some(shell) = cx.try_global::<MainShell>().map(|s| s.0.clone()) {
            request_quit(&shell, window, cx);
        }
    });
}

pub fn register_global(state: Entity<AppState>, cx: &mut App) {
    cx.on_action(|_: &Quit, cx| quit_window(cx));
    cx.on_action(|_: &CloseWindow, cx| quit_window(cx));
    let s = state.clone();
    cx.on_action(move |_: &InstallCli, cx| {
        let s = s.clone();
        in_window(cx, move |window, cx| {
            if !window.has_active_dialog(cx) {
                window.activate_window();
                install_cli::open(s, window, cx);
            }
        });
    });
    cx.on_action(|_: &About, cx| {
        in_window(cx, |window, cx| {
            if !window.has_active_dialog(cx) {
                window.activate_window();
                about::open(window, cx);
            }
        });
    });
    cx.on_action(move |_: &OpenConfigFolder, cx| {
        platform::open_config_folder(state.read(cx).paths(), cx);
    });
    cx.on_action(|_: &HideApp, cx| cx.hide());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_match_spec_on_macos() {
        let keys: Vec<_> = shortcuts(true).iter().map(|(k, _)| *k).collect();
        for k in ["cmd-n", "cmd-t", "cmd-b", "cmd-.", "cmd-w", "cmd-q"] {
            assert!(keys.contains(&k), "{k}");
        }
    }

    #[test]
    fn shortcuts_are_unique_and_leave_terminal_control_keys_alone() {
        for mac in [true, false] {
            let mut keys: Vec<_> = shortcuts(mac).iter().map(|(k, _)| *k).collect();
            let n = keys.len();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), n);
            assert!(!keys.iter().any(|k| k
                .strip_prefix("ctrl-")
                .is_some_and(|r| r.len() == 1 && r.chars().all(|c| c.is_ascii_alphabetic()))));
        }
    }
}
