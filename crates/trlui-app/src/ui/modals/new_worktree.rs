//! New Worktree modal (Spec §5.3).

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    App, AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement, Render,
    Styled, Subscription, Task, Window,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::spinner::Spinner;
use gpui_component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use trlui_core::git::worktree_create::plan_worktree;
use trlui_core::git::{
    CancelHandle, CreateWorktreeError, CreateWorktreeRequest, GitEngine, cancel_pair,
    normalize_feature_name,
};
use trlui_core::ids::ProjectId;

use crate::state::AppState;
use crate::theme::{MONO_FONT_SIZE, Status, color, tokens};

const CHECK_DELAY: Duration = Duration::from_millis(150);

/// `(branch_name, tilde worktree_path)`; empty input yields an empty (hidden) error.
pub fn preview(
    main: &Path,
    user: &str,
    raw: &str,
    shorten: impl Fn(&Path) -> String,
) -> Result<(String, String), String> {
    if raw.trim().is_empty() {
        return Err(String::new());
    }
    let plan = plan_worktree(main, user, raw).map_err(|e| e.to_string())?;
    Ok((plan.branch_name, shorten(&plan.worktree_path)))
}

pub fn progress_label(remote: Option<&str>, use_existing: bool, use_local: bool) -> String {
    match remote {
        Some(r) if !use_existing && !use_local => format!("Fetching latest from {r}…"),
        _ => "Creating worktree…".into(),
    }
}

enum Phase {
    Loading,
    Editing,
    Working { label: String, cancel: CancelHandle },
    FetchFailed { remote: String, stderr: String },
}

enum Check {
    Idle,
    Invalid,
    Checking,
    Ready { branch_exists: bool },
    Failed(String),
}

pub struct NewWorktreeModal {
    app_state: Entity<AppState>,
    project_id: ProjectId,
    main_path: PathBuf,
    input: Entity<InputState>,
    user: Option<String>,
    base_remote: Option<String>,
    default_branch: Option<Result<String, String>>,
    phase: Phase,
    check: Check,
    inline_error: Option<String>,
    prepare_cancel: Option<CancelHandle>,
    _check_task: Option<Task<()>>,
    _work_task: Option<Task<()>>,
    _prepare_task: Option<Task<()>>,
    _input_sub: Option<Subscription>,
}

impl Drop for NewWorktreeModal {
    fn drop(&mut self) {
        if let Phase::Working { cancel, .. } = &self.phase {
            cancel.cancel();
        }
        if let Some(c) = &self.prepare_cancel {
            c.cancel();
        }
    }
}

pub fn open(state: Entity<AppState>, pid: ProjectId, window: &mut Window, cx: &mut App) {
    let Some((git, project)) = state.read(cx).resolve_delete_context(&pid) else {
        return;
    };
    let defaults = state.read(cx).config().defaults.clone();
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("feature name"));
    let modal = cx.new(|cx| {
        let mut m = NewWorktreeModal::new(state, pid, project.root_path.clone(), input.clone(), None);
        m.prepare(git, project, defaults, cx);
        m
    });
    modal.update(cx, |m, cx| {
        let sub = cx.subscribe_in(&input, window, NewWorktreeModal::on_input_event);
        m._input_sub = Some(sub);
    });
    show(modal, window, cx);
}

fn show(modal: Entity<NewWorktreeModal>, window: &mut Window, cx: &mut App) {
    let handle = modal.read(cx).input.read(cx).focus_handle(cx);
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            window.focus(&handle, cx);
        }
        let confirm = modal.clone();
        dialog
            .title("New Worktree")
            // Returning false keeps the dialog: closing it would drop the modal
            // and cancel the create. `create` closes it on success.
            .on_ok(move |_, window, cx| {
                confirm.update(cx, |m, cx| m.primary_action(window, cx));
                false
            })
            .child(modal.clone())
    });
}

impl NewWorktreeModal {
    fn new(
        app_state: Entity<AppState>,
        project_id: ProjectId,
        main_path: PathBuf,
        input: Entity<InputState>,
        sub: Option<Subscription>,
    ) -> Self {
        NewWorktreeModal {
            app_state,
            project_id,
            main_path,
            input,
            user: None,
            base_remote: None,
            default_branch: None,
            phase: Phase::Loading,
            check: Check::Idle,
            inline_error: None,
            prepare_cancel: None,
            _check_task: None,
            _work_task: None,
            _prepare_task: None,
            _input_sub: sub,
        }
    }

