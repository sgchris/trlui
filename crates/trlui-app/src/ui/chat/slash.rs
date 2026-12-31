//! The list of commands and skills above the composer while a `/` name is
//! typed (Spec §7.4).

use std::ops::Range;

use gpui::{
    AnyElement, App, Context, Entity, FontWeight, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, ScrollStrategy, StatefulInteractiveElement as _, Styled as _,
    UniformListScrollHandle, Window, actions, div, prelude::FluentBuilder as _, px, uniform_list,
};
use trlui_core::claude::SlashCommand;
use trlui_core::claude::commands::matching;

use super::ChatView;
use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::cut_text;

actions!(chat_slash, [SelectPrevious, SelectNext, Take, TakeOrSend, Dismiss]);

/// Around the composer while the list is open.
pub(super) const CONTEXT: &str = "SlashMenu";
const ROW_HEIGHT: f32 = 32.0;
/// More are scrolled to.
const ROWS: usize = 8;

/// Call after `gpui_component::init`, so these win over the text's keys.
pub fn bind_keys(cx: &mut App) {
    let context = Some("SlashMenu > Input");
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, context),
        KeyBinding::new("down", SelectNext, context),
        KeyBinding::new("tab", Take, context),
        KeyBinding::new("enter", TakeOrSend, context),
        KeyBinding::new("escape", Dismiss, context),
    ]);
}

#[derive(Default)]
pub(super) struct SlashMenu {
    selected: usize,
    /// Closed by `Escape` for the name being typed.
    dismissed: bool,
    scroll: UniformListScrollHandle,
}

impl SlashMenu {
    /// The composer's text changed to `text`.
    pub(super) fn typed(&mut self, text: &str) {
        self.selected = 0;
        self.dismissed &= query(text).is_some();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }
}

/// The name being typed: the whole text is `/` and part of one.
pub(super) fn query(text: &str) -> Option<&str> {
    text.strip_prefix('/')
        .filter(|name| !name.contains(char::is_whitespace))
}

pub(super) enum Shown {
    Closed,
    /// `claude` hasn't said yet what it offers.
    Loading,
    /// Never empty.
    Open(Vec<SlashCommand>),
}

impl ChatView {
    pub(super) fn slash_list(&self, cx: &App) -> Shown {
        let text = self.composer.input.read(cx).value();
        let Some(query) = query(&text).filter(|_| !self.slash.dismissed) else {
            return Shown::Closed;
        };
        let state = self.app_state.read(cx);
        if state.spawn_context(&self.session_id).is_err() {
            return Shown::Closed;
        }
        let Some(commands) = state.commands(&self.worktree_path(cx)) else {
            return Shown::Loading;
        };
        let found: Vec<SlashCommand> = matching(&commands, query).into_iter().cloned().collect();
        if found.is_empty() {
            Shown::Closed
        } else {
            Shown::Open(found)
        }
    }

    /// Ask for the list once a name is being typed.
    pub(super) fn load_commands(&mut self, cx: &mut Context<Self>) {
        if query(&self.composer.input.read(cx).value()).is_none() {
            return;
        }
        let cwd = self.worktree_path(cx);
        self.app_state.update(cx, |s, cx| s.load_commands(cwd, cx));
    }

