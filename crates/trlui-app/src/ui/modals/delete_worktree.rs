//! Delete Worktree modal (Spec §5.5).

use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    Styled, Task, Window,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::spinner::Spinner;
use gpui_component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use trlui_core::git::{BranchDeleteState, DeleteInspection, LiveBranch};
use trlui_core::ids::{ProjectId, WorktreeId};

use super::confirm::open_unlock_and_delete;
use crate::state::{AppState, ProcessScope};
use crate::theme::{color, tokens};
use crate::ui::sidebar::branch_label;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchCheckbox {
    pub label: String,
    pub enabled: bool,
    pub checked: bool,
}

pub fn branch_checkbox(insp: &DeleteInspection) -> BranchCheckbox {
    let LiveBranch::Branch(name) = &insp.branch else {
        return BranchCheckbox {
            label: "Also delete branch".into(),
            enabled: false,
            checked: false,
        };
    };
    let mut label = format!("Also delete branch {name}");
    if insp.unpushed_commits > 0 {
        let n = insp.unpushed_commits;
        let noun = if n == 1 { "commit" } else { "commits" };
        label.push_str(&format!(" ({n} unpushed {noun} will be lost)"));
    }
    let (enabled, checked) = match insp.branch_delete {
        BranchDeleteState::Enabled { default_checked } => (true, default_checked),
        _ => (false, false),
    };
    BranchCheckbox {
        label,
        enabled,
        checked,
    }
}

fn summary(insp: &DeleteInspection, live_count: usize) -> Vec<String> {
    if insp.leftover {
        return vec!["Left over from an earlier delete. Only the folder remains.".into()];
    }
    vec![
        format!("Branch: {}", branch_label(Some(&insp.branch))),
        format!("{} uncommitted changes", insp.uncommitted_changes),
        format!("{} unpushed commits", insp.unpushed_commits),
        format!("{live_count} running sessions and terminals"),
    ]
}

enum Phase {
    Inspecting,
    Failed(String),
    Ready(DeleteInspection),
    Deleting(DeleteInspection),
}

struct DeleteWorktreeModal {
    state: Entity<AppState>,
    pid: ProjectId,
    wid: WorktreeId,
    phase: Phase,
    checked: bool,
    live_count: usize,
    error: Option<String>,
    _task: Option<Task<()>>,
}

pub fn open(
    state: Entity<AppState>,
    pid: ProjectId,
    wid: WorktreeId,
    window: &mut Window,
    cx: &mut App,
) {
    let is_main = state
        .read(cx)
        .config()
        .projects
        .iter()
        .find(|p| p.id == pid)
        .and_then(|p| p.worktrees.iter().find(|w| w.id == wid))
        .is_none_or(|w| w.is_main);
    if is_main {
        return;
    }
    let live_count = state
        .read(cx)
        .live_processes_in(&ProcessScope::Worktree(pid.clone(), wid.clone()), cx)
        .len();
    let modal = cx.new(|cx| {
        let mut m = DeleteWorktreeModal {
            state,
            pid,
            wid,
            phase: Phase::Inspecting,
            checked: false,
            live_count,
            error: None,
            _task: None,
        };
        m.inspect(cx);
        m
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title("Delete worktree?").child(modal.clone())
    });
}

impl DeleteWorktreeModal {
    fn inspect(&mut self, cx: &mut Context<Self>) {
        let Some((git, project)) = self.state.read(cx).resolve_delete_context(&self.pid) else {
            self.phase = Phase::Failed("Git isn't available".into());
            return;
        };
        let Some(wt) = project.worktrees.iter().find(|w| w.id == self.wid).cloned() else {
            self.phase = Phase::Failed("This worktree no longer exists".into());
            return;
        };
        self._task = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    let remote = git.resolve_base_remote(&project).await.ok().flatten();
                    let default = git
                        .resolve_default_branch(&project, remote.as_deref(), None)
                        .await
                        .ok();
                    git.inspect_worktree_for_delete(&project.root_path, &wt, default.as_deref())
                        .await
                })
                .await;
            this.update(cx, |this, cx| {
                this.phase = match res {
                    Ok(insp) => {
                        this.checked = branch_checkbox(&insp).checked;
                        Phase::Ready(insp)
                    }
                    Err(e) => Phase::Failed(e.to_string()),
                };
                cx.notify();
            })
            .ok();
        }));
    }

    fn start_delete(&mut self, force_unlock: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Ready(insp) = std::mem::replace(&mut self.phase, Phase::Inspecting) else {
            return;
        };
        let cb = branch_checkbox(&insp);
        let branch = match (&insp.branch, cb.enabled && self.checked) {
            (LiveBranch::Branch(b), true) => Some(b.clone()),
            _ => None,
        };
        self.phase = Phase::Deleting(insp);
        self.error = None;
        let task = self.state.update(cx, |s, cx| {
            s.delete_worktree(&self.pid, &self.wid, branch, force_unlock, cx)
        });
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(()) => window.close_dialog(cx),
                    Err(e) => {
                        if let Phase::Deleting(insp) =
                            std::mem::replace(&mut this.phase, Phase::Inspecting)
                        {
                            this.phase = Phase::Ready(insp);
                        }
                        this.error = Some(e);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Ready(insp) = &self.phase else {
            return;
        };
        match insp.locked.clone() {
            Some(lock) => {
                let me = cx.entity();
                open_unlock_and_delete(
                    lock.reason,
                    move |window, cx| {
                        me.update(cx, |this, cx| this.start_delete(true, window, cx))
                    },
                    window,
                    cx,
                );
            }
            None => self.start_delete(false, window, cx),
        }
    }
}

