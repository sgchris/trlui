//! Attach Existing Worktree modal (Spec §5.4).

use std::cell::Cell;
use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext as _, Context, Entity, FontWeight, Focusable as _, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, div, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use trlui_core::config::Project;
use trlui_core::git::WorktreeRecord;
use trlui_core::ids::ProjectId;

use crate::theme::META_FONT_SIZE;
use crate::ui::icon;
use gpui_kit_assets::IconName;
use crate::state::AppState;
use crate::state::registry::same_dir;
use crate::theme::{Status, color, tokens};

#[derive(Debug, Clone, PartialEq)]
pub struct AttachCandidate {
    pub path: PathBuf,
    pub label: String,
    pub tilde: String,
    /// `Some(reason)` when the worktree is locked.
    pub locked: Option<Option<String>>,
}

pub fn candidates(
    records: &[WorktreeRecord],
    project: &Project,
    same: impl Fn(&Path, &Path) -> bool,
    shorten: impl Fn(&Path) -> String,
) -> Vec<AttachCandidate> {
    records
        .iter()
        .skip(1)
        .filter(|r| !r.prunable && !r.bare)
        .filter(|r| !project.worktrees.iter().any(|w| same(&w.path, &r.path)))
        .map(|r| AttachCandidate {
            path: r.path.clone(),
            label: match r.branch_short() {
                Some(b) => b.to_string(),
                None => {
                    let sha: String = r.head.as_deref().unwrap_or_default().chars().take(7).collect();
                    format!("(detached at {sha})")
                }
            },
            tilde: shorten(&r.path),
            locked: r.locked.then(|| r.lock_reason.clone()),
        })
        .collect()
}

/// Indices into `cands`, best match first; an empty query keeps the order.
pub fn rank(query: &str, cands: &[AttachCandidate]) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..cands.len()).collect();
    }
    let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut buf = Vec::new();
    let mut scored: Vec<(usize, u32)> = cands
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let hay = format!("{} {}", c.label, c.tilde);
            pattern
                .score(Utf32Str::new(&hay, &mut buf), &mut matcher)
                .map(|s| (i, s))
        })
        .collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.1));
    scored.into_iter().map(|(i, _)| i).collect()
}

pub struct AttachWorktreeModal {
    app_state: Entity<AppState>,
    project_id: ProjectId,
    input: Entity<InputState>,
    loaded: bool,
    all: Vec<AttachCandidate>,
    shown: Vec<usize>,
    cursor: usize,
    error: Option<String>,
    _task: Option<Task<()>>,
    _sub: Option<Subscription>,
}

pub fn open(state: Entity<AppState>, pid: ProjectId, window: &mut Window, cx: &mut App) {
    let Some((git, project)) = state.read(cx).resolve_delete_context(&pid) else {
        return;
    };
    let paths = state.read(cx).paths().clone();
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter worktrees"));
    let handle = input.read(cx).focus_handle(cx);
    let modal = cx.new(|cx| {
        let mut m = AttachWorktreeModal {
            app_state: state,
            project_id: pid,
            input: input.clone(),
            loaded: false,
            all: Vec::new(),
            shown: Vec::new(),
            cursor: 0,
            error: None,
            _task: None,
            _sub: None,
        };
        m._task = Some(cx.spawn(async move |this: gpui::WeakEntity<AttachWorktreeModal>, cx| {
            let res = cx
                .background_spawn(async move {
                    let records = git.list_worktrees(&project.root_path).await?;
                    Ok::<_, trlui_core::git::GitError>(candidates(
                        &records,
                        &project,
                        same_dir,
                        |p| paths.shorten_tilde(p),
                    ))
                })
                .await;
            this.update(cx, |this, cx| {
                this.loaded = true;
                match res {
                    Ok(c) => {
                        this.shown = (0..c.len()).collect();
                        this.all = c;
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        }));
        m
    });
    modal.update(cx, |m, cx| {
        let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Change => {
                    this.shown = rank(&input.read(cx).value(), &this.all);
                    this.cursor = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.attach_current(window, cx),
                _ => {}
            }
        });
        m._sub = Some(sub);
    });
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            window.focus(&handle, cx);
        }
        dialog.title("Attach Existing Worktree").child(modal.clone())
    });
}

impl AttachWorktreeModal {
    fn attach_at(&mut self, pos: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self
            .shown
            .get(pos)
            .and_then(|&i| self.all.get(i))
            .map(|c| c.path.clone())
        else {
            return;
        };
        let pid = self.project_id.clone();
        self.app_state
            .update(cx, |s, cx| s.attach_worktree(&pid, path, cx));
        window.close_dialog(cx);
    }