    pub(super) fn move_slash(&mut self, forwards: bool, cx: &mut Context<Self>) {
        let Shown::Open(found) = self.slash_list(cx) else {
            return;
        };
        let step = if forwards { 1 } else { found.len() - 1 };
        self.slash.selected = (self.slash.selected.min(found.len() - 1) + step) % found.len();
        self.slash
            .scroll
            .scroll_to_item(self.slash.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Put the selected name in the composer. With `send`, a name already
    /// typed in full is left to be sent.
    pub(super) fn take_command(&mut self, send: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Open(found) = self.slash_list(cx) else {
            cx.propagate();
            return;
        };
        let command = &found[self.slash.selected.min(found.len() - 1)];
        if send && query(&self.composer.input.read(cx).value()) == Some(&command.name) {
            cx.propagate();
            return;
        }
        let text = format!("/{} ", command.name);
        self.composer.input.update(cx, |input, cx| {
            let end = text.len();
            input.set_value(text, window, cx);
            input.set_selected_range(end..end, cx);
        });
        self.save_draft(cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    pub(super) fn dismiss_slash(&mut self, cx: &mut Context<Self>) {
        self.slash.dismissed = true;
        cx.notify();
    }

    pub(super) fn render_slash(&self, shown: &Shown, cx: &mut Context<Self>) -> Option<AnyElement> {
        let body = match shown {
            Shown::Closed => return None,
            Shown::Loading => div()
                .px(px(8.0))
                .h(px(ROW_HEIGHT))
                .flex()
                .items_center()
                .text_size(px(META_FONT_SIZE))
                .text_color(color(tokens::TEXT_MUTED))
                .child("Loading skills…")
                .into_any_element(),
            Shown::Open(found) => {
                let found = found.clone();
                let selected = self.slash.selected.min(found.len() - 1);
                let height = ROW_HEIGHT * found.len().min(ROWS) as f32;
                let view = cx.entity();
                uniform_list("slash-commands", found.len(), move |range: Range<usize>, _, _| {
                    range
                        .map(|i| row(&view, i, &found[i], i == selected))
                        .collect()
                })
                .track_scroll(&self.slash.scroll)
                .h(px(height))
                .into_any_element()
            }
        };
        Some(
            div()
                .debug_selector(|| "slash-menu".into())
                .w_full()
                .p(px(4.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(color(tokens::BORDER))
                .bg(color(tokens::SURFACE))
                .child(body)
                .into_any_element(),
        )
    }

    #[cfg(test)]
    fn composer_text(&self, cx: &App) -> String {
        self.composer.input.read(cx).value().to_string()
    }

    #[cfg(test)]
    fn slash_shown(&self, cx: &App) -> (Vec<String>, Option<String>) {
        let Shown::Open(found) = self.slash_list(cx) else {
            return (Vec::new(), None);
        };
        let selected = found[self.slash.selected.min(found.len() - 1)].name.clone();
        (found.into_iter().map(|c| c.name).collect(), Some(selected))
    }
}

fn row(view: &Entity<ChatView>, i: usize, command: &SlashCommand, selected: bool) -> AnyElement {
    let view = view.clone();
    let hint = (!command.argument_hint.is_empty()).then(|| {
        cut_text(("slash-hint", i), command.argument_hint.clone())
            .flex_none()
            .max_w(px(200.0))
            .text_size(px(META_FONT_SIZE))
            .text_color(color(tokens::TEXT_MUTED))
    });
    gpui_component::h_flex()
        .id(("slash-row", i))
        .debug_selector(move || format!("slash-row-{i}"))
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(8.0))
        .gap_2()
        .items_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .when(selected, |r| r.bg(color(tokens::SELECTION_BG)))
        .when(!selected, |r| r.hover(|s| s.bg(color(tokens::HOVER))))
        .on_click(move |_, window, cx| {
            view.update(cx, |this, cx| {
                this.slash.selected = i;
                this.take_command(false, window, cx);
            });
        })
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(format!("/{}", command.name)),
        )
        .children(hint)
        .child(
            cut_text(("slash-what", i), command.description.replace('\n', " "))
                .flex_1()
                .text_size(px(META_FONT_SIZE))
                .text_color(color(tokens::TEXT_MUTED)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{AppContext as _, Modifiers, TestAppContext, VisualTestContext};
    use trlui_core::TrluiPaths;
    use trlui_core::config::Config;
    use trlui_core::ids::SessionId;

    use super::*;
    use crate::state::{AppState, registry};

    struct Fixture<'a> {
        view: Entity<ChatView>,
        state: Entity<AppState>,
        id: SessionId,
        cx: &'a mut VisualTestContext,
        _dir: tempfile::TempDir,
    }

    fn command(name: &str) -> SlashCommand {
        SlashCommand {
            name: name.into(),
            description: format!("What {name}\ndoes"),
            argument_hint: String::new(),
            aliases: Vec::new(),
        }
    }

    /// A chat with a `claude` that can't run, offering three commands.
    fn open(cx: &mut TestAppContext) -> Fixture<'_> {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        let mut config = Config::default();
        let res = trlui_core::git::OpenPathResolution {
            main_path: dir.path().to_path_buf(),
            matched_path: dir.path().to_path_buf(),
            is_main: true,
        };
        let opened = registry::apply_open_path(&mut config, &res, registry::same_dir);
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_reduce_motion(true);
            crate::ui::chat::bind_keys(cx);
        });
        let state = cx.new(|cx| AppState::new(paths, config, cx));
        // The real probe first, or it would undo the fake one.
        let mut ready = state.update(cx, |s, _| Box::pin(s.wait_for_toolchain()));
        let started = Instant::now();
        while smol::block_on(smol::future::poll_once(&mut ready)).is_none() {
            cx.run_until_parked();
            assert!(started.elapsed() < Duration::from_secs(30), "no toolchain");
            std::thread::sleep(Duration::from_millis(5));
        }
        let id = state.update(cx, |s, cx| {
            let claude = dir.path().join("no-claude");
            s.set_claude_for_test(claude);
            let commands = ["compact", "code-review", "config"].map(command);
            s.set_commands_for_test(dir.path().to_path_buf(), commands.to_vec());
            s.new_session(&opened.project_id, &opened.worktree_id, cx).unwrap()
        });
        let entity = state.update(cx, |s, cx| s.session_entity(&id, cx).unwrap());
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view =
                cx.new(|cx| ChatView::new(state.clone(), id.clone(), entity.clone(), window, cx));
            built = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let view: Entity<ChatView> = built.unwrap();
        let mut f = Fixture { view, state, id, cx, _dir: dir };
        let started = Instant::now();
        while !entity.read_with(f.cx, |e, _| e.is_loaded()) {
            f.draw();
            assert!(started.elapsed() < Duration::from_secs(5), "not loaded");
            std::thread::sleep(Duration::from_millis(2));
        }
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.focus_composer(window, cx)));
        f.draw();
        f
    }

