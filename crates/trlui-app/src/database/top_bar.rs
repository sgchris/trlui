//! The bar above the editor: connection selector, refresh, state and Run/Stop.

use std::time::Duration;

use gpui::{
    StyledText,
    Animation, AnimationExt as _, AnyElement, App, Context, Div, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _, WeakEntity,
    Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::popover::Popover;
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_db::model::{ConnectionConfig, Target, TxState};

use super::connection_form::FormMode;
use super::run::elapsed_text;
use super::session::{Activity, ConnState, DbSession};
use super::view::{DatabaseView, TOP_BAR_HEIGHT};
use crate::theme::{META_FONT_SIZE, Status, color, tokens};
use crate::ui::{cut_styled, cut_text, icon, icon_button};

const MENU_WIDTH: f32 = 360.0;
/// Segoe UI draws its letters this far below the middle of their line.
const LABEL_LIFT: f32 = if cfg!(target_os = "windows") { 2.0 } else { 0.0 };

/// Button text, lifted so it sits centred on Windows.
fn button_label(text: impl Into<gpui::SharedString>) -> Div {
    div().relative().top(px(-LABEL_LIFT)).child(text.into())
}

fn kind_name(target: &Target) -> &'static str {
    match target {
        Target::Postgres(_) => "PostgreSQL",
        Target::Sqlite(_) => "SQLite",
    }
}

/// Grey, pulsing while connecting, accent when connected, red when failed.
fn state_dot(conn: Option<&ConnState>, id: &str) -> AnyElement {
    let hex = match conn {
        Some(ConnState::Connecting | ConnState::Connected(_)) => Status::Running.hex(),
        Some(ConnState::Failed(_)) => Status::Error.hex(),
        _ => Status::Idle.hex(),
    };
    let dot = div().size(px(8.0)).flex_none().rounded_full().bg(color(hex));
    if matches!(conn, Some(ConnState::Connecting)) {
        dot.with_animation(
            format!("connecting-{id}"),
            Animation::new(Duration::from_millis(1200)).repeat(),
            |el, t| el.opacity(0.4 + 0.6 * (1.0 - (2.0 * t - 1.0).abs())),
        )
        .into_any_element()
    } else {
        dot.into_any_element()
    }
}

fn muted() -> Div {
    div()
        .text_size(px(META_FONT_SIZE))
        .text_color(color(tokens::TEXT_MUTED))
}

/// One connection in the selector's list.
fn row(
    index: usize,
    view: WeakEntity<DatabaseView>,
    config: &ConnectionConfig,
    conn: Option<&ConnState>,
    selected: bool,
) -> AnyElement {
    let id = config.id.clone();
    let action = |name: &'static str, tip: &'static str, hex: u32, glyph: IconName| {
        icon_button(format!("{name}-{id}"), glyph)
            .tooltip(tip)
            .text_color(color(hex))
    };
    let (edit, duplicate, delete) = (id.clone(), id.clone(), id.clone());
    let (on_edit, on_duplicate, on_delete, on_select) =
        (view.clone(), view.clone(), view.clone(), view);
    let selector = id.clone();
    h_flex()
        .id(gpui::SharedString::from(format!("connection-{id}")))
        .group("connection-row")
        .debug_selector(move || format!("connection-row-{index}"))
        .w_full()
        .min_h(px(40.0))
        .px(px(8.0))
        .gap_2()
        .items_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .when(selected, |r| r.bg(color(tokens::SELECTION_BG)))
        .when(!selected, |r| r.hover(|r| r.bg(color(tokens::HOVER))))
        .child(state_dot(conn, id.as_str()))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(cut_text(("connection-name", index), config.name.clone()))
                .child(muted().child(cut_text(
                    ("connection-target", index),
                    format!("{} · {}", kind_name(&config.target), config.short_target()),
                ))),
        )
        .child(
            h_flex()
                .when(!selected, |actions| {
                    actions
                        .invisible()
                        .group_hover("connection-row", |a| a.visible())
                })
                .child(
                    action("edit", "Edit", tokens::TEXT_MUTED, IconName::Pencil).on_click(
                        move |_, window, cx| {
                            cx.stop_propagation();
                            on_edit
                                .update(cx, |v, cx| {
                                    v.edit(FormMode::Edit(edit.clone()), window, cx)
                                })
                                .ok();
                        },
                    ),
                )
                .child(
                    action("duplicate", "Duplicate", tokens::TEXT_MUTED, IconName::Copy).on_click(
                        move |_, window, cx| {
                            cx.stop_propagation();
                            on_duplicate
                                .update(cx, |v, cx| {
                                    v.edit(FormMode::Duplicate(duplicate.clone()), window, cx)
                                })
                                .ok();
                        },
                    ),
                )
                .child(
                    action("delete", "Delete", Status::Error.hex(), IconName::Trash).on_click(
                        move |_, window, cx| {
                            cx.stop_propagation();
                            on_delete
                                .update(cx, |v, cx| v.confirm_delete(delete.clone(), window, cx))
                                .ok();
                        },
                    ),
                ),
        )
        .on_click(move |_, window, cx| {
            on_select
                .update(cx, |v, cx| v.select(&selector, window, cx))
                .ok();
        })
        .into_any_element()
}

