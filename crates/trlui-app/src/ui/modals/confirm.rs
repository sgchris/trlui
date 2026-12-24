//! Reusable confirm dialog plus the confirmations the sidebar needs.

use std::rc::Rc;

use gpui::{App, Entity, ParentElement, SharedString, Styled, Window};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;
use gpui_component::{WindowExt as _, v_flex};
use trlui_core::ids::{ProjectId, SessionId, WorktreeId};

use crate::state::{AppState, ProcessScope};
use crate::theme::{color, tokens};

pub struct ConfirmSpec {
    pub title: SharedString,
    pub body: SharedString,
    pub items: Vec<SharedString>,
    pub confirm_label: SharedString,
    pub destructive: bool,
}

pub fn open_confirm(
    spec: ConfirmSpec,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let spec = Rc::new(spec);
    let on_confirm = Rc::new(on_confirm);
    window.open_dialog(cx, move |dialog, _, _| {
        let mut body = v_flex().gap_2().child(spec.body.clone());
        if !spec.items.is_empty() {
            body = body.child("These will be stopped:");
            for item in &spec.items {
                body = body.child(
                    gpui::div()
                        .text_color(color(tokens::TEXT_MUTED))
                        .child(format!("• {item}")),
                );
            }
        }
        let on_confirm = on_confirm.clone();
        let mut confirm = Button::new("confirm-ok")
            .label(spec.confirm_label.clone())
            .on_click(move |_, window, cx| {
                window.close_dialog(cx);
                on_confirm(window, cx);
            });
        confirm = if spec.destructive {
            confirm.danger()
        } else {
            confirm.primary()
        };
        dialog.title(spec.title.clone()).child(body).footer(
            DialogFooter::new()
                .child(
                    Button::new("confirm-cancel")
                        .label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(confirm),
        )
    });
}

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
        },
        on_confirm,
        window,
        cx,
    );
}
