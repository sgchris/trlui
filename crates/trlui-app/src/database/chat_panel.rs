//! The AI chat beside the Database screen (database spec §17).

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, StyleRefinement, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_component::resizable::ResizableState;
use gpui_component::{Disableable as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_core::config::SessionSettings;
use trlui_core::ids::{ConnectionId, SessionId};
use trlui_db::assist;
use trlui_db::model::ErrorKind;
use trlui_db::sql::statements::{AtCaret, at_caret};

use super::claude::ClaudeHost;
use super::session::ConnState;
use super::state::Ask;
use super::view::{DatabaseView, TOP_BAR_HEIGHT};
use crate::agent::session_model::Item;
use crate::agent::{SessionEntity, SessionEvent};
use crate::theme::{CHAT_FONT_SIZE, META_FONT_SIZE, Status, color, tokens};
use crate::ui::{composer, cut_text, icon, icon_button, message, pickers};

#[cfg(test)]
mod tests;

pub(super) const CHAT_MIN: f32 = 260.0;
pub(super) const CHAT_MAX: f32 = 640.0;
const PLACEHOLDER: &str = "Ask about your queries…";

/// What the chat panel keeps between frames.
pub(super) struct ChatUi {
    pub host: Rc<dyn ClaudeHost>,
    pub input: Entity<TextareaState>,
    pub split: Entity<ResizableState>,
    scroller: Entity<MessageScrollerState>,
    /// The chat the scroller is laid out for, and its events.
    shown: Option<(SessionId, Subscription)>,
    _subscriptions: [Subscription; 2],
}

impl ChatUi {
    pub fn new(
        host: Rc<dyn ClaudeHost>,
        window: &mut Window,
        cx: &mut Context<DatabaseView>,
    ) -> Self {
        let input = cx.new(|cx| composer::state(PLACEHOLDER, window, cx));
        let keys = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            match event {
                InputEvent::PressEnter { shift: false, .. } => this.submit_question(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });
        let view = cx.entity().downgrade();
        let watched = host.observe(
            Box::new(move |cx| {
                view.update(cx, |_, cx| cx.notify()).ok();
            }),
            cx,
        );
        Self {
            host,
            input,
            split: cx.new(|_| ResizableState::default()),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            shown: None,
            _subscriptions: [keys, watched],
        }
    }
}

/// The selection, if it holds more than blanks.
fn marked(text: &str, range: std::ops::Range<usize>) -> Option<&str> {
    text.get(range).filter(|part| !part.trim().is_empty())
}

/// "Marked: line 3" or "Marked: lines 3–7".
fn marked_label(text: &str, range: &std::ops::Range<usize>) -> String {
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    // A selection ending at a line's start doesn't reach into that line.
    let end = if text[..range.end].ends_with('\n') {
        range.end - 1
    } else {
        range.end
    };
    let (first, last) = (line(range.start), line(end.max(range.start)));
    if first == last {
        format!("Marked: line {first}")
    } else {
        format!("Marked: lines {first}–{last}")
    }
}

fn note(text: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .text_size(px(META_FONT_SIZE))
        .text_color(color(tokens::TEXT_MUTED))
        .child(text.into())
}

/// One row of a chat's transcript.
fn row(index: usize, item: Item) -> AnyElement {
    let content = match item {
        Item::User { text } => {
            let (question, code) = assist::split_shown(&text);
            message::user_frame()
                .debug_selector(|| "db-chat-question".into())
                .child(
                    gpui_component::label::Label::new(question.to_string()).selectable(true),
                )
                .children(code.map(|code| {
                    let fenced = format!("```sql\n{code}\n```");
                    message::markdown(format!("db-marked-{index}"), &fenced)
                }))
                .into_any_element()
        }
        Item::Assistant { message_id, text, .. } if !text.is_empty() => div()
            .debug_selector(|| "db-chat-reply".into())
            .child(message::assistant_block(&message_id, &text))
            .into_any_element(),
        Item::Error(error) => v_flex()
            .w_full()
            .gap_1()
            .text_size(px(CHAT_FONT_SIZE))
            .child(div().text_color(color(Status::Error.hex())).child(error.text))
            .when(!error.stderr_tail.is_empty(), |card| {
                card.child(note(error.stderr_tail))
            })
            .into_any_element(),
        Item::Divider(kind) => message::divider(kind).into_any_element(),
        _ => return div().into_any_element(),
    };
    div()
        .w_full()
        .px(px(12.0))
        .pb(px(12.0))
        .child(content)
        .into_any_element()
}

impl DatabaseView {
    /// The connection's chat and its conversation, with the scroller following it.
    fn follow_chat(
        &mut self,
        connection: &ConnectionId,
        cx: &mut Context<Self>,
    ) -> Option<(SessionId, Entity<SessionEntity>)> {
        let (id, agent) = self.db.update(cx, |db, cx| {
            let id = db.current_chat(connection)?.id;
            let agent = db.agent(&id, cx)?;
            Some((id, agent))
        })?;
        if self.chat.shown.as_ref().is_none_or(|(shown, _)| *shown != id) {
            let count = agent.read(cx).model().items.len();
            self.chat.scroller = cx.new(|cx| MessageScrollerState::new(count, cx));
            let events = cx.subscribe(&agent, |this, agent, event: &SessionEvent, cx| {
                if let SessionEvent::Transcript(change) = event {
                    let len = agent.read(cx).model().items.len();
                    message::follow(&this.chat.scroller, change, len, cx);
                }
                cx.notify();
            });
            self.chat.shown = Some((id.clone(), events));
        }
        Some((id, agent))
    }

    /// The question in the composer and everything it is about.
    fn ask_about(&mut self, question: String, cx: &mut Context<Self>) -> Option<Ask> {
        let tab = self.active_tab(cx)?;
        let session = self.session(cx)?;
        let dialect = self.db.read(cx).connection_of(&tab)?.dialect();
        let (query, caret, selected) = match self.editors.get(&tab) {
            Some(editor) => {
                let state = editor.read(cx).state().read(cx);
                (state.value().to_string(), state.cursor(), state.selected_range())
            }
            None => (self.db.read(cx).query_text(&tab), 0, 0..0),
        };
        let statement = match at_caret(&query, caret, dialect) {
            AtCaret::Run(statement) => query.get(statement.sql).map(String::from),
            _ => None,
        };
        let session = session.read(cx);
        let schema = matches!(session.conn(), ConnState::Connected(_))
            .then(|| session.schema())
            .filter(|schema| !schema.tables.is_empty())
            .map(|schema| assist::schema_text(&schema));
        // Other errors can name the server or the user.
        let failed = session.last().and_then(|ran| match &ran.result {
            Err(e) if e.kind == ErrorKind::Query => {
                Some((ran.sql.clone(), e.message.clone(), e.position))
            }
            _ => None,
        });
        Some(Ask {
            question,
            marked: marked(&query, selected).map(String::from),
            statement,
            query,
            failed,
            schema,
        })
    }

    pub(super) fn submit_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let question = self.chat.input.read(cx).value().trim().to_string();
        let Some(connection) = self.db.read(cx).selected().cloned() else {
            return;
        };
        let Some((id, _)) = self.follow_chat(&connection, cx) else {
            return;
        };
        let Ok(access) = self.chat.host.access(cx) else {
            return;
        };
        if question.is_empty() {
            return;
        }
        let Some(ask) = self.ask_about(question, cx) else {
            return;
        };
        let models = self.chat.host.models(cx);
        let sent = self
            .db
            .update(cx, |db, cx| db.ask(&id, ask, access, &models, cx));
        if sent {
            self.chat.input.update(cx, |i, cx| i.set_value("", window, cx));
            self.chat.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        }
    }

    /// The chat's title with the others to pick, a new chat, and hide.
    fn chat_header(&self, connection: &ConnectionId, id: &SessionId, cx: &App) -> gpui::Div {
        let db = self.db.read(cx);
        let title = db.chat(id).map(|c| c.title.clone()).unwrap_or_default();
        let title = if title.is_empty() {
            "New chat".to_string()
        } else {
            title
        };
        let recent: Vec<(SessionId, String)> = db
            .recent_chats(connection)
            .into_iter()
            .map(|c| (c.id, c.title))
            .collect();
        let history = Button::new("db-chat-history")
            .debug_selector(|| "db-chat-history".into())
            .ghost()
            .max_w_full()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .child(cut_text("db-chat-title", title))
                    .child(icon(IconName::ChevronDown, tokens::TEXT_MUTED)),
            )
            .dropdown_menu({
                let (db, connection, current) = (self.db.clone(), connection.clone(), id.clone());
                move |mut menu: PopupMenu, _, _| {
                    if recent.is_empty() {
                        return menu.label("No earlier chats");
                    }
                    for (id, title) in &recent {
                        let (db, connection, id) = (db.clone(), connection.clone(), id.clone());
                        let checked = id == current;
                        menu = menu.item(
                            PopupMenuItem::new(title.clone())
                                .checked(checked)
                                .on_click(move |_, _, cx| {
                                    db.update(cx, |db, cx| db.choose_chat(&connection, &id, cx));
                                }),
                        );
                    }
                    menu
                }
            });
        let (db, connection) = (self.db.clone(), connection.clone());
        let hidden = self.db.clone();
        h_flex()
            .w_full()
            .h(px(TOP_BAR_HEIGHT))
            .flex_none()
            .px(px(8.0))
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .child(h_flex().flex_1().min_w_0().child(history))
            .child(
                icon_button("db-chat-new", IconName::Plus)
                    .debug_selector(|| "db-chat-new".into())
                    .tooltip("New chat")
                    .on_click(move |_, _, cx| {
                        db.update(cx, |db, cx| db.new_chat(&connection, cx));
                    }),
            )
            .child(
                icon_button("db-chat-hide", IconName::PanelLeftClose)
                    .debug_selector(|| "db-chat-hide".into())
                    .tooltip("Hide AI chat")
                    .on_click(move |_, _, cx| {
                        hidden.update(cx, |db, cx| db.set_chat_ui(None, Some(false), cx));
                    }),
            )
    }

    /// The model and effort of the chat.
    fn chat_pickers(&self, id: &SessionId, running: bool, cx: &App) -> AnyElement {
        let chat = self.db.read(cx).chat(id);
        let picked = SessionSettings {
            model: chat.and_then(|c| c.model.clone()),
            effort: chat.and_then(|c| c.effort.clone()),
            mode: None,
        };
        let (db, id) = (self.db.clone(), id.clone());
        let on_pick: pickers::OnPick = Rc::new(move |next, cx| {
            db.update(cx, |db, cx| {
                db.set_chat_picks(&id, next.model, next.effort, cx)
            });
        });
        pickers::bar(&self.chat.host.models(cx), &picked, None, running, on_pick)
    }

    /// The mark, the field and whatever keeps it from sending.
    fn chat_composer(
        &mut self,
        id: &SessionId,
        agent: &Entity<SessionEntity>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let status = agent.read(cx).status();
        let loaded = agent.read(cx).is_loaded();
        let running = matches!(status, Status::Running | Status::Waiting);
        let locked = self.db.read(cx).chats_locked().map(String::from);
        let access = self.chat.host.access(cx).err();
        let unavailable = locked.or(access);
        let session = self.session(cx);
        let offline = !session
            .is_some_and(|s| matches!(s.read(cx).conn(), ConnState::Connected(_)));

        let editor = self.active_tab(cx).and_then(|tab| self.editors.get(&tab).cloned());
        let mark = editor.and_then(|editor| {
            let state = editor.read(cx).state().clone();
            let (text, range) = {
                let s = state.read(cx);
                (s.value(), s.selected_range())
            };
            marked(&text, range.clone())?;
            let chip = h_flex()
                .debug_selector(|| "db-chat-marked".into())
                .gap_1()
                .items_center()
                .child(note(marked_label(&text, &range)))
                .child(
                    icon_button("db-chat-unmark", IconName::X)
                        .debug_selector(|| "db-chat-unmark".into())
                        .tooltip("Unmark")
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| {
                                let caret = s.cursor();
                                s.set_selected_range(caret..caret, cx);
                            });
                        }),
                );
            Some(chip)
        });

        let empty = self.chat.input.read(cx).value().trim().is_empty();
        let button = if running {
            let agent = agent.clone();
            composer::stop_button().on_click(move |_, _, cx| {
                agent.update(cx, |a, cx| a.stop_turn(cx));
            })
        } else {
            composer::send_button()
                .disabled(empty || !loaded || unavailable.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.submit_question(window, cx)))
        };
        let handle = self.chat.input.read(cx).focus_handle(cx);
        let focused = handle.contains_focused(window, cx);
        let pickers = self.chat_pickers(id, running, cx);
        let field = composer::field(
            &self.chat.input,
            false,
            focused,
            move |_, window, cx| window.focus(&handle, cx),
            pickers,
            button,
        );

        v_flex()
            .w_full()
            .flex_none()
            .gap_1()
            .px(px(8.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(color(tokens::BORDER))
            .children(unavailable.map(|why| {
                note(why).debug_selector(|| "db-chat-unavailable".into())
            }))
            .when(offline, |col| {
                col.child(note("Not connected: the AI won't see the schema."))
            })
            .children(mark)
            .child(
                div()
                    .w_full()
                    .debug_selector(|| "db-chat-composer".into())
                    .child(field),
            )
    }

    /// The whole panel, for the selected connection.
    pub(super) fn chat_panel(
        &mut self,
        connection: &ConnectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (id, agent) = self.follow_chat(connection, cx)?;
        let session = agent.read(cx);
        let body = if !session.is_loaded() {
            placeholder("Loading transcript…")
        } else if session.model().items.is_empty() {
            placeholder("Ask about your queries, or mark part of one first.")
                .debug_selector(|| "db-chat-empty".into())
        } else {
            let shown = agent.clone();
            let scroller = self.chat.scroller.clone();
            div().size_full().child(
                MessageScroller::new("db-chat-scroller", scroller, move |ix, _, cx| {
                    match shown.read(cx).model().items.get(ix).cloned() {
                        Some(item) => row(ix, item),
                        None => div().into_any_element(),
                    }
                })
                // Rows set their own spacing, so hidden ones take no height.
                .with_row_style(StyleRefinement::default().pb(px(0.0)).px(px(0.0)))
                .size_full(),
            )
        };
        let header = self.chat_header(connection, &id, cx);
        let composer = self.chat_composer(&id, &agent, window, cx);
        Some(
            v_flex()
                .debug_selector(|| "db-chat".into())
                .size_full()
                .min_w_0()
                .bg(color(tokens::SURFACE))
                .child(header)
                .child(div().flex_1().min_h_0().w_full().pt(px(8.0)).child(body))
                .child(composer)
                .into_any_element(),
        )
    }
}

/// Muted text in the middle of the transcript's place.
fn placeholder(text: &'static str) -> gpui::Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .px(px(24.0))
        .text_center()
        .text_color(color(tokens::TEXT_MUTED))
        .child(text)
}
