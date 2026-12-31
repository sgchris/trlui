//! The row of query tabs: choosing, adding, renaming and closing them.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, KeyBinding, KeyDownEvent, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, actions, div, prelude::FluentBuilder as _, px,
};
use gpui_component::Sizable as _;
use gpui_component::{WindowExt as _, h_flex};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_kit_assets::IconName;
use trlui_core::ids::TabId;
use trlui_db::model::TxState;
use trlui_db::tabs::QueryTab;

use super::editor::{INPUT_CONTEXT, SCREEN_CONTEXT};
use super::session::Activity;
use super::view::DatabaseView;
use crate::shell::confirm::{ConfirmSpec, open_confirm_on_primary};
use crate::theme::{
    QUERY_TAB_BAR_HEIGHT, QUERY_TAB_MAX_WIDTH, Status, color, tokens,
};
use crate::ui::icon_button;

actions!(
    database,
    [NewQueryTab, CloseQueryTab, NextQueryTab, PreviousQueryTab]
);

/// The width of the field a tab is renamed in.
const RENAME_WIDTH: f32 = 140.0;

/// Bound in the editor too, so these win over its keys and the app-wide ones.
pub fn bind_keys(cx: &mut App) {
    let (new, close) = if cfg!(target_os = "macos") {
        ("cmd-t", "cmd-w")
    } else {
        ("ctrl-t", "ctrl-w")
    };
    for context in [SCREEN_CONTEXT, INPUT_CONTEXT] {
        cx.bind_keys([
            KeyBinding::new(new, NewQueryTab, Some(context)),
            KeyBinding::new(close, CloseQueryTab, Some(context)),
            KeyBinding::new("ctrl-tab", NextQueryTab, Some(context)),
            KeyBinding::new("ctrl-shift-tab", PreviousQueryTab, Some(context)),
        ]);
    }
}

/// The name being typed for a tab.
pub(super) struct Renaming {
    pub(super) tab: TabId,
    input: Entity<InputState>,
    _events: Subscription,
}

/// What stopping work would lose, a sentence each.
fn lost_work(running: bool, download: bool, transaction: bool) -> Vec<&'static str> {
    [
        (running, "The running query is stopped."),
        (download, "The download in progress is cancelled."),
        (transaction, "Uncommitted changes will be lost."),
    ]
    .into_iter()
    .filter_map(|(applies, sentence)| applies.then_some(sentence))
    .collect()
}

/// `first`, then what is lost.
fn warning(first: &'static str, running: bool, download: bool, transaction: bool) -> String {
    let mut sentences = vec![first];
    sentences.extend(lost_work(running, download, transaction));
    sentences.join(" ")
}

/// What the close dialog says.
fn close_body(running: bool, download: bool, transaction: bool) -> String {
    let first = "This deletes the tab and its query text.";
    warning(first, running, download, transaction)
}

/// What the dialog that deletes a connection says.
pub(super) fn delete_body(running: bool, download: bool, transaction: bool) -> String {
    let first = "This removes the connection, its saved password, the query texts of all its tabs and its AI chats. The database is not touched.";
    warning(first, running, download, transaction)
}

/// What the dialog that disconnects says; empty when nothing would be lost.
pub(super) fn disconnect_body(running: bool, download: bool, transaction: bool) -> String {
    lost_work(running, download, transaction).join(" ")
}

/// The colour of a tab's activity dot, if it has one.
fn dot(activity: &Activity, tx: TxState) -> Option<u32> {
    if !matches!(activity, Activity::Idle) {
        Some(Status::Running.hex())
    } else {
        (tx != TxState::None).then(|| Status::Waiting.hex())
    }
}