impl Render for DeleteWorktreeModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = color(tokens::TEXT_MUTED);
        let close = Button::new("dw-close")
            .label("Close")
            .on_click(|_, window, cx| window.close_dialog(cx));
        match &self.phase {
            Phase::Inspecting => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child("Checking worktree…")
                .into_any_element(),
            Phase::Failed(msg) => v_flex()
                .gap_3()
                .child(gpui::div().text_color(color(crate::theme::Status::Error.hex())).child(msg.clone()))
                .child(h_flex().justify_end().child(close))
                .into_any_element(),
            Phase::Ready(insp) | Phase::Deleting(insp) => {
                let busy = matches!(self.phase, Phase::Deleting(_));
                let cb = branch_checkbox(insp);
                let mut col = v_flex()
                    .gap_2()
                    .child(insp.path.display().to_string())
                    .children(summary(insp, self.live_count))
                    .child(
                        gpui::div().text_color(muted).child(
                            "The folder, its uncommitted changes, and the sessions and terminals under it will be removed.",
                        ),
                    )
                    .child(
                        Checkbox::new("dw-branch")
                            .label(SharedString::from(cb.label))
                            .checked(self.checked && cb.enabled)
                            .disabled(!cb.enabled || busy)
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.checked = *v;
                                cx.notify();
                            })),
                    );
                if let Some(e) = &self.error {
                    col = col.child(
                        gpui::div()
                            .text_color(color(crate::theme::Status::Error.hex()))
                            .child(e.clone()),
                    );
                }
                col.child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("dw-cancel")
                                .label("Cancel")
                                .disabled(busy)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("dw-delete")
                                .danger()
                                .label("Delete Worktree")
                                .loading(busy)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm(window, cx)
                                })),
                        ),
                )
                .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insp(branch: LiveBranch, unpushed: usize, st: BranchDeleteState) -> DeleteInspection {
        DeleteInspection {
            path: "/r.worktrees/f".into(),
            branch,
            uncommitted_changes: 0,
            unpushed_commits: unpushed,
            locked: None,
            branch_delete: st,
            leftover: false,
        }
    }

    #[test]
    fn checkbox_owned_branch_with_unpushed() {
        let c = branch_checkbox(&insp(
            LiveBranch::Branch("u/f".into()),
            3,
            BranchDeleteState::Enabled { default_checked: true },
        ));
        assert_eq!(c.label, "Also delete branch u/f (3 unpushed commits will be lost)");
        assert!(c.enabled && c.checked);
    }

    #[test]
    fn checkbox_not_owned_unchecked() {
        let c = branch_checkbox(&insp(
            LiveBranch::Branch("u/f".into()),
            0,
            BranchDeleteState::Enabled { default_checked: false },
        ));
        assert_eq!(c.label, "Also delete branch u/f");
        assert!(c.enabled && !c.checked);
    }

    #[test]
    fn checkbox_default_branch_disabled() {
        let c = branch_checkbox(&insp(
            LiveBranch::Branch("main".into()),
            0,
            BranchDeleteState::DisabledDefaultBranch,
        ));
        assert!(!c.enabled && !c.checked);
    }

    #[test]
    fn summary_of_a_leftover_folder_says_only_the_folder_remains() {
        let mut i = insp(
            LiveBranch::Detached("unknown".into()),
            0,
            BranchDeleteState::DisabledDetached,
        );
        assert_eq!(summary(&i, 0)[0], "Branch: (detached) unknown");
        i.leftover = true;
        assert_eq!(
            summary(&i, 0),
            vec!["Left over from an earlier delete. Only the folder remains.".to_string()]
        );
    }

    #[test]
    fn checkbox_detached_disabled() {
        let c = branch_checkbox(&insp(
            LiveBranch::Detached("abc1234".into()),
            0,
            BranchDeleteState::DisabledDetached,
        ));
        assert_eq!(c.label, "Also delete branch");
        assert!(!c.enabled && !c.checked);
    }
}
