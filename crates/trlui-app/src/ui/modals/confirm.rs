//! The confirmations the sidebar needs.

use gpui::{App, Entity, Window};
use trlui_core::ids::{ProjectId, SessionId, WorktreeId};

pub use crate::shell::confirm::{ConfirmSpec, open_confirm};
use crate::state::{AppState, ProcessScope};

pub fn open_remove_project(state: Entity<AppState>, pid: ProjectId, window: &mut Window, cx: &mut App) {
    let (name, items) = {
        let st = state.read(cx);
        let name = st
            .config()
            .projects
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let items = st
            .live_processes_in(&ProcessScope::Project(pid.clone()), cx)
            .into_iter()
            .map(|p| p.title)
            .collect();
        (name, items)
    };
    open_confirm(
        ConfirmSpec {
            title: format!("Remove {name} from Trlui?").into(),
            body: "Trlui will stop everything running in this project, delete its session transcripts, and forget it. Files in the repository are not touched.".into(),
            items,
            confirm_label: "Remove Project".into(),
            destructive: true,
            focus_cancel: false,
        },
        move |_, cx| state.update(cx, |s, cx| s.remove_project(&pid, cx).detach()),
        window,
        cx,
    );
}

pub fn open_remove_missing_worktree(
    state: Entity<AppState>,
    pid: ProjectId,
    wid: WorktreeId,
    window: &mut Window,
    cx: &mut App,
) {
    open_confirm(
        ConfirmSpec {
            title: "Remove this worktree from Trlui?".into(),
            body: "Its sessions and their transcripts will be deleted. Nothing on disk outside ~/.trlui is changed.".into(),
            items: vec![],
            confirm_label: "Remove from Trlui".into(),
            destructive: true,
            focus_cancel: false,
        },
        move |_, cx| state.update(cx, |s, cx| s.remove_worktree_from_trlui(&pid, &wid, cx)),
        window,
        cx,
    );
}

pub fn open_delete_session(state: Entity<AppState>, sid: SessionId, window: &mut Window, cx: &mut App) {
    let title = state
        .read(cx)
        .config()
        .projects
        .iter()
        .flat_map(|p| &p.worktrees)
        .flat_map(|w| &w.sessions)
        .find(|s| s.id == sid)
        .map(|s| s.title.clone())
        .unwrap_or_default();
    open_confirm(
        ConfirmSpec {
            title: format!("Delete “{title}” permanently?").into(),
            body: "The Trlui transcript is deleted. Claude Code's own history in ~/.claude is kept.".into(),
            items: vec![],
            confirm_label: "Delete Permanently".into(),
            destructive: true,
            focus_cancel: false,
        },
        move |_, cx| state.update(cx, |s, cx| s.delete_session_permanently(&sid, cx)),
        window,
        cx,
    );
}

pub fn open_unlock_and_delete(
    reason: Option<String>,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let body = match reason {
        Some(r) if !r.is_empty() => format!("Lock reason: {r}"),
        _ => "No lock reason was given.".to_string(),
    };
    open_confirm(
        ConfirmSpec {
            title: "This worktree is locked".into(),
            body: body.into(),
            items: vec![],
            confirm_label: "Unlock and Delete".into(),
            destructive: true,
            focus_cancel: false,
        },
        on_confirm,
        window,
        cx,
    );
}