impl DatabaseView {
    /// The dot and name of the selected connection, opening the list of all.
    fn selector(
        &self,
        session: Option<&Entity<DbSession>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let db = self.db.read(cx);
        let selected = db.selected().cloned();
        let name = selected
            .as_ref()
            .and_then(|id| db.connection(id))
            .map_or_else(String::new, |c| c.name.clone());
        let conn = session.map(|s| s.read(cx).conn().clone());
        let trigger = Button::new("connection-selector")
            .debug_selector(|| "connection-selector".into())
            .ghost()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(state_dot(
                        conn.as_ref(),
                        selected.as_ref().map_or("", |id| id.as_str()),
                    ))
                    .child(button_label(name))
                    .child(icon(IconName::ChevronDown, tokens::TEXT_MUTED)),
            );
        let view = cx.entity().downgrade();
        let toggled = view.clone();
        let db = self.db.clone();
        Popover::new("connections")
            .trigger(trigger)
            .open(self.menu_open)
            .on_open_change(move |open, _, cx| {
                let open = *open;
                toggled
                    .update(cx, |v, cx| {
                        v.menu_open = open;
                        cx.notify();
                    })
                    .ok();
            })
            .content(move |_, _, cx| menu(&db, view.clone(), cx))
    }

    pub(super) fn top_bar(
        &mut self,
        session: Option<Entity<DbSession>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = session.as_ref().map(|s| {
            let s = s.read(cx);
            (s.conn().clone(), s.activity().clone(), s.tx())
        });
        let (conn, activity, tx) =
            state.unwrap_or((ConnState::Disconnected, Activity::Idle, TxState::None));
        // Refresh covers every tab, so any connected one enables it.
        let db = self.db.read(cx);
        let connected = db
            .selected()
            .is_some_and(|id| matches!(db.conn_state(id, cx), ConnState::Connected(_)));
        let status = match &conn {
            ConnState::Connecting => Some(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(muted().child("Connecting…"))
                    .child(
                        Button::new("cancel-connect")
                            .label("Cancel")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(session) = this.session(cx) {
                                    session.update(cx, |s, cx| s.cancel_connect(cx));
                                }
                            })),
                    ),
            ),
            ConnState::Failed(e) => Some(
                h_flex().min_w_0().child(
                    cut_styled(
                        "connection-error",
                        e.message.clone(),
                        StyledText::new(e.message.lines().next().unwrap_or_default().to_string()),
                    )
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(Status::Error.hex())),
                ),
            ),
            _ => None,
        };
        let schema = session.as_ref().and_then(|s| {
            let s = s.read(cx);
            if s.schema_error().is_some() {
                let retry = Button::new("retry-schema")
                    .small()
                    .label("Retry")
                    .debug_selector(|| "retry-schema".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(session) = this.session(cx) {
                            session.update(cx, |s, cx| s.reload_schema(cx));
                        }
                    }));
                Some(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .debug_selector(|| "schema-error".into())
                        .child(muted().child("Couldn't read the schema"))
                        .child(retry)
                        .into_any_element(),
                )
            } else {
                s.schema().truncated.then(|| {
                    muted()
                        .debug_selector(|| "schema-cut".into())
                        .child("Suggestions cover only part of this large database")
                        .into_any_element()
                })
            }
        });
        let transaction = match tx {
            TxState::None => None,
            TxState::Open => Some("Transaction open"),
            TxState::Failed => Some("Transaction failed. Run ROLLBACK"),
        };
        let run = match activity {
            Activity::Running { since, .. } => h_flex()
                .gap_2()
                .items_center()
                .child(muted().child(elapsed_text(since.elapsed())))
                .child(
                    Button::new("stop-query")
                        .danger()
                        .outline()
                        .icon(IconName::Square)
                        .label("Stop")
                        .debug_selector(|| "stop-query".into())
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                ),
            _ => h_flex()
                .gap_2()
                .items_center()
                .child(muted().child(if cfg!(target_os = "macos") {
                    "Cmd+Enter"
                } else {
                    "Ctrl+Enter"
                }))
                .child(
                    Button::new("run-query")
                        .primary()
                        .icon(IconName::Play)
                        .accessibility_label("Run query")
                        .child(button_label("Run query"))
                        .debug_selector(|| "run-query".into())
                        .disabled(matches!(activity, Activity::Exporting { .. }))
                        .on_click(cx.listener(|this, _, window, cx| this.run(window, cx))),
                ),
        };
        h_flex()
            .h(px(TOP_BAR_HEIGHT))
            .flex_none()
            .w_full()
            .px(px(12.0))
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .children((!self.db.read(cx).ui().chat_open).then(|| {
                icon_button("db-chat-show", IconName::PanelLeftOpen)
                    .debug_selector(|| "db-chat-show".into())
                    .tooltip("Show AI chat")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.db
                            .update(cx, |db, cx| db.set_chat_ui(None, Some(true), cx));
                    }))
            }))
            .child(self.selector(session.as_ref(), cx))
            .child(
                icon_button("refresh-schema", IconName::RefreshCw)
                    .tooltip("Refresh the tables used for suggestions")
                    .disabled(!connected)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.db.update(cx, |db, cx| {
                            if let Some(id) = db.selected().cloned() {
                                db.reload_schemas(&id, cx);
                            }
                        });
                    })),
            )
            .children(transaction.map(|text| {
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(color(tokens::WARNING_BG))
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::WARNING_TEXT))
                    .child(text)
            }))
            .children(status)
            .children(schema)
            .child(div().flex_1())
            .child(run)
            .into_any_element()
    }
}

