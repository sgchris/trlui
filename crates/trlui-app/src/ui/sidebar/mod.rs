//! Left sidebar tree (Spec §7.3): projects → worktrees → sessions / terminals.

mod item_row;
mod project_row;
pub mod search;
mod worktree_row;

pub(crate) use item_row::status_node;

use gpui_kit_assets::IconName;
use gpui::{
    AnyElement, App, AppContext as _, Context, DragMoveEvent, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    actions, div, px,
};
use gpui_component::input::InputState;
use gpui_component::{Disableable as _, Selectable as _, h_flex, v_flex};
use trlui_core::config::{Config, Project, Session, Worktree};
use trlui_core::git::LiveBranch;
use trlui_core::ids::{ProjectId, SessionId, WorktreeId};

use project_row::DraggedProject;
use search::{ThreadSearch, ThreadSearchEvent};

use crate::state::registry::project_move;
use crate::state::{AppState, TerminalRowId, TerminalSummary};
use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::icon_button;

actions!(sidebar, [FocusPrev, FocusNext, ExpandRow, CollapseRow, ActivateRow]);

pub const CONTEXT: &str = "Sidebar";
/// Everything under a project is inset from its name.
const CHILD_INDENT: f32 = 12.0;
/// Space between a project and the rule above the next one.
const PROJECT_GAP: f32 = 12.0;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", FocusPrev, Some(CONTEXT)),
        KeyBinding::new("down", FocusNext, Some(CONTEXT)),
        KeyBinding::new("right", ExpandRow, Some(CONTEXT)),
        KeyBinding::new("left", CollapseRow, Some(CONTEXT)),
        KeyBinding::new("enter", ActivateRow, Some(CONTEXT)),
    ]);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RowKey {
    Project(ProjectId),
    Worktree(ProjectId, WorktreeId),
    Session(SessionId),
    Terminal(WorktreeId, TerminalRowId),
    Archived(ProjectId, WorktreeId),
    ArchivedSession(SessionId),
}

/// Main worktree first, then config order.
pub fn ordered_worktrees(p: &Project) -> Vec<&Worktree> {
    let mut v: Vec<&Worktree> = p.worktrees.iter().collect();
    v.sort_by_key(|w| !w.is_main);
    v
}

fn sessions_where(w: &Worktree, archived: bool) -> Vec<&Session> {
    let mut v: Vec<&Session> = w.sessions.iter().filter(|s| s.archived == archived).collect();
    v.sort_by_key(|s| s.created_at);
    v
}

pub fn active_sessions(w: &Worktree) -> Vec<&Session> {
    sessions_where(w, false)
}

pub fn archived_sessions(w: &Worktree) -> Vec<&Session> {
    sessions_where(w, true)
}

pub fn branch_label(b: Option<&LiveBranch>) -> String {
    match b {
        Some(LiveBranch::Branch(n)) => n.clone(),
        Some(LiveBranch::Detached(s)) => format!("(detached) {s}"),
        None => "…".into(),
    }
}

pub fn archived_label(n: usize) -> Option<String> {
    (n > 0).then(|| format!("Archived ({n})"))
}

pub fn visible_rows(
    config: &Config,
    is_expanded: impl Fn(&ProjectId) -> bool,
    project_missing: impl Fn(&ProjectId) -> bool,
    terminals: impl Fn(&WorktreeId) -> Vec<TerminalSummary>,
) -> Vec<RowKey> {
    let mut rows = Vec::new();
    for p in &config.projects {
        rows.push(RowKey::Project(p.id.clone()));
        if !is_expanded(&p.id) || project_missing(&p.id) {
            continue;
        }
        for w in ordered_worktrees(p) {
            rows.push(RowKey::Worktree(p.id.clone(), w.id.clone()));
            if w.collapsed {
                continue;
            }
            rows.extend(
                active_sessions(w)
                    .into_iter()
                    .map(|s| RowKey::Session(s.id.clone())),
            );
            rows.extend(
                terminals(&w.id)
                    .into_iter()
                    .map(|t| RowKey::Terminal(w.id.clone(), t.id)),
            );
            let archived = archived_sessions(w);
            if !archived.is_empty() {
                rows.push(RowKey::Archived(p.id.clone(), w.id.clone()));
                if w.show_archived {
                    rows.extend(
                        archived
                            .into_iter()
                            .map(|s| RowKey::ArchivedSession(s.id.clone())),
                    );
                }
            }
        }
    }
    rows
}