impl DatabaseView {
    /// The row of the selected connection's tabs.
    pub(super) fn tab_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let db = self.db.read(cx);
        let Some(tabs) = db
            .selected()
            .and_then(|id| db.connection(id))
            .map(|c| c.tabs.clone())
        else {
            return div().into_any_element();
        };
        // Only when the active tab changes, so the user's scrolling stays.
        if self.scrolled_to.as_ref() != Some(tabs.active()) {
            if let Some(index) = tabs.items().iter().position(|t| &t.id == tabs.active()) {
                self.tab_scroll.scroll_to_item(index);
            }
            self.scrolled_to = Some(tabs.active().clone());
            // Another connection, a delete or the form can change the active
            // tab too. The keys need the focus on an editor that is drawn, and
            // a closing menu or dialog gives it back first.
            cx.defer_in(window, |this, window, cx| {
                if this.renaming.is_none() && !window.has_active_dialog(cx) {
                    this.focus_editor(window, cx);
                }
            });
        }
        let row: Vec<AnyElement> = tabs
            .items()
            .iter()
            .enumerate()
            .map(|(index, tab)| self.tab(index, tab, &tab.id == tabs.active(), cx))
            .collect();
        h_flex()
            .h(px(QUERY_TAB_BAR_HEIGHT))
            .flex_none()
            .w_full()
            .px(px(12.0))
            .gap(px(4.0))
            .items_center()
            .bg(color(tokens::SURFACE))
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .child(
                h_flex()
                    .id("query-tabs")
                    .min_w_0()
                    .gap(px(4.0))
                    .overflow_x_scroll()
                    .track_scroll(&self.tab_scroll)
                    .children(row),
            )
            .child(
                icon_button("new-tab", IconName::Plus)
                    .flex_none()
                    .tooltip("New tab")
                    .debug_selector(|| "new-tab".into())
                    .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx))),
            )
            .into_any_element()
    }

    fn tab(
        &self,
        index: usize,
        tab: &QueryTab,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = tab.id.clone();
        let group = format!("query-tab-{id}");
        let hex = if active {
            tokens::ACCENT
        } else {
            tokens::TEXT_MUTED
        };
        let shell = h_flex()
            .id(gpui::SharedString::from(group.clone()))
            .group(group.clone())
            .debug_selector(move || format!("query-tab-{index}"))
            .flex_none()
            .h(px(28.0))
            .max_w(px(QUERY_TAB_MAX_WIDTH))
            .items_center()
            .rounded(px(6.0))
            .text_color(color(hex))
            .when(active, |t| t.bg(color(tokens::SELECTION_BG)));
        if let Some(renaming) = self.renaming.as_ref().filter(|r| r.tab == id) {
            return shell
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.cancel_rename_tab(window, cx);
                    }
                }))
                .child(div().w(px(RENAME_WIDTH)).child(Input::new(&renaming.input).small()))
                .into_any_element();
        }
        let session = self.db.read(cx).existing_session(&id);
        let work = session.and_then(|s| {
            let s = s.read(cx);
            dot(s.activity(), s.tx())
        });
        let close = id.clone();
        let close_button = icon_button(format!("close-tab-{id}"), IconName::X)
            .tooltip("Close tab")
            .debug_selector(move || format!("close-tab-{index}"))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.confirm_close_tab(close.clone(), window, cx);
            }));
        let name: gpui::SharedString = tab.name.clone().into();
        let tip = name.clone();
        let view = cx.entity().downgrade();
        let (clicked, middle, menu) = (id.clone(), id.clone(), id);
        shell
            .pl(px(8.0))
            .gap(px(4.0))
            .cursor_pointer()
            .when(!active, |t| t.hover(|t| t.bg(color(tokens::HOVER))))
            .children(work.map(|hex| {
                div()
                    .size(px(8.0))
                    .flex_none()
                    .rounded_full()
                    .bg(color(hex))
            }))
            .child(div().min_w_0().truncate().child(name))
            // The space stays, so a tab keeps its width.
            .child(
                div()
                    .flex_none()
                    .when(!active, |c| c.invisible().group_hover(group, |c| c.visible()))
                    .child(close_button),
            )
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                if event.click_count() >= 2 {
                    this.start_rename_tab(&clicked, window, cx);
                } else {
                    this.select_tab(&clicked, window, cx);
                }
            }))
            .on_aux_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                if event.is_middle_click() {
                    this.confirm_close_tab(middle.clone(), window, cx);
                }
            }))
            .context_menu(move |items, _, _| {
                let (view, menu) = (view.clone(), menu.clone());
                items.item(PopupMenuItem::new("Rename").on_click(move |_, window, cx| {
                    view.update(cx, |v, cx| v.start_rename_tab(&menu, window, cx))
                        .ok();
                }))
            })
            .into_any_element()
    }

    /// Put the caret in the active tab's editor.
    fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab(cx)
            && let Some(editor) = self.editor(&tab, window, cx)
        {
            let handle = editor.read(cx).state().focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    /// The active tab has just come into view: its editor takes the caret and
    /// its link opens.
    pub(super) fn show_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_editor(window, cx);
        if let Some(session) = self.session(cx) {
            session.update(cx, |s, cx| s.connect(cx));
        }
        cx.notify();
    }

    pub(super) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_rename_tab(cx);
        let added = self.db.update(cx, |db, cx| {
            let id = db.selected()?.clone();
            db.add_tab(&id, cx)
        });
        if added.is_some() {
            self.show_tab(window, cx);
        }
    }

    pub(super) fn select_tab(&mut self, tab: &TabId, window: &mut Window, cx: &mut Context<Self>) {
        self.end_rename_tab(cx);
        if self.active_tab(cx).as_ref() == Some(tab) {
            self.focus_editor(window, cx);
            return;
        }
        self.db.update(cx, |db, cx| db.activate_tab(tab, cx));
        self.show_tab(window, cx);
    }

    /// Select the tab `step` places to the right, wrapping around.
    pub(super) fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let db = self.db.read(cx);
        let Some(tabs) = db.selected().and_then(|id| db.connection(id)).map(|c| &c.tabs) else {
            return;
        };
        let Some(at) = tabs.items().iter().position(|t| &t.id == tabs.active()) else {
            return;
        };
        let next = (at as isize + step).rem_euclid(tabs.items().len() as isize);
        let next = tabs.items()[next as usize].id.clone();
        self.select_tab(&next, window, cx);
    }

    /// Ask before closing, naming the work it would interrupt.
    pub(super) fn confirm_close_tab(
        &mut self,
        tab: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renaming.is_some() {
            self.end_rename_tab(cx);
            // The dialog gives the focus back, so not to the field just gone.
            self.focus_editor(window, cx);
        }
        let db = self.db.read(cx);
        let Some(name) = db
            .connection_of(&tab)
            .and_then(|c| c.tabs.get(&tab))
            .map(|t| t.name.clone())
        else {
            return;
        };
        let session = db.existing_session(&tab);
        let body = session.map_or_else(
            || close_body(false, false, false),
            |s| {
                let s = s.read(cx);
                close_body(
                    matches!(s.activity(), Activity::Running { .. }),
                    s.export_in_flight(),
                    s.tx() != TxState::None,
                )
            },
        );
        let view = cx.entity().downgrade();
        open_confirm_on_primary(
            ConfirmSpec {
                title: format!("Close “{name}”?").into(),
                body: body.into(),
                items: vec![],
                confirm_label: "Close tab".into(),
                destructive: true,
                focus_cancel: false,
            },
            move |window, cx| {
                view.update(cx, |v, cx| v.close_tab(&tab, window, cx)).ok();
            },
            window,
            cx,
        );
    }

    fn close_tab(&mut self, tab: &TabId, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.active_tab(cx);
        self.db.update(cx, |db, cx| db.close_tab(tab, cx));
        // The dialog returns the focus to where it was, which may be gone.
        if shown != self.active_tab(cx) {
            self.show_tab(window, cx);
        } else {
            self.focus_editor(window, cx);
        }
    }

    pub(super) fn start_rename_tab(
        &mut self,
        tab: &TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.end_rename_tab(cx);
        let db = self.db.read(cx);
        let Some(name) = db
            .connection_of(tab)
            .and_then(|c| c.tabs.get(tab))
            .map(|t| t.name.clone())
        else {
            return;
        };
        let length = name.len();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        input.update(cx, |input, cx| input.set_selected_range(0..length, cx));
        let events = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.end_rename_tab(cx);
                    this.focus_editor(window, cx);
                }
                // The focus stays where the user put it.
                InputEvent::Blur => this.end_rename_tab(cx),
                _ => {}
            },
        );
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.renaming = Some(Renaming {
            tab: tab.clone(),
            input,
            _events: events,
        });
        cx.notify();
    }

    /// Save the name being typed, if any. A blank one keeps the old.
    pub(super) fn end_rename_tab(&mut self, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        let name = renaming.input.read(cx).value();
        self.db
            .update(cx, |db, cx| db.rename_tab(&renaming.tab, &name, cx));
        cx.notify();
    }

    fn cancel_rename_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Dropped first, so the blur that follows saves nothing.
        self.renaming = None;
        self.focus_editor(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{
        Bounds, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
        Pixels, TestAppContext,
    };
    use trlui_core::ids::TabId;
    use trlui_db::model::TxState;

    use super::*;
    use crate::database::session::{Activity, DbSession};
    use crate::database::test_support::sqlite;
    use crate::database::view::tests::{Fixture, connected, open};

    const ENDLESS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c";

    fn pick(macos: &'static str, other: &'static str) -> &'static str {
        if cfg!(target_os = "macos") { macos } else { other }
    }

    fn names(f: &mut Fixture) -> Vec<String> {
        let id = f.id.clone();
        f.db.read_with(f.cx, |db, _| {
            let tabs = db.connection(&id).unwrap().tabs.items();
            tabs.iter().map(|t| t.name.clone()).collect()
        })
    }

    fn ids(f: &mut Fixture) -> Vec<TabId> {
        let id = f.id.clone();
        f.db.read_with(f.cx, |db, _| {
            let tabs = db.connection(&id).unwrap().tabs.items();
            tabs.iter().map(|t| t.id.clone()).collect()
        })
    }

    fn text(f: &mut Fixture, tab: &TabId) -> String {
        f.db.read_with(f.cx, |db, _| db.query_text(tab))
    }

    fn editor_focused(f: &mut Fixture) -> bool {
        let tab = f.tab();
        let view = f.view.clone();
        f.cx.update(|window, cx| {
            let editor = view.read(cx).editors.get(&tab).expect("an editor").clone();
            editor.read(cx).state().focus_handle(cx).is_focused(window)
        })
    }

    fn editor_focused_on_selected(f: &mut Fixture) -> bool {
        let view = f.view.clone();
        f.cx.update(|window, cx| {
            let view = view.read(cx);
            let tab = view.db.read(cx).active_tab().unwrap();
            let editor = view.editors.get(tab).expect("an editor");
            editor.read(cx).state().focus_handle(cx).is_focused(window)
        })
    }

    fn focus_editor(f: &mut Fixture) {
        let view = f.view.clone();
        f.cx.update(|window, cx| {
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        f.draw();
        assert!(editor_focused(f));
    }

    fn press(f: &mut Fixture, key: &str) {
        f.cx.simulate_keystrokes(key);
        f.draw();
    }

    /// A button acts on the key's release.
    fn enter(f: &mut Fixture) {
        let keystroke = gpui::Keystroke::parse("enter").unwrap();
        f.cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        f.cx.simulate_event(gpui::KeyUpEvent { keystroke });
        f.draw();
    }

    fn type_text(f: &mut Fixture, text: &str) {
        f.cx.simulate_input(text);
        f.draw();
    }

    fn click_with(f: &mut Fixture, selector: &'static str, button: MouseButton, count: usize) {
        let position = f.cx.debug_bounds(selector).expect(selector).center();
        for click_count in 1..=count {
            f.cx.simulate_event(MouseDownEvent {
                position,
                modifiers: Modifiers::default(),
                button,
                click_count,
                first_mouse: false,
            });
            f.cx.simulate_event(MouseUpEvent {
                position,
                modifiers: Modifiers::default(),
                button,
                click_count,
            });
            f.draw();
        }
    }

    fn add_tabs(f: &mut Fixture, more: usize) {
        let id = f.id.clone();
        f.db.update(f.cx, |db, cx| {
            for _ in 0..more {
                db.add_tab(&id, cx).unwrap();
            }
        });
        f.draw();
    }

    fn until(f: &mut Fixture, s: &Entity<DbSession>, done: impl Fn(&DbSession) -> bool) {
        let started = Instant::now();
        while !s.read_with(f.cx, |s, _| done(s)) {
            f.draw();
            assert!(started.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn the_body_names_what_is_lost() {
        let stop = " The running query is stopped.";
        let download = " The download in progress is cancelled.";
        let lost = " Uncommitted changes will be lost.";
        for bits in 0..8 {
            let (r, d, t) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
            let mut expected = "This deletes the tab and its query text.".to_string();
            for (on, sentence) in [(r, stop), (d, download), (t, lost)] {
                if on {
                    expected.push_str(sentence);
                }
            }
            assert_eq!(close_body(r, d, t), expected, "{r} {d} {t}");
        }
    }

    #[test]
    fn the_dot_shows_work_and_accent_wins() {
        let running = Activity::Running {
            since: Instant::now(),
            stopping: false,
        };
        let downloading = Activity::Exporting { stopping: false };
        let accent = Some(Status::Running.hex());
        let amber = Some(Status::Waiting.hex());
        assert_eq!(dot(&Activity::Idle, TxState::None), None);
        assert_eq!(dot(&Activity::Idle, TxState::Open), amber);
        assert_eq!(dot(&Activity::Idle, TxState::Failed), amber);
        assert_eq!(dot(&running, TxState::Open), accent);
        assert_eq!(dot(&downloading, TxState::None), accent);
    }

    #[gpui::test]
    fn plus_adds_a_tab_and_focuses_it(cx: &mut TestAppContext) {
        let mut f = open(cx, "select 1");
        let first = f.tab();
        f.click("new-tab");
        assert_eq!(names(&mut f), ["Tab 1", "Tab 2"]);
        assert_eq!(f.tab(), ids(&mut f)[1]);
        type_text(&mut f, "select 9");
        let second = f.tab();
        assert_eq!(text(&mut f, &second), "select 9");
        assert_eq!(text(&mut f, &first), "select 1");
        // The new tab connects when it is shown.
        f.wait(connected);
    }

    #[gpui::test]
    fn a_click_selects_a_tab_and_a_middle_click_asks(cx: &mut TestAppContext) {
        let mut f = open(cx, "select 1");
        f.click("new-tab");
        f.click("query-tab-0");
        assert_eq!(f.tab(), ids(&mut f)[0]);
        assert!(editor_focused(&mut f));
        click_with(&mut f, "query-tab-1", MouseButton::Right, 1);
        assert!(!f.dialog_open());
        press(&mut f, "escape");
        click_with(&mut f, "query-tab-1", MouseButton::Middle, 1);
        assert!(f.dialog_open());
        assert_eq!(names(&mut f).len(), 2);
        f.click("confirm-ok");
        assert_eq!(names(&mut f), ["Tab 1"]);
    }

    #[gpui::test]
    fn closing_always_asks(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        let only = f.tab();
        f.click("close-tab-0");
        assert!(f.dialog_open());
        press(&mut f, "escape");
        assert!(!f.dialog_open());
        assert_eq!(ids(&mut f), std::slice::from_ref(&only));
        f.click("close-tab-0");
        enter(&mut f);
        assert!(!f.dialog_open());
        assert_ne!(f.tab(), only);
    }

    #[gpui::test]
    fn closing_the_only_tab_leaves_an_empty_one(cx: &mut TestAppContext) {
        let mut f = open(cx, "select 1");
        let only = f.tab();
        f.click("close-tab-0");
        f.click("confirm-ok");
        assert_eq!(names(&mut f), ["Tab 1"]);
        assert_ne!(f.tab(), only);
        assert!(f.cx.debug_bounds("query-tab-0").is_some());
        assert!(f.cx.debug_bounds("query-tab-1").is_none());
        type_text(&mut f, "x");
        let new = f.tab();
        assert_eq!(text(&mut f, &new), "x");
    }

    #[gpui::test]
    fn closing_a_busy_tab_warns_and_spares_the_others(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        f.shown();
        f.wait(connected);
        let first = f.tab();
        let held = f.session();
        held.update(f.cx, |s, cx| s.run_now("begin".into(), 0, cx));
        until(&mut f, &held, |s| s.tx() != TxState::None);
        f.click("new-tab");
        f.wait(connected);
        let slow = f.session();
        slow.update(f.cx, |s, cx| s.run_now(ENDLESS.into(), 0, cx));
        f.draw();
        f.click("query-tab-0");
        f.click("close-tab-0");
        assert!(f.dialog_open());
        f.click("confirm-ok");
        assert_eq!(ids(&mut f).len(), 1);
        f.db.read_with(f.cx, |db, _| assert!(db.existing_session(&first).is_none()));
        slow.read_with(f.cx, |s, _| {
            assert!(matches!(s.activity(), Activity::Running { .. }));
        });
        assert!(editor_focused(&mut f));
        slow.update(f.cx, |s, cx| s.stop(cx));
        until(&mut f, &slow, connected);
    }

    #[gpui::test]
    fn rename_with_enter_escape_and_blank(cx: &mut TestAppContext) {
        let mut f = open(cx, "select 1");
        focus_editor(&mut f);
        let tab = f.tab();

        click_with(&mut f, "query-tab-0", MouseButton::Left, 2);
        type_text(&mut f, "orders");
        press(&mut f, "enter");
        assert_eq!(names(&mut f), ["orders"]);
        assert!(editor_focused(&mut f));

        click_with(&mut f, "query-tab-0", MouseButton::Left, 2);
        type_text(&mut f, "zzz");
        press(&mut f, "escape");
        assert_eq!(names(&mut f), ["orders"]);
        assert!(editor_focused(&mut f));

        click_with(&mut f, "query-tab-0", MouseButton::Left, 2);
        press(&mut f, "backspace");
        press(&mut f, "enter");
        assert_eq!(names(&mut f), ["orders"]);
        assert!(editor_focused(&mut f));
        assert_eq!(text(&mut f, &tab), "select 1");
    }

    #[gpui::test]
    fn clicking_away_saves_the_name(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        click_with(&mut f, "query-tab-0", MouseButton::Left, 2);
        type_text(&mut f, "orders");
        f.click("new-tab");
        assert_eq!(names(&mut f), ["orders", "Tab 1"]);
        assert!(editor_focused(&mut f));
    }

    fn inside(f: &mut Fixture, selector: &'static str) -> Bounds<Pixels> {
        let width = f.cx.update(|window, _| window.viewport_size().width);
        let bounds = f.cx.debug_bounds(selector).expect(selector);
        assert!(
            bounds.left() >= Pixels::ZERO && bounds.right() <= width,
            "{selector}: {bounds:?} in {width:?}"
        );
        bounds
    }

    #[gpui::test]
    fn many_tabs_keep_plus_and_the_active_tab_visible(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        add_tabs(&mut f, 39);
        let plus = inside(&mut f, "new-tab");
        assert!(inside(&mut f, "query-tab-39").right() <= plus.left());

        let first = ids(&mut f)[0].clone();
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.select_tab(&first, window, cx)));
        f.draw();
        let plus = inside(&mut f, "new-tab");
        assert!(inside(&mut f, "query-tab-0").right() <= plus.left());
    }

    #[gpui::test]
    fn keys_work_from_the_editor(cx: &mut TestAppContext) {
        let mut f = open(cx, "select 1");
        focus_editor(&mut f);
        let first = f.tab();
        press(&mut f, pick("cmd-t", "ctrl-t"));
        assert_eq!(names(&mut f), ["Tab 1", "Tab 2"]);
        let second = f.tab();
        assert_ne!(first, second);
        assert!(editor_focused(&mut f));
        // Next and previous wrap around.
        for (key, shown) in [
            ("ctrl-tab", &first),
            ("ctrl-tab", &second),
            ("ctrl-shift-tab", &first),
            ("ctrl-shift-tab", &second),
        ] {
            press(&mut f, key);
            assert_eq!(&f.tab(), shown, "{key}");
            assert!(editor_focused(&mut f), "{key}");
        }
        assert_eq!(text(&mut f, &first), "select 1");
        assert_eq!(text(&mut f, &second), "");
        press(&mut f, pick("cmd-w", "ctrl-w"));
        assert!(f.dialog_open());
        enter(&mut f);
        assert_eq!(ids(&mut f), std::slice::from_ref(&first));
        assert!(editor_focused(&mut f));
        assert_eq!(text(&mut f, &first), "select 1");
    }

    #[gpui::test]
    fn switching_connection_shows_its_own_tabs(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        add_tabs(&mut f, 3);
        let other = sqlite("other", f._dir.path().join("other.db"));
        let (a, b) = (f.id.clone(), other.id.clone());
        f.db.update(f.cx, |db, cx| db.save_connection(other, cx));
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.select(&b, window, cx)));
        f.draw();
        assert!(f.cx.debug_bounds("query-tab-0").is_some());
        assert!(f.cx.debug_bounds("query-tab-1").is_none());
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.select(&a, window, cx)));
        f.draw();
        assert!(f.cx.debug_bounds("query-tab-3").is_some());
    }

    fn new_tab_key(f: &mut Fixture) -> usize {
        press(f, pick("cmd-t", "ctrl-t"));
        let db = f.db.clone();
        db.read_with(f.cx, |db, _| {
            let id = db.selected().unwrap();
            db.connection(id).unwrap().tabs.items().len()
        })
    }

    #[gpui::test]
    fn keys_still_work_after_choosing_another_connection(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        let other = sqlite("zzz", f._dir.path().join("zzz.db"));
        f.db.update(f.cx, |db, cx| db.save_connection(other, cx));
        f.draw();
        focus_editor(&mut f);
        f.click("connection-selector");
        f.click("connection-row-1");
        assert_eq!(new_tab_key(&mut f), 2);
        assert!(editor_focused_on_selected(&mut f));
    }

    #[gpui::test]
    fn keys_still_work_after_deleting_and_duplicating(cx: &mut TestAppContext) {
        use crate::database::connection_form::FormMode;

        let mut f = open(cx, "");
        let other = sqlite("zzz", f._dir.path().join("zzz.db"));
        let other_id = other.id.clone();
        f.db.update(f.cx, |db, cx| db.save_connection(other, cx));
        f.draw();
        focus_editor(&mut f);
        let (view, id) = (f.view.clone(), f.id.clone());
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.confirm_delete(id, window, cx)));
        f.draw();
        f.click("confirm-ok");
        assert_eq!(new_tab_key(&mut f), 2);

        f.cx.update(|window, cx| {
            view.update(cx, |v, cx| v.edit(FormMode::Duplicate(other_id), window, cx))
        });
        f.draw();
        press(&mut f, "enter");
        assert!(!f.dialog_open());
        assert_eq!(new_tab_key(&mut f), 2);
    }

    #[gpui::test]
    fn keys_still_work_after_cancelling_a_close_during_a_rename(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        click_with(&mut f, "query-tab-0", MouseButton::Left, 2);
        press(&mut f, pick("cmd-w", "ctrl-w"));
        assert!(f.dialog_open());
        press(&mut f, "escape");
        assert!(!f.dialog_open());
        assert_eq!(new_tab_key(&mut f), 2);
    }

    #[test]
    fn warnings_about_the_whole_connection_name_the_work() {
        assert_eq!(disconnect_body(false, false, false), "");
        assert_eq!(
            disconnect_body(true, true, true),
            "The running query is stopped. The download in progress is cancelled. Uncommitted changes will be lost."
        );
        let delete = "This removes the connection, its saved password, the query texts of all its tabs and its AI chats. The database is not touched.";
        assert_eq!(delete_body(false, false, false), delete);
        assert_eq!(
            delete_body(true, false, false),
            format!("{delete} The running query is stopped.")
        );
    }

    #[gpui::test]
    fn disconnect_asks_about_a_query_in_a_hidden_tab(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        f.shown();
        f.wait(connected);
        let slow = f.session();
        slow.update(f.cx, |s, cx| s.run_now(ENDLESS.into(), 0, cx));
        f.draw();
        f.click("new-tab");
        f.wait(connected);
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.disconnect(window, cx)));
        f.draw();
        assert!(f.dialog_open());
        slow.read_with(f.cx, |s, _| {
            assert!(matches!(s.activity(), Activity::Running { .. }));
        });
        slow.update(f.cx, |s, cx| s.stop(cx));
        until(&mut f, &slow, connected);
    }
}
