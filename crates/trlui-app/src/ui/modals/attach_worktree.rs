//! Attach Existing Worktree modal (Spec §5.4).

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
use crate::ui::{cut_text, icon};
use gpui_kit_assets::IconName;
use crate::state::AppState;
use crate::state::registry::same_dir;
use crate::theme::{Status, color, tokens};

/// Rows the dropdown offers at once; the search reaches the rest.
const SHOWN_MAX: usize = 5;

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

/// When the worktree's HEAD last moved (commit, checkout, creation).
fn last_activity(worktree: &Path) -> Option<SystemTime> {
    let link = std::fs::read_to_string(worktree.join(".git")).ok()?;
    let git_dir = worktree.join(link.strip_prefix("gitdir:")?.trim());
    ["logs/HEAD", "HEAD"]
        .iter()
        .find_map(|f| std::fs::metadata(git_dir.join(f)).ok()?.modified().ok())
}

/// Most recently active first; unknown times keep their order at the end.
fn newest_first(cands: &mut [AttachCandidate], time: impl Fn(&Path) -> Option<SystemTime>) {
    cands.sort_by_cached_key(|c| std::cmp::Reverse(time(&c.path)));
}

/// What the dropdown lists for `query`.
fn dropdown(query: &str, cands: &[AttachCandidate]) -> Vec<usize> {
    let mut shown = rank(query, cands);
    shown.truncate(SHOWN_MAX);
    shown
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
    let modal = cx.new(|cx| {
        let mut m = AttachWorktreeModal::new(state, pid, input.clone());
        m._task = Some(cx.spawn(async move |this: gpui::WeakEntity<AttachWorktreeModal>, cx| {
            let res = cx
                .background_spawn(async move {
                    let records = git.list_worktrees(&project.root_path).await?;
                    let mut found =
                        candidates(&records, &project, same_dir, |p| paths.shorten_tilde(p));
                    newest_first(&mut found, last_activity);
                    Ok::<_, trlui_core::git::GitError>(found)
                })
                .await;
            this.update(cx, |this, cx| this.loaded(res.map_err(|e| e.to_string()), cx))
            .ok();
        }));
        m
    });
    show(modal, input, window, cx);
}

fn show(modal: Entity<AttachWorktreeModal>, input: Entity<InputState>, window: &mut Window, cx: &mut App) {
    let handle = input.read(cx).focus_handle(cx);
    modal.update(cx, |m, cx| {
        let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Change => {
                    this.shown = dropdown(&input.read(cx).value(), &this.all);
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
    fn new(app_state: Entity<AppState>, project_id: ProjectId, input: Entity<InputState>) -> Self {
        Self {
            app_state,
            project_id,
            input,
            loaded: false,
            all: Vec::new(),
            shown: Vec::new(),
            cursor: 0,
            error: None,
            _task: None,
            _sub: None,
        }
    }

    fn loaded(&mut self, res: Result<Vec<AttachCandidate>, String>, cx: &mut Context<Self>) {
        self.loaded = true;
        match res {
            Ok(c) => {
                self.all = c;
                self.shown = dropdown(&self.input.read(cx).value(), &self.all);
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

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
        if self.shown.is_empty() {
            return col
                .child(div().text_color(muted).child("No matching worktrees."))
                .into_any_element();
        }
        let mut list = v_flex()
            .p_1()
            .border_1()
            .border_color(color(tokens::BORDER))
            .rounded(px(6.0));
        for (pos, &i) in self.shown.iter().enumerate() {
            let c = &self.all[i];
            let selected = pos == self.cursor;
            let mut row = h_flex()
                .id(("attach-row", pos))
                .w_full()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .cursor_pointer()
                .justify_between()
                .child(
                    v_flex()
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(cut_text(("attach-name", pos), c.label.clone())),
                        )
                        .child(
                            div()
                                .text_size(gpui::px(META_FONT_SIZE))
                                .text_color(muted)
                                .child(cut_text(("attach-path", pos), c.tilde.clone())),
                        ),
                )
                .debug_selector(move || format!("attach-row-{pos}"))
                .on_click(cx.listener(move |this, _, window, cx| this.attach_at(pos, window, cx)));
            row = if selected {
                row.bg(color(tokens::SELECTION_BG))
            } else {
                row.hover(|s| s.bg(color(tokens::HOVER)))
            };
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
        if self.all.len() > SHOWN_MAX {
            col = col.child(
                div()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(muted)
                    .child(format!(
                        "Showing {} of {}. Type to search all.",
                        self.shown.len(),
                        self.all.len()
                    )),
            );
        }
        col.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use gpui::{TestAppContext, VisualTestContext};
    use trlui_core::config::Config;
    use trlui_core::paths::TrluiPaths;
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

    fn shown_modal<'a>(
        cx: &'a mut TestAppContext,
        base: &Path,
        cands: Vec<AttachCandidate>,
    ) -> (Entity<AttachWorktreeModal>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_reduce_motion(true);
        });
        // The app state looks for git on real threads.
        cx.executor().allow_parking();
        let paths = TrluiPaths::from_base(base.to_path_buf());
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| gpui::Empty);
            gpui_component::Root::new(view, window, cx)
        });
        let modal = cx.update(|window, cx| {
            let app_state = cx.new(|cx| AppState::new(paths, Config::default(), cx));
            let input = cx.new(|cx| InputState::new(window, cx));
            let modal =
                cx.new(|_| AttachWorktreeModal::new(app_state, ProjectId::new(), input.clone()));
            show(modal.clone(), input, window, cx);
            modal
        });
        cx.update(|_, cx| modal.update(cx, |m, cx| m.loaded(Ok(cands), cx)));
        draw(cx);
        (modal, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn rows_are_visible_under_the_input(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_, cx) = shown_modal(cx, tmp.path(), vec![cand("a", "~/a"), cand("b", "~/b")]);
        for row in ["attach-row-0", "attach-row-1"] {
            let b = cx.debug_bounds(row).expect("row is painted");
            assert!(b.size.height >= px(28.0), "{row}: {b:?}");
        }
    }

    #[gpui::test]
    fn dropdown_offers_at_most_five_and_search_reaches_the_rest(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let cands = ["a", "b", "c", "d", "e", "f", "zebra"]
            .map(|n| cand(n, &format!("~/{n}")))
            .to_vec();
        let (modal, cx) = shown_modal(cx, tmp.path(), cands);
        assert!(cx.debug_bounds("attach-row-4").is_some());
        assert!(cx.debug_bounds("attach-row-5").is_none());

        cx.simulate_input("zebra");
        draw(cx);
        let shown = cx.update(|_, cx| modal.read(cx).shown.clone());
        assert_eq!(shown, vec![6]);
    }

    #[test]
    fn newest_first_puts_unknown_times_last() {
        let at = |s| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
        let mut c = vec![cand("old", "~/old"), cand("unknown", "~/u"), cand("new", "~/new")];
        newest_first(&mut c, |p| match p.to_str().unwrap() {
            "~/old" => Some(at(1)),
            "~/new" => Some(at(2)),
            _ => None,
        });
        assert_eq!(
            c.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            ["new", "old", "unknown"]
        );
    }

    #[test]
    fn last_activity_reads_the_git_dir_the_worktree_points_at() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join("wt");
        let admin = tmp.path().join("admin");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(admin.join("logs")).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        assert_eq!(last_activity(&wt), None);

        let log = std::fs::File::create(admin.join("logs/HEAD")).unwrap();
        let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        log.set_modified(when).unwrap();
        assert_eq!(last_activity(&wt), Some(when));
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
                collapsed: false,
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