pub fn move_focus(rows: &[RowKey], current: Option<&RowKey>, delta: isize) -> Option<RowKey> {
    if rows.is_empty() {
        return None;
    }
    let idx = match current.and_then(|c| rows.iter().position(|r| r == c)) {
        Some(i) => (i as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
        None if delta < 0 => rows.len() - 1,
        None => 0,
    };
    Some(rows[idx].clone())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RenameTarget {
    Project(ProjectId),
    Session(SessionId),
    Terminal(TerminalRowId),
}

pub(crate) struct Renaming {
    pub(super) target: RenameTarget,
    pub input: Entity<InputState>,
    pub _sub: Subscription,
}

pub struct SidebarView {
    pub(crate) app_state: Entity<AppState>,
    focus: FocusHandle,
    pub(crate) focused_row: Option<RowKey>,
    pub(crate) renaming: Option<Renaming>,
    /// The dragged project and the gap between projects under the pointer.
    drop_at: Option<(ProjectId, usize)>,
    /// The thread search, shown in place of the tree.
    search: Option<(Entity<ThreadSearch>, Subscription)>,
    _observe: Subscription,
}

impl SidebarView {
    pub fn new(app_state: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&app_state, |_, _, cx| cx.notify());
        Self {
            app_state,
            focus: cx.focus_handle(),
            focused_row: None,
            renaming: None,
            drop_at: None,
            search: None,
            _observe: observe,
        }
    }

    /// Show the thread search and give it the keys.
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let state = self.app_state.clone();
            let view = cx.new(|cx| ThreadSearch::new(state, window, cx));
            let events = cx.subscribe_in(&view, window, |this, _, event, window, cx| {
                let ThreadSearchEvent::Close = event;
                this.close_search(window, cx);
            });
            self.search = Some((view, events));
        }
        if let Some((view, _)) = &self.search {
            view.update(cx, |view, cx| view.focus(window, cx));
        }
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search = None;
        self.app_state.update(cx, |s, cx| s.clear_highlight(cx));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn rows(&self, cx: &App) -> Vec<RowKey> {
        let st = self.app_state.read(cx);
        visible_rows(
            st.config(),
            |p| st.is_expanded(p),
            |p| st.is_project_missing(p),
            |w| st.terminals_for(w, cx),
        )
    }

    fn step_focus(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        self.focused_row = move_focus(&rows, self.focused_row.as_ref(), delta);
        cx.notify();
    }

    fn set_row_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        let row = self.focused_row.clone();
        self.app_state.update(cx, |s, cx| match row {
            Some(RowKey::Project(pid)) => s.set_expanded(&pid, expanded, cx),
            Some(RowKey::Worktree(pid, wid)) => s.set_worktree_expanded(&pid, &wid, expanded, cx),
            _ => {}
        });
    }

    fn activate(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.focused_row.clone() else {
            return;
        };
        self.app_state.update(cx, |s, cx| match row {
            RowKey::Project(pid) => {
                if !s.is_project_missing(&pid) {
                    let open = s.is_expanded(&pid);
                    s.set_expanded(&pid, !open, cx);
                }
            }
            RowKey::Worktree(pid, wid) => s.set_target_worktree(Some((pid, wid)), cx),
            RowKey::Session(id) | RowKey::ArchivedSession(id) => s.select_session(id, cx),
            RowKey::Archived(pid, wid) => s.toggle_show_archived(&pid, &wid, cx),
            RowKey::Terminal(_, tid) => s.select_terminal(tid, cx),
        });
    }

    fn render_row(&mut self, key: &RowKey, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match key {
            RowKey::Project(pid) => self.render_project_row(pid, window, cx),
            RowKey::Worktree(pid, wid) => self.render_worktree_row(pid, wid, cx),
            RowKey::Session(id) => self.render_session_row(id, false, cx),
            RowKey::ArchivedSession(id) => self.render_session_row(id, true, cx),
            RowKey::Terminal(wid, tid) => self.render_terminal_row(wid, *tid, cx),
            RowKey::Archived(pid, wid) => self.render_archived_row(pid, wid, cx),
        }
    }
}