    fn attach_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.attach_at(self.cursor, window, cx);
    }

    fn move_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.shown.is_empty() {
            return;
        }
        let max = self.shown.len() as isize - 1;
        self.cursor = (self.cursor as isize + delta).clamp(0, max) as usize;
        cx.notify();
    }
}

impl Render for AttachWorktreeModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = color(tokens::TEXT_MUTED);
        let mut col = v_flex()
            .gap_2()
            .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                match ev.keystroke.key.as_str() {
                    "down" => {
                        this.move_cursor(1, cx);
                        cx.stop_propagation();
                    }
                    "up" => {
                        this.move_cursor(-1, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(Input::new(&self.input));
        if let Some(e) = &self.error {
            return col
                .child(div().text_color(color(Status::Error.hex())).child(e.clone()))
                .into_any_element();
        }
        if !self.loaded {
            return col
                .child(h_flex().gap_2().child(Spinner::new().small()).child("Loading worktrees…"))
                .into_any_element();
        }
        if self.all.is_empty() {
            return col
                .child(div().text_color(muted).child("No other worktrees to attach."))
                .into_any_element();
        }
        let mut list = v_flex().id("attach-list").max_h(px(280.0)).overflow_y_scroll();
        for (pos, &i) in self.shown.iter().enumerate() {
            let c = &self.all[i];
            let selected = pos == self.cursor;
            let mut row = h_flex()
                .id(("attach-row", pos))
                .w_full()
                .gap_2()
                .px_2()
                .py_1()
                .justify_between()
                .child(
                    v_flex()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).truncate().child(c.label.clone()))
                        .child(div().text_size(gpui::px(META_FONT_SIZE)).text_color(muted).truncate().child(c.tilde.clone())),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.attach_at(pos, window, cx)));
            if selected {
                row = row.bg(color(tokens::SELECTION_BG));
            }
            if let Some(reason) = &c.locked {
                let tip = reason.clone().unwrap_or_else(|| "Locked".into());
                row = row.child(
                    div()
                        .id(("attach-lock", pos))
                        .child(icon(IconName::Lock, tokens::TEXT_MUTED))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                );
            }
            list = list.child(row);
        }
        col = col.child(list);
        col.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trlui_core::config::Worktree;
    use trlui_core::ids::WorktreeId;

    fn rec(path: &str, branch: Option<&str>) -> WorktreeRecord {
        WorktreeRecord {
            path: path.into(),
            branch: branch.map(|b| format!("refs/heads/{b}")),
            head: Some("abcdef1234567890".into()),
            ..Default::default()
        }
    }

    fn eq(a: &Path, b: &Path) -> bool {
        a == b
    }

    fn cand(label: &str, tilde: &str) -> AttachCandidate {
        AttachCandidate {
            path: tilde.into(),
            label: label.into(),
            tilde: tilde.into(),
            locked: None,
        }
    }

    #[test]
    fn candidates_exclude_main_prunable_bare_attached() {
        let mut b = rec("/r/b", Some("u/b"));
        b.prunable = true;
        let mut c = rec("/r/c", None);
        c.bare = true;
        let mut e = rec("/r/e", None);
        e.detached = true;
        let mut f = rec("/r/f", Some("u/f"));
        f.locked = true;
        f.lock_reason = Some("usb".into());
        let recs = vec![
            rec("/r/main", Some("main")),
            rec("/r/a", Some("u/a")),
            b,
            c,
            rec("/r/d", Some("u/d")),
            e,
            f,
        ];
        let project = Project {
            last_settings: Default::default(),
            id: ProjectId::new(),
            name: "p".into(),
            root_path: "/r/main".into(),
            base_remote: None,
            default_branch: None,
            worktrees: vec![Worktree {
                id: WorktreeId::new(),
                path: "/r/d".into(),
                is_main: false,
                created_by_trlui: false,
                owns_branch: false,
                show_archived: false,
                sessions: vec![],
            }],
        };
        let c = candidates(&recs, &project, eq, |p| p.display().to_string());
        assert_eq!(
            c.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            ["u/a", "(detached at abcdef1)", "u/f"]
        );
        assert_eq!(c[2].locked, Some(Some("usb".into())));
    }

    #[test]
    fn rank_empty_query_keeps_order() {
        let c = vec![cand("a", "~/a"), cand("b", "~/b"), cand("c", "~/c")];
        assert_eq!(rank("  ", &c), vec![0, 1, 2]);
    }

    #[test]
    fn rank_filters_and_orders() {
        let c = vec![
            cand("gregory/login-page", "~/p.worktrees/login-page"),
            cand("gregory/logout", "~/p.worktrees/logout"),
            cand("fix-billing", "~/p.worktrees/fix-billing"),
        ];
        assert_eq!(rank("bill", &c), vec![2]);
        assert_eq!(rank("logout", &c)[0], 1);
    }
}