    fn on_input_event(
        &mut self,
        _: &Entity<InputState>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            InputEvent::Change => self.on_input_change(window, cx),
            // Enter arrives as the dialog's confirm, see `show`.
            _ => {}
        }
    }

    fn prepare(
        &mut self,
        git: GitEngine,
        project: trlui_core::config::Project,
        defaults: trlui_core::config::DefaultsConfig,
        cx: &mut Context<Self>,
    ) {
        let (handle, token) = cancel_pair();
        self.prepare_cancel = Some(handle);
        self._prepare_task = Some(cx.spawn(async move |this, cx| {
            let (user, remote, default) = cx
                .background_spawn(async move {
                    let user = git.resolve_user_prefix(&defaults, &project.root_path).await;
                    let remote = git.resolve_base_remote(&project).await.ok().flatten();
                    let default = git
                        .resolve_default_branch(&project, remote.as_deref(), Some(&token))
                        .await
                        .map_err(|e| e.to_string());
                    (user, remote, default)
                })
                .await;
            this.update(cx, |this, cx| {
                this.user = Some(user);
                this.base_remote = remote;
                this.default_branch = Some(default);
                this.phase = Phase::Editing;
                this.recheck(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn feature(&self, cx: &App) -> String {
        normalize_feature_name(&self.input.read(cx).value())
    }

    fn on_input_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.input.read(cx).value().to_string();
        let norm = normalize_feature_name(&raw);
        if norm != raw {
            self.input
                .update(cx, |i, cx| i.set_value(norm.clone(), window, cx));
        }
        self.inline_error = None;
        self.recheck(cx);
        cx.notify();
    }

    fn current_preview(&self, cx: &App) -> Result<(String, String), String> {
        let user = self.user.clone().unwrap_or_else(|| "user".into());
        let paths = self.app_state.read(cx).paths().clone();
        preview(&self.main_path, &user, &self.feature(cx), |p| {
            paths.shorten_tilde(p)
        })
    }

    fn recheck(&mut self, cx: &mut Context<Self>) {
        self._check_task = None;
        if self.user.is_none() {
            return;
        }
        match self.current_preview(cx) {
            Err(e) if e.is_empty() => self.check = Check::Idle,
            Err(_) => self.check = Check::Invalid,
            Ok(_) => {
                let Some(git) = self.app_state.read(cx).git() else {
                    return;
                };
                self.check = Check::Checking;
                let feature = self.feature(cx);
                let (main, user) = (self.main_path.clone(), self.user.clone().unwrap_or_default());
                let asked = feature.clone();
                self._check_task = Some(cx.spawn(async move |this, cx| {
                    smol::Timer::after(CHECK_DELAY).await;
                    let res = cx
                        .background_spawn(async move {
                            git.precheck_create_worktree(&main, &user, &feature).await
                        })
                        .await;
                    this.update(cx, |this, cx| {
                        if this.feature(cx) != asked {
                            return;
                        }
                        this.check = match res {
                            Ok(p) => Check::Ready {
                                branch_exists: p.branch_exists,
                            },
                            Err(e) => Check::Failed(e.to_string()),
                        };
                        cx.notify();
                    })
                    .ok();
                }));
            }
        }
    }

    fn can_create(&self) -> bool {
        matches!(self.phase, Phase::Editing)
            && matches!(self.default_branch, Some(Ok(_)))
            && matches!(self.check, Check::Ready { .. })
    }

    /// The Create Worktree button's condition. An existing branch is only used
    /// through its own button.
    fn can_create_new(&self) -> bool {
        self.can_create() && matches!(self.check, Check::Ready { branch_exists: false })
    }

    fn primary_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_create_new() {
            self.create(false, false, window, cx);
        }
    }

    fn create(&mut self, use_existing: bool, use_local: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(git), Some(user), Some(Ok(default_branch))) = (
            self.app_state.read(cx).git(),
            self.user.clone(),
            self.default_branch.clone(),
        ) else {
            return;
        };
        let plan = match plan_worktree(&self.main_path, &user, &self.feature(cx)) {
            Ok(p) => p,
            Err(e) => {
                self.inline_error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let remote = self.base_remote.clone();
        let (cancel, token) = cancel_pair();
        self.phase = Phase::Working {
            label: progress_label(remote.as_deref(), use_existing, use_local),
            cancel,
        };
        self.inline_error = None;
        let pid = self.project_id.clone();
        self._work_task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    git.create_worktree(
                        &CreateWorktreeRequest {
                            plan: &plan,
                            default_branch: &default_branch,
                            base_remote: remote.as_deref(),
                            use_existing_branch: use_existing,
                            use_local_base: use_local,
                        },
                        Some(&token),
                    )
                    .await
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.phase = Phase::Editing;
                match res {
                    Ok(created) => {
                        this.app_state.update(cx, |s, cx| {
                            s.register_created_worktree(&pid, &created, cx);
                        });
                        window.close_dialog(cx);
                    }
                    Err(CreateWorktreeError::FetchFailed { remote, stderr }) => {
                        this.phase = Phase::FetchFailed { remote, stderr };
                    }
                    Err(CreateWorktreeError::Cancelled) => {}
                    Err(e) => this.inline_error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

impl Render for NewWorktreeModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = color(tokens::TEXT_MUTED);
        let error = color(Status::Error.hex());
        match &self.phase {
            Phase::Loading => v_flex()
                .gap_2()
                .child(Input::new(&self.input))
                .child(h_flex().gap_2().child(Spinner::new().small()).child("Preparing…"))
                .into_any_element(),
            Phase::Working { label, cancel } => {
                let cancel = cancel.clone();
                v_flex()
                    .gap_3()
                    .child(h_flex().gap_2().child(Spinner::new().small()).child(label.clone()))
                    .child(
                        h_flex().justify_end().child(
                            Button::new("nw-cancel-work")
                                .label("Cancel")
                                .on_click(move |_, _, _| cancel.cancel()),
                        ),
                    )
                    .into_any_element()
            }
            Phase::FetchFailed { remote, stderr } => {
                let local = match &self.default_branch {
                    Some(Ok(b)) => b.clone(),
                    _ => String::new(),
                };
                v_flex()
                    .gap_3()
                    .child(format!("Couldn't fetch from {remote}."))
                    .child(
                        gpui::div()
                            .text_color(muted)
                            .text_size(gpui::px(MONO_FONT_SIZE))
                            .font_family(cx.theme_mono())
                            .child(stderr.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .child(
                                Button::new("nw-fail-cancel")
                                    .label("Cancel")
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("nw-use-local")
                                    .primary()
                                    .label(format!("Use local {local}"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.create(false, true, window, cx)
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            Phase::Editing => {
                let mut col = v_flex().gap_2().child(Input::new(&self.input));
                match self.current_preview(cx) {
                    Ok((branch, path)) => {
                        col = col
                            .child(gpui::div().text_color(muted).child(format!("Branch: {branch}")))
                            .child(gpui::div().text_color(muted).child(format!("Path: {path}")));
                    }
                    Err(e) if !e.is_empty() => col = col.child(gpui::div().text_color(error).child(e)),
                    Err(_) => {}
                }
                match &self.check {
                    Check::Checking => col = col.child(gpui::div().text_color(muted).child("Checking…")),
                    Check::Failed(e) => col = col.child(gpui::div().text_color(error).child(e.clone())),
                    Check::Ready { branch_exists: true } => {
                        let b = self.current_preview(cx).map(|p| p.0).unwrap_or_default();
                        col = col.child(
                            h_flex()
                                .gap_2()
                                .child(format!("Branch {b} already exists."))
                                .child(
                                    Button::new("nw-existing")
                                        .small()
                                        .label("Use existing branch")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.create(true, false, window, cx)
                                        })),
                                ),
                        );
                    }
                    Check::Idle | Check::Invalid | Check::Ready { .. } => {}
                }
                if let Some(Err(e)) = &self.default_branch {
                    col = col.child(gpui::div().text_color(error).child(e.clone()));
                }
                if let Some(e) = &self.inline_error {
                    col = col.child(gpui::div().text_color(error).child(e.clone()));
                }
                let enabled = self.can_create_new();
                col.child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("nw-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("nw-create")
                                .primary()
                                .label("Create Worktree")
                                .disabled(!enabled)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.create(false, false, window, cx)
                                })),
                        ),
                )
                .into_any_element()
            }
        }
    }
}

trait ThemeMono {
    fn theme_mono(&self) -> gpui::SharedString;
}

impl<T> ThemeMono for Context<'_, T> {
    fn theme_mono(&self) -> gpui::SharedString {
        use gpui_component::ActiveTheme as _;
        self.theme().mono_font_family.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use trlui_core::config::Config;
    use trlui_core::paths::TrluiPaths;

    /// The dialog as `open` shows it, without the background preparation.
    fn shown_modal<'a>(
        cx: &'a mut TestAppContext,
        base: &Path,
    ) -> (Entity<NewWorktreeModal>, &'a mut VisualTestContext) {
        // Creating runs a real `git`, which wakes from another thread.
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_reduce_motion(true);
        });
        let paths = TrluiPaths::from_base(base.to_path_buf());
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| gpui::Empty);
            gpui_component::Root::new(view, window, cx)
        });
        let modal = cx.update(|window, cx| {
            let app_state = cx.new(|cx| AppState::new(paths, Config::default(), cx));
            app_state.update(cx, |s, _| s.set_git_for_test(GitEngine::new("git".into(), Default::default())));
            let input = cx.new(|cx| InputState::new(window, cx));
            let modal = cx.new(|cx| {
                let sub = cx.subscribe_in(&input, window, NewWorktreeModal::on_input_event);
                NewWorktreeModal::new(app_state, ProjectId::new(), base.join("repo"), input.clone(), Some(sub))
            });
            show(modal.clone(), window, cx);
            modal
        });
        draw(cx);
        (modal, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn input_is_focused_and_accepts_typing_on_open(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (modal, cx) = shown_modal(cx, tmp.path());
        cx.simulate_input("abc");
        let value = cx.update(|_, cx| modal.read(cx).input.read(cx).value().to_string());
        assert_eq!(value, "abc");
    }

    #[gpui::test]
    fn enter_starts_the_create_and_keeps_the_dialog_open(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (modal, cx) = shown_modal(cx, tmp.path());
        cx.update(|window, cx| {
            modal.update(cx, |m, cx| {
                m.input.update(cx, |i, cx| i.set_value("feature", window, cx));
                m.user = Some("u".into());
                m.default_branch = Some(Ok("main".into()));
                m.phase = Phase::Editing;
                m.check = Check::Ready { branch_exists: false };
                cx.notify();
            });
            let handle = modal.read(cx).input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        draw(cx);

        cx.simulate_keystrokes("enter");

        let (open, started) = cx.update(|window, cx| {
            (window.has_active_dialog(cx), modal.read(cx)._work_task.is_some())
        });
        assert!(started, "enter starts creating");
        assert!(open, "closing the dialog would cancel the create");
    }

    #[gpui::test]
    fn enter_does_not_reuse_an_existing_branch(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (modal, cx) = shown_modal(cx, tmp.path());
        cx.update(|window, cx| {
            modal.update(cx, |m, cx| {
                m.input.update(cx, |i, cx| i.set_value("feature", window, cx));
                m.user = Some("u".into());
                m.default_branch = Some(Ok("main".into()));
                m.phase = Phase::Editing;
                m.check = Check::Ready { branch_exists: true };
                cx.notify();
            });
        });
        draw(cx);

        cx.simulate_keystrokes("enter");

        let (open, started) = cx.update(|window, cx| {
            (window.has_active_dialog(cx), modal.read(cx)._work_task.is_some())
        });
        assert!(!started);
        assert!(open);
    }

    fn id(p: &Path) -> String {
        p.display().to_string()
    }

    #[test]
    fn preview_shows_branch_and_tilde_path() {
        let (b, p) = preview(Path::new("/home/g/dev/hibob"), "gregory-chris", "my feature", |p| {
            p.display().to_string().replace('\\', "/").replace("/home/g", "~")
        })
        .unwrap();
        assert_eq!(b, "gregory-chris/my-feature");
        assert_eq!(p, "~/dev/hibob.worktrees/my-feature");
    }

    #[test]
    fn preview_rejects_invalid_names() {
        let main = Path::new("/home/g/dev/hibob");
        assert!(preview(main, "u", "a/b", id).is_err());
        assert!(preview(main, "u", "x.lock", id).is_err());
        assert_eq!(preview(main, "u", "", id), Err(String::new()));
    }

    #[test]
    fn progress_label_cases() {
        assert_eq!(progress_label(Some("origin"), false, false), "Fetching latest from origin…");
        assert_eq!(progress_label(Some("origin"), true, false), "Creating worktree…");
        assert_eq!(progress_label(Some("origin"), false, true), "Creating worktree…");
        assert_eq!(progress_label(None, false, false), "Creating worktree…");
    }
}
