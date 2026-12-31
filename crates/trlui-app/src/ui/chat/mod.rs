//! Claude chat view (Spec §7.4): transcript, cards, composer and status bar.

mod composer;
mod error_card;
pub mod format;
mod prompt_card;
mod reveal;
mod session_state;
mod slash;
mod status_bar;
mod tool_card;
mod transcript;

pub use slash::bind_keys;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use gpui_kit_assets::IconName;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, StyleRefinement, Styled, Subscription, Window, div, px,
};
use gpui_component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_component::{h_flex, v_flex};
use trlui_core::ids::{ProjectId, SessionId, WorktreeId};

use composer::Composer;
use prompt_card::PromptForm;

use crate::agent::session_model::ListChange;
use crate::agent::{SessionEntity, SessionEvent};
use crate::state::{AppState, registry};
use crate::theme::{CHAT_FONT_SIZE, META_FONT_SIZE, color, tokens};
use crate::ui::{cut_text, icon, message};
use crate::ui::sidebar::branch_label;

const HEADER_HEIGHT: f32 = 44.0;
/// Widest the transcript and composer grow.
pub(super) const CONTENT_MAX_W: f32 = 760.0;
const LOADING_COPY: &str = "Loading transcript…";

pub struct ChatView {
    session_id: SessionId,
    app_state: Entity<AppState>,
    session: Entity<SessionEntity>,
    scroller: Entity<MessageScrollerState>,
    expanded: HashSet<String>,
    prompt_forms: HashMap<String, PromptForm>,
    composer: Composer,
    slash: slash::SlashMenu,
    copied_until: Option<Instant>,
    /// The search match this thread shows.
    found: Option<reveal::Found>,
    _subs: Vec<Subscription>,
}

impl ChatView {
    pub fn new(
        app_state: Entity<AppState>,
        session_id: SessionId,
        session: Entity<SessionEntity>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        app_state.update(cx, |s, cx| s.load_models(cx));
        let count = session.read(cx).model().items.len();
        let scroller = cx.new(|cx| MessageScrollerState::new(count, cx));
        let draft = app_state.read(cx).draft(&session_id);
        let composer = Composer::new(draft, window, cx);
        let session_sub = cx.subscribe_in(&session, window, |this, _, ev: &SessionEvent, _, cx| {
            match ev {
                SessionEvent::Transcript(change) => this.on_list_change(*change, cx),
                SessionEvent::StatusChanged(_) => cx.notify(),
                _ => {}
            }
        });
        let observe_app = cx.observe(&app_state, |this, _, cx| {
            this.follow_highlight(cx);
            cx.notify();
        });
        let observe_session = cx.observe(&session, |_, _, cx| cx.notify());
        let mut view = Self {
            session_id,
            app_state,
            session,
            scroller,
            expanded: HashSet::new(),
            prompt_forms: HashMap::new(),
            composer,
            slash: Default::default(),
            copied_until: None,
            found: None,
            _subs: vec![session_sub, observe_app, observe_session],
        };
        view.follow_highlight(cx);
        // A draft may be a name half typed.
        view.load_commands(cx);
        view
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &mut App) {
        let handle: FocusHandle = self.composer.focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn on_list_change(&mut self, change: ListChange, cx: &mut Context<Self>) {
        let len = self.session.read(cx).model().items.len();
        message::follow(&self.scroller, &change, len, cx);
        // A loaded transcript may hold the row that was waited for.
        if matches!(change, ListChange::Reset) {
            self.locate_found(cx);
        }
        // A read joining or finishing changes what the whole group draws.
        let changed = match change {
            ListChange::Appended(n) => len.saturating_sub(n)..len,
            ListChange::Updated(i) => i..i + 1,
            _ => 0..0,
        };
        for i in changed {
            if matches!(change, ListChange::Appended(_))
                && let Some(key) =
                    self.session.read(cx).model().inherited_group_key(i, &self.expanded)
            {
                self.expanded.insert(key);
            }
            if let Some(run) = self.session.read(cx).model().read_run(i) {
                self.scroller.update(cx, |s, cx| {
                    s.remeasure_items(run.start..run.end, cx);
                });
            }
        }
        let pending: Vec<String> = self
            .session
            .read(cx)
            .model()
            .pending_prompt_ids()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        self.prompt_forms.retain(|k, _| pending.contains(k));
        cx.notify();
    }

    /// `(project, worktree, path)` of this session's worktree.
    fn location(&self, cx: &App) -> Option<(ProjectId, WorktreeId, PathBuf)> {
        let st = self.app_state.read(cx);
        let (pid, wid) = registry::session_location(st.config(), &self.session_id)?;
        let path = registry::find_worktree(st.config(), &pid, &wid)?.path.clone();
        Some((pid, wid, path))
    }

    /// Session title and live branch above the transcript.
    fn render_header(&self, cx: &App) -> gpui::Div {
        let st = self.app_state.read(cx);
        let title = st
            .config()
            .projects
            .iter()
            .flat_map(|p| &p.worktrees)
            .flat_map(|w| &w.sessions)
            .find(|s| s.id == self.session_id)
            .map(|s| s.title.clone())
            .unwrap_or_default();
        let branch = self.location(cx).map(|(_, wid, _)| branch_label(st.branch(&wid)));
        let chip = branch.map(|b| {
            h_flex()
                .flex_none()
                .max_w(px(260.0))
                .gap_1()
                .px(px(8.0))
                .py(px(2.0))
                .items_center()
                .rounded_full()
                .bg(color(tokens::CHROME))
                .text_size(px(META_FONT_SIZE))
                .text_color(color(tokens::TEXT_MUTED))
                .child(icon(IconName::GitBranch, tokens::TEXT_MUTED).size(px(12.0)))
                .child(cut_text("chat-branch", b))
        });
        div()
            .w_full()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .flex()
            .justify_center()
            .px(px(24.0))
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .child(
                h_flex()
                    .w_full()
                    .max_w(px(CONTENT_MAX_W))
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(CHAT_FONT_SIZE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(cut_text("chat-title", title)),
                    )
                    .children(self.render_session_state(cx))
                    .children(chip),
            )
    }

    fn worktree_path(&self, cx: &App) -> PathBuf {
        self.location(cx).map(|l| l.2).unwrap_or_default()
    }

    fn remeasure_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.scroller
            .update(cx, |s, cx| {
                s.remeasure_items(row..row + 1, cx);
            });
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let loaded = self.session.read(cx).is_loaded();
        let body = if loaded {
            let view = cx.entity();
            MessageScroller::new("chat-scroller", self.scroller.clone(), move |ix, window, cx| {
                view.update(cx, |this, cx| transcript::render_row(this, ix, window, cx))
            })
            // Rows set their own spacing, so hidden ones take no height.
            .with_row_style(StyleRefinement::default().pb(px(0.0)).px(px(0.0)))
            .size_full()
            .into_any_element()
        } else {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(color(tokens::TEXT_MUTED))
                .child(LOADING_COPY)
                .into_any_element()
        };

        let composer = self.render_composer(window, cx);
        let status_bar = self.render_status_bar(cx);
        let header = self.render_header(cx);

        v_flex()
            .size_full()
            .relative()
            .bg(color(tokens::SURFACE))
            .key_context("ChatView")
            .child(header)
            .child(div().flex_1().min_h_0().w_full().child(body))
            .child(composer)
            .child(status_bar)
    }
}