/// The selector's list, with Disconnect and New connection below it.
fn menu(
    db: &Entity<super::state::DbState>,
    view: WeakEntity<DatabaseView>,
    cx: &mut App,
) -> AnyElement {
    let db = db.read(cx);
    let selected = db.selected().cloned();
    let rows: Vec<AnyElement> = db
        .connections()
        .iter()
        .enumerate()
        .map(|(index, config)| {
            let conn = db.conn_state(&config.id, cx);
            let is_selected = selected.as_ref() == Some(&config.id);
            row(index, view.clone(), config, Some(&conn), is_selected)
        })
        .collect();
    let connected = selected
        .is_some_and(|id| matches!(db.conn_state(&id, cx), ConnState::Connected(_)));
    let (disconnect, new) = (view.clone(), view);
    let item = |id: &'static str, label: &'static str| {
        Button::new(id).ghost().label(label).w_full().justify_start()
    };
    v_flex()
        .w(px(MENU_WIDTH))
        .gap_1()
        .child(
            v_flex()
                .id("connection-list")
                .max_h(px(320.0))
                .overflow_y_scroll()
                .children(rows),
        )
        .child(div().h(px(1.0)).w_full().bg(color(tokens::BORDER)))
        .when(connected, |menu| {
            menu.child(item("disconnect", "Disconnect").on_click(move |_, window, cx| {
                disconnect
                    .update(cx, |v, cx| v.disconnect(window, cx))
                    .ok();
            }))
        })
        .child(item("new-connection", "New connection…").on_click(move |_, window, cx| {
            new.update(cx, |v, cx| v.edit(FormMode::New, window, cx))
                .ok();
        }))
        .into_any_element()
}