/// Full-width hit area of a row; [`row_body`] and [`rail_cell`] go inside.
pub(crate) fn row_shell(id: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    let id: SharedString = id.into();
    div().id(id.clone()).group(id).w_full().flex().items_center().px(px(8.0))
}

/// The rounded part of a row: selection, hover and keyboard-focus styles.
pub(crate) fn row_body(
    group: impl Into<SharedString>,
    selected: bool,
    focused: bool,
) -> gpui::Div {
    let body = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(if focused {
            color(tokens::ACCENT)
        } else {
            gpui::transparent_black()
        });
    if selected {
        body.bg(color(tokens::SELECTION_BG))
    } else {
        body.group_hover(group.into(), |s| s.bg(color(tokens::HOVER)))
    }
}

/// Where a dragged project will land.
fn drop_line() -> gpui::Div {
    div().absolute().left_0().right_0().h(px(2.0)).bg(color(tokens::ACCENT))
}

/// One segment of the branch rail, with the row's node centred on the line.
pub(crate) fn rail_cell(node: impl IntoElement) -> gpui::Div {
    div()
        .w(px(32.0))
        .h_full()
        .flex_none()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .child(div().absolute().left(px(15.0)).top_0().bottom_0().w(px(1.0)).bg(color(tokens::RAIL)))
        .child(
            div()
                .relative()
                .size(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(color(tokens::CHROME))
                .child(node),
        )
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        let git_ok = self.app_state.read(cx).git_available();
        let state = self.app_state.clone();
        let empty = self.app_state.read(cx).config().projects.is_empty();
        let mut list = v_flex().w_full().pb_2();
        // Each project with its rows is one block, and as a whole a place to drop on.
        let blocks: Vec<&[RowKey]> =
            rows.chunk_by(|_, next| !matches!(next, RowKey::Project(_))).collect();
        let count = blocks.len();
        let drop_gap = self
            .drop_at
            .as_ref()
            .filter(|(id, gap)| {
                cx.has_active_drag()
                    && project_move(self.app_state.read(cx).config(), id, *gap).is_some()
            })
            .map(|(_, gap)| *gap);
        for (i, keys) in blocks.into_iter().enumerate() {
            let mut block = v_flex().w_full().relative().on_drag_move(cx.listener(
                move |this, e: &DragMoveEvent<DraggedProject>, _, cx| {
                    let y = e.event.position.y;
                    if let Some((_, gap)) = &mut this.drop_at
                        && y >= e.bounds.top()
                        && y < e.bounds.bottom()
                    {
                        *gap = if y < e.bounds.center().y { i } else { i + 1 };
                        cx.notify();
                    }
                },
            ));
            for key in keys {
                let el = self.render_row(key, window, cx);
                block = if matches!(key, RowKey::Project(_)) {
                    block.child(el)
                } else {
                    block.child(div().w_full().pl(px(CHILD_INDENT)).child(el))
                };
            }
            if drop_gap == Some(i) {
                // On the rule above the project, if it has one.
                block = block.child(drop_line().top(px(if i == 0 { 0.0 } else { PROJECT_GAP - 1.0 })));
            } else if drop_gap == Some(count) && i + 1 == count {
                block = block.child(drop_line().bottom_0());
            }
            list = list.child(block);
        }
        if empty {
            list = list.child(
                div()
                    .px(px(16.0))
                    .py_2()
                    .text_color(color(tokens::TEXT_MUTED))
                    .child("No projects yet. Add a Git repository to start."),
            );
        }
        let header = h_flex()
            .h(px(40.0))
            .flex_none()
            .items_center()
            .justify_between()
            .pl(px(16.0))
            .pr(px(9.0))
            .child(
                div()
                    .text_size(px(META_FONT_SIZE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(tokens::TEXT_MUTED))
                    .child("Projects"),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        icon_button("thread-search-open", IconName::Search)
                            .debug_selector(|| "thread-search-open".into())
                            .tooltip("Search threads")
                            .selected(self.search.is_some())
                            .on_click(cx.listener(|this, _, window, cx| {
                                match this.search {
                                    Some(_) => this.close_search(window, cx),
                                    None => this.open_search(window, cx),
                                }
                            })),
                    )
                    .child(
                        icon_button("add-project", IconName::FolderPlus)
                            .tooltip("Add project")
                            .disabled(!git_ok)
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.add_project_via_picker(cx))
                            }),
                    ),
            );
        if let Some((search, _)) = &self.search {
            return v_flex()
                .size_full()
                .child(header)
                .child(div().flex_1().min_h_0().child(search.clone()));
        }
        v_flex()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &FocusPrev, _, cx| this.step_focus(-1, cx)))
            .on_action(cx.listener(|this, _: &FocusNext, _, cx| this.step_focus(1, cx)))
            .on_action(cx.listener(|this, _: &ExpandRow, _, cx| this.set_row_expanded(true, cx)))
            .on_action(cx.listener(|this, _: &CollapseRow, _, cx| this.set_row_expanded(false, cx)))
            .on_action(cx.listener(|this, _: &ActivateRow, _, cx| this.activate(cx)))
            .child(header)
            .child(
                div()
                    .id("sidebar-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    // Runs before the blocks' listeners, which refine the gap.
                    .on_drag_move(cx.listener(
                        move |this, e: &DragMoveEvent<DraggedProject>, _, cx| {
                            this.drop_at = e
                                .bounds
                                .contains(&e.event.position)
                                .then(|| (e.drag(cx).id.clone(), count));
                            cx.notify();
                        },
                    ))
                    .on_drop(cx.listener(|this, dragged: &DraggedProject, _, cx| {
                        if let Some((_, gap)) = this.drop_at.take() {
                            this.app_state
                                .update(cx, |s, cx| s.move_project(&dragged.id, gap, cx));
                        }
                    }))
                    .child(list),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::OpenInCode;
    use chrono::{Duration, Utc};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use trlui_core::config::Worktree;

    fn wt(is_main: bool) -> Worktree {
        Worktree {
            id: WorktreeId::new(),
            path: "/r".into(),
            is_main,
            created_by_trlui: false,
            owns_branch: false,
            show_archived: false,
            collapsed: false,
            sessions: vec![],
        }
    }

    fn sess(offset: i64, archived: bool) -> Session {
        let mut s = crate::state::registry::new_empty_session(Utc::now() + Duration::seconds(offset));
        s.archived = archived;
        s
    }

    fn project(worktrees: Vec<Worktree>) -> Project {
        Project {
            last_settings: Default::default(),
            id: ProjectId::new(),
            name: "p".into(),
            root_path: "/r".into(),
            base_remote: None,
            default_branch: None,
            worktrees,
        }
    }

    fn cfg(p: Project) -> Config {
        Config {
            projects: vec![p],
            ..Config::default()
        }
    }

    fn term(id: u64) -> TerminalSummary {
        TerminalSummary {
            id: TerminalRowId(id),
            title: "zsh".into(),
            exited: false,
        }
    }

    #[test]
    fn visible_rows_follow_spec_order() {
        let (mut m, l) = (wt(true), wt(false));
        let (s1, s2, a1) = (sess(0, false), sess(5, false), sess(1, true));
        m.sessions = vec![s2.clone(), a1, s1.clone()];
        let (mid, lid) = (m.id.clone(), l.id.clone());
        let p = project(vec![l, m]);
        let pid = p.id.clone();
        let rows = visible_rows(&cfg(p), |_| true, |_| false, |_| vec![]);
        assert_eq!(
            rows,
            vec![
                RowKey::Project(pid.clone()),
                RowKey::Worktree(pid.clone(), mid.clone()),
                RowKey::Session(s1.id),
                RowKey::Session(s2.id),
                RowKey::Archived(pid.clone(), mid),
                RowKey::Worktree(pid, lid),
            ]
        );
    }

    #[test]
    fn visible_rows_terminals_after_sessions_and_archived_expanded() {
        let mut m = wt(true);
        let (s1, a1) = (sess(0, false), sess(1, true));
        m.show_archived = true;
        m.sessions = vec![s1.clone(), a1.clone()];
        let mid = m.id.clone();
        let p = project(vec![m]);
        let pid = p.id.clone();
        let rows = visible_rows(&cfg(p), |_| true, |_| false, |_| vec![term(7)]);
        assert_eq!(
            rows,
            vec![
                RowKey::Project(pid.clone()),
                RowKey::Worktree(pid.clone(), mid.clone()),
                RowKey::Session(s1.id),
                RowKey::Terminal(mid.clone(), TerminalRowId(7)),
                RowKey::Archived(pid, mid),
                RowKey::ArchivedSession(a1.id),
            ]
        );
    }

    #[test]
    fn visible_rows_hide_children_of_collapsed_or_missing_project() {
        let p = project(vec![wt(true)]);
        let pid = p.id.clone();
        let c = cfg(p);
        assert_eq!(
            visible_rows(&c, |_| false, |_| false, |_| vec![]),
            vec![RowKey::Project(pid.clone())]
        );
        assert_eq!(
            visible_rows(&c, |_| true, |_| true, |_| vec![]),
            vec![RowKey::Project(pid)]
        );
    }

    #[test]
    fn visible_rows_hide_children_of_a_folded_worktree_only() {
        let (mut m, mut l) = (wt(true), wt(false));
        let (s1, a1, s2) = (sess(0, false), sess(1, true), sess(2, false));
        m.collapsed = true;
        m.show_archived = true;
        m.sessions = vec![s1, a1];
        l.sessions = vec![s2.clone()];
        let (mid, lid) = (m.id.clone(), l.id.clone());
        let p = project(vec![m, l]);
        let pid = p.id.clone();
        let terminals = |w: &WorktreeId| if *w == mid { vec![term(7)] } else { vec![] };
        assert_eq!(
            visible_rows(&cfg(p), |_| true, |_| false, terminals),
            vec![
                RowKey::Project(pid.clone()),
                RowKey::Worktree(pid.clone(), mid.clone()),
                RowKey::Worktree(pid, lid),
                RowKey::Session(s2.id),
            ]
        );
    }

    #[test]
    fn branch_label_formats() {
        assert_eq!(
            branch_label(Some(&LiveBranch::Detached("abc1234".into()))),
            "(detached) abc1234"
        );
        assert_eq!(
            branch_label(Some(&LiveBranch::Branch("gregory-chris/x".into()))),
            "gregory-chris/x"
        );
        assert_eq!(branch_label(None), "…");
    }

    #[test]
    fn archived_label_hidden_when_zero() {
        assert_eq!(archived_label(0), None);
        assert_eq!(archived_label(2).as_deref(), Some("Archived (2)"));
    }

    /// The sidebar in a window, showing `config`.
    fn shown<'a>(
        cx: &'a mut TestAppContext,
        dir: &tempfile::TempDir,
        mut config: Config,
    ) -> (Entity<AppState>, Entity<SidebarView>, &'a mut VisualTestContext) {
        // The toolchain probe runs on real threads. After it, projects whose folder
        // doesn't exist are shown as missing.
        cx.executor().allow_parking();
        for p in &mut config.projects {
            p.root_path = dir.path().to_path_buf();
            let inside = p.root_path.clone();
            p.worktrees
                .iter_mut()
                .filter(|w| !w.path.starts_with(&inside))
                .for_each(|w| w.path = inside.clone());
        }
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_reduce_motion(true);
            bind_keys(cx);
        });
        let paths = trlui_core::TrluiPaths::from_base(dir.path().to_path_buf());
        let state = cx.new(|cx| AppState::new(paths, config, cx));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let sidebar = cx.new(|cx| SidebarView::new(state.clone(), window, cx));
            view = Some(sidebar.clone());
            gpui_component::Root::new(sidebar, window, cx)
        });
        draw(cx);
        (state, view.unwrap(), cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn center(cx: &mut VisualTestContext, selector: String) -> gpui::Point<gpui::Pixels> {
        cx.debug_bounds(Box::leak(selector.into_boxed_str())).expect("painted").center()
    }

    #[gpui::test]
    fn worktrees_fold_by_chevron_and_by_key(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut m = wt(true);
        m.sessions = vec![sess(0, false)];
        let wid = m.id.clone();
        let p = project(vec![m]);
        let pid = p.id.clone();
        let (state, view, cx) = shown(cx, &dir, cfg(p));
        let folded = |cx: &mut VisualTestContext| {
            state.read_with(cx, |s, _| s.config().projects[0].worktrees[0].collapsed)
        };

        let chevron = center(cx, format!("wt-chev-{wid}"));
        cx.simulate_click(chevron, Modifiers::default());
        assert!(folded(cx));
        state.read_with(cx, |s, _| assert_eq!(s.target_worktree(), None));
        draw(cx);
        cx.simulate_click(chevron, Modifiers::default());
        assert!(!folded(cx));

        view.update_in(cx, |v, window, cx| {
            v.focused_row = Some(RowKey::Worktree(pid, wid));
            let focus = v.focus.clone();
            window.focus(&focus, cx);
        });
        draw(cx);
        cx.simulate_keystrokes("left");
        assert!(folded(cx));
        cx.simulate_keystrokes("right");
        assert!(!folded(cx));
    }

    #[gpui::test]
    fn a_cut_session_title_is_told_in_full(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut m = wt(true);
        let mut session = sess(0, false);
        session.title = "a long session title ".repeat(30);
        let sid = session.id.clone();
        m.sessions = vec![session];
        let (_, _, cx) = shown(cx, &dir, cfg(project(vec![m])));
        let name = center(cx, format!("sess-name-{sid}"));
        cx.simulate_mouse_move(name, None, Modifiers::default());
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        draw(cx);
        assert!(cx.debug_bounds("cut-full").is_some());
    }

    #[gpui::test]
    fn every_worktree_has_a_button_that_opens_it_in_code(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (mut main, mut linked) = (wt(true), wt(false));
        main.path = dir.path().join("main");
        linked.path = dir.path().join("linked");
        std::fs::create_dir_all(&main.path).unwrap();
        std::fs::create_dir_all(&linked.path).unwrap();
        let worktrees = [(main.id.clone(), main.path.clone()), (linked.id.clone(), linked.path.clone())];
        let p = project(vec![main, linked]);
        let pid = p.id.clone();
        let (_, view, cx) = shown(cx, &dir, cfg(p));
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let asked = asked.clone();
            cx.on_action(move |a: &OpenInCode, _| asked.borrow_mut().push(a.0.clone()));
        });

        for (wid, path) in worktrees {
            // The row's buttons show once it has the focus.
            view.update_in(cx, |v, window, cx| {
                v.focused_row = Some(RowKey::Worktree(pid.clone(), wid.clone()));
                let focus = v.focus.clone();
                window.focus(&focus, cx);
                cx.notify();
            });
            draw(cx);
            let button = center(cx, format!("code-{wid}"));
            cx.simulate_click(button, Modifiers::default());
            cx.run_until_parked();
            assert_eq!(asked.borrow().last(), Some(&path));
        }
        assert_eq!(asked.borrow().len(), 2);
    }

    #[gpui::test]
    fn projects_are_reordered_by_dragging(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let projects: Vec<Project> = (0..3).map(|_| project(vec![wt(true)])).collect();
        let ids: Vec<ProjectId> = projects.iter().map(|p| p.id.clone()).collect();
        let config = Config { projects, ..Config::default() };
        let (state, view, cx) = shown(cx, &dir, config);
        let left = Some(gpui::MouseButton::Left);
        let none = Modifiers::default();
        let order = |cx: &mut VisualTestContext| {
            state.read_with(cx, |s, _| {
                s.config()
                    .projects
                    .iter()
                    .map(|p| ids.iter().position(|i| *i == p.id).unwrap())
                    .collect::<Vec<_>>()
            })
        };
        // Press on a header, move in steps as a hand does, let go.
        let drag = |cx: &mut VisualTestContext, from: usize, to: gpui::Point<gpui::Pixels>| {
            let start = center(cx, format!("proj-{}", ids[from]));
            cx.simulate_mouse_down(start, gpui::MouseButton::Left, none);
            for step in [start + gpui::point(px(0.0), px(6.0)), to, to] {
                cx.simulate_mouse_move(step, left, none);
                draw(cx);
            }
            cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
            draw(cx);
            view.read_with(cx, |v, _| assert_eq!(v.drop_at, None));
            state.read_with(cx, |s, _| {
                assert!(ids.iter().all(|p| s.is_expanded(p)), "a drag is not a click")
            });
        };

        // Onto the upper part of the first project.
        let first = center(cx, format!("proj-{}", ids[0]));
        drag(cx, 2, first - gpui::point(px(0.0), px(8.0)));
        assert_eq!(order(cx), [2, 0, 1]);
        // Below everything.
        drag(cx, 2, gpui::point(first.x, px(700.0)));
        assert_eq!(order(cx), [0, 1, 2]);
        // Back where it was, and outside the list: nothing changes.
        let own = center(cx, format!("proj-{}", ids[1]));
        drag(cx, 1, own + gpui::point(px(2.0), px(0.0)));
        drag(cx, 1, gpui::point(first.x, px(5.0)));
        assert_eq!(order(cx), [0, 1, 2]);

        // A plain click still folds.
        cx.simulate_click(first, none);
        state.read_with(cx, |s, _| assert!(!s.is_expanded(&ids[0])));
    }

    #[gpui::test]
    fn the_list_scrolls_during_a_drag(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let projects: Vec<Project> =
            (0..20).map(|_| project(vec![wt(true), wt(false)])).collect();
        let ids: Vec<ProjectId> = projects.iter().map(|p| p.id.clone()).collect();
        let (state, _, cx) = shown(cx, &dir, Config { projects, ..Config::default() });
        let (left, none) = (gpui::MouseButton::Left, Modifiers::default());
        let start = center(cx, format!("proj-{}", ids[0]));
        cx.simulate_mouse_down(start, left, none);
        let at = start + gpui::point(px(0.0), px(200.0));
        cx.simulate_mouse_move(at, left, none);
        draw(cx);
        cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-100_000.0))),
            ..Default::default()
        });
        draw(cx);
        // Scrolled to the end: the last project is in view, and can be dropped on.
        let last = center(cx, format!("proj-{}", ids[19]));
        cx.simulate_mouse_move(last, left, none);
        draw(cx);
        cx.simulate_mouse_up(last, left, none);
        state.read_with(cx, |s, _| assert_eq!(s.config().projects[18].id, ids[0]));
    }

    #[test]
    fn move_focus_clamps_and_starts() {
        let p = project(vec![wt(true)]);
        let rows = visible_rows(&cfg(p), |_| true, |_| false, |_| vec![]);
        assert_eq!(rows.len(), 2);
        assert_eq!(move_focus(&rows, None, 1), Some(rows[0].clone()));
        assert_eq!(move_focus(&rows, None, -1), rows.last().cloned());
        assert_eq!(move_focus(&rows, Some(&rows[0]), -1), Some(rows[0].clone()));
        assert_eq!(move_focus(&rows, Some(&rows[0]), 1), Some(rows[1].clone()));
        assert_eq!(
            move_focus(&rows, rows.last(), 1),
            rows.last().cloned()
        );
        assert_eq!(move_focus(&[], None, 1), None);
    }
}