    impl Fixture<'_> {
        fn draw(&mut self) {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            self.cx.run_until_parked();
        }

        fn type_text(&mut self, text: &str) {
            for c in text.chars() {
                self.cx.simulate_input(&c.to_string());
                self.draw();
            }
        }

        fn press(&mut self, keys: &str) {
            self.cx.simulate_keystrokes(keys);
            self.draw();
        }

        fn text(&mut self) -> String {
            let view = self.view.clone();
            self.cx.update(|_, cx| view.read(cx).composer_text(cx))
        }

        /// The names listed and the one `Enter` would take.
        fn listed(&mut self) -> (Vec<String>, Option<String>) {
            let view = self.view.clone();
            self.cx.update(|_, cx| view.read(cx).slash_shown(cx))
        }

        fn names(&mut self) -> Vec<String> {
            self.listed().0
        }

        fn selected(&mut self) -> Option<String> {
            self.listed().1
        }
    }

    #[gpui::test]
    fn a_slash_lists_commands_and_arrows_choose_one(cx: &mut TestAppContext) {
        let mut f = open(cx);
        f.type_text("hello");
        assert!(f.names().is_empty());
        for _ in 0..5 {
            f.press("backspace");
        }
        f.type_text("/");
        assert_eq!(f.names(), ["compact", "code-review", "config"]);
        assert!(f.cx.debug_bounds("slash-menu").is_some());
        f.type_text("co");
        assert_eq!(f.selected().as_deref(), Some("compact"));
        f.press("down");
        f.press("down");
        assert_eq!(f.selected().as_deref(), Some("config"));
        f.press("down");
        assert_eq!(f.selected().as_deref(), Some("compact"), "it wraps");
        f.press("up");
        f.press("enter");
        assert_eq!(f.text(), "/config ");
        assert!(f.names().is_empty());
        // The draft is kept, and the keys are the text's again.
        let (state, id) = (f.state.clone(), f.id.clone());
        assert_eq!(state.read_with(f.cx, |s, _| s.draft(&id)), "/config ");
        f.type_text("now");
        assert_eq!(f.text(), "/config now");
    }

    #[gpui::test]
    fn tab_and_a_click_take_a_command(cx: &mut TestAppContext) {
        let mut f = open(cx);
        f.type_text("/co");
        f.press("tab");
        assert_eq!(f.text(), "/compact ");
        for _ in 0..9 {
            f.press("backspace");
        }
        f.type_text("/");
        let row = f.cx.debug_bounds("slash-row-1").expect("painted").center();
        f.cx.simulate_click(row, Modifiers::default());
        f.draw();
        assert_eq!(f.text(), "/code-review ");
        f.type_text("x");
        assert_eq!(f.text(), "/code-review x", "the focus is in the text");
    }

    #[gpui::test]
    fn escape_closes_the_list_until_another_slash(cx: &mut TestAppContext) {
        let mut f = open(cx);
        f.type_text("/co");
        f.press("escape");
        assert!(f.names().is_empty());
        assert!(f.cx.debug_bounds("slash-menu").is_none());
        f.type_text("m");
        assert!(f.names().is_empty());
        for _ in 0..4 {
            f.press("backspace");
        }
        f.type_text("/");
        assert_eq!(f.names().len(), 3);
    }

    #[gpui::test]
    fn enter_sends_a_name_typed_in_full_or_matching_nothing(cx: &mut TestAppContext) {
        for text in ["/compact", "/nothing-such"] {
            let mut f = open(cx);
            f.type_text(text);
            f.press("enter");
            assert_eq!(f.text(), "", "{text} was sent");
        }
    }
}
