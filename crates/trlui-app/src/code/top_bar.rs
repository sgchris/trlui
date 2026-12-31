//! The bar above the files: the worktree selector, and how text is shown.

use std::collections::HashSet;
use std::path::PathBuf;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, actions, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{Disableable as _, h_flex, v_flex};
use gpui_kit_assets::IconName;

use super::state::CodeState;
use super::themes::{self, THEMES};
use super::worktrees::{KnownWorktree, matching, middle_cut};
use crate::theme::{EDITOR_FONT_MAX, EDITOR_FONT_MIN, META_FONT_SIZE, color, tokens};
use crate::ui::{cut_text, icon, icon_button};

pub const TOP_BAR_HEIGHT: f32 = 44.0;
const MENU_WIDTH: f32 = 360.0;
/// With more worktrees than this the menu has a filter.
const UNFILTERED: usize = 8;
/// Longer branch names are cut in the button.
const NAME_CHARS: usize = 40;
/// Segoe UI draws its letters this far below the middle of their line.
const LABEL_LIFT: f32 = if cfg!(target_os = "windows") {
    2.0
} else {
    0.0
};
const CONTEXT: &str = "CodeWorktreeMenu";

actions!(code_worktrees, [MenuUp, MenuDown, MenuConfirm, MenuCancel]);

pub fn bind_keys(cx: &mut App) {
    // Also inside the filter, ahead of what the input does with these keys.
    for context in [CONTEXT.to_string(), format!("{CONTEXT} > Input")] {
        let context = Some(context.as_str());
        cx.bind_keys([
            KeyBinding::new("up", MenuUp, context),
            KeyBinding::new("down", MenuDown, context),
            KeyBinding::new("enter", MenuConfirm, context),
            KeyBinding::new("escape", MenuCancel, context),
        ]);
    }
}

fn muted() -> gpui::Div {
    div()
        .text_size(px(META_FONT_SIZE))
        .text_color(color(tokens::TEXT_MUTED))
}

pub struct TopBar {
    state: Entity<CodeState>,
    menu_open: bool,
    /// The row `Enter` would choose, among those shown.
    highlighted: usize,
    filter: Entity<InputState>,
    /// Holds the focus in a menu without a filter.
    menu_focus: FocusHandle,
    scroll: ScrollHandle,
    /// Worktrees with unsaved files.
    unsaved: HashSet<PathBuf>,
    _subscriptions: [Subscription; 2],
}

impl TopBar {
    pub fn new(state: Entity<CodeState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter worktrees"));
        let typed = cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let first = this.shown(cx).iter().position(|w| !w.missing);
                this.highlight(first.unwrap_or(0), cx);
            }
        });
        let observe = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            menu_open: false,
            highlighted: 0,
            filter,
            menu_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            unsaved: HashSet::new(),
            _subscriptions: [typed, observe],
        }
    }

    /// The worktrees that get a dot in the menu.
    pub fn mark_unsaved(&mut self, worktrees: HashSet<PathBuf>, cx: &mut Context<Self>) {
        if self.unsaved != worktrees {
            self.unsaved = worktrees;
            cx.notify();
        }
    }

    fn has_filter(&self, cx: &App) -> bool {
        self.state.read(cx).worktrees().len() > UNFILTERED
    }

    /// The rows of the menu.
    fn shown(&self, cx: &App) -> Vec<KnownWorktree> {
        let filter = if self.has_filter(cx) {
            self.filter.read(cx).value()
        } else {
            SharedString::default()
        };
        matching(&self.state.read(cx).choices(), &filter)
            .into_iter()
            .cloned()
            .collect()
    }

    fn opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |filter, cx| filter.set_value("", window, cx));
        let selected = self.state.read(cx).selected().map(|w| w.path.clone());
        let rows = self.shown(cx);
        let at = rows.iter().position(|w| Some(&w.path) == selected.as_ref());
        let first = rows.iter().position(|w| !w.missing);
        self.highlight(at.or(first).unwrap_or(0), cx);
    }

    /// Highlight a row and bring it into view.
    fn highlight(&mut self, row: usize, cx: &mut Context<Self>) {
        self.highlighted = row;
        let rows = self.shown(cx);
        // Project headings are children of the list too.
        let headings = (0..=row.min(rows.len().saturating_sub(1)))
            .filter(|&i| {
                i == 0 || rows.get(i).map(|w| &w.project) != rows.get(i - 1).map(|w| &w.project)
            })
            .count();
        self.scroll.scroll_to_item(row + headings);
        cx.notify();
    }

    /// Move the highlight to the next row that can be chosen, if there is one.
    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let rows = self.shown(cx);
        let can = |i: &usize| !rows[*i].missing;
        let next = if down {
            (self.highlighted + 1..rows.len()).find(can)
        } else {
            (0..self.highlighted.min(rows.len())).rev().find(can)
        };
        if let Some(next) = next {
            self.highlight(next, cx);
        }
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let rows = self.shown(cx);
        if let Some(worktree) = rows.get(self.highlighted).filter(|w| !w.missing) {
            self.choose(&worktree.path, cx);
        }
    }

    fn choose(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        self.menu_open = false;
        self.state.update(cx, |state, cx| state.select(path, cx));
        cx.notify();
    }

    fn row(&self, index: usize, worktree: &KnownWorktree, cx: &mut Context<Self>) -> AnyElement {
        let selected = self
            .state
            .read(cx)
            .selected()
            .is_some_and(|w| w.path == worktree.path);
        let missing = worktree.missing;
        let path = worktree.path.clone();
        let selector = format!("code-worktree-{}", path.display());
        let detail: SharedString = if missing {
            format!("{} · Missing on disk", worktree.tilde).into()
        } else {
            worktree.tilde.clone()
        };
        h_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .w_full()
            .min_h(px(40.0))
            .flex_none()
            .px(px(8.0))
            .gap_2()
            .items_center()
            .rounded(px(6.0))
            .when(index == self.highlighted && !missing, |row| {
                row.bg(color(tokens::HOVER))
            })
            .when(selected, |row| row.bg(color(tokens::SELECTION_BG)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        cut_text(("code-worktree-name", index), worktree.name.clone())
                            .when(missing, |name| name.text_color(color(tokens::TEXT_MUTED))),
                    )
                    .child(muted().child(cut_text(("code-worktree-detail", index), detail))),
            )
            .when(self.unsaved.contains(&worktree.path), |row| {
                let path = worktree.path.display().to_string();
                row.child(
                    div()
                        .flex_none()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(color(tokens::ACCENT))
                        .debug_selector(move || format!("code-worktree-unsaved-{path}")),
                )
            })
            .when(selected, |row| {
                row.child(icon(IconName::Check, tokens::ACCENT))
            })
            .when(!missing, |row| {
                row.cursor_pointer()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.highlighted = index;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(&path, cx)))
            })
            .into_any_element()
    }

    fn menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.shown(cx);
        let filtered = self.has_filter(cx);
        let mut list: Vec<AnyElement> = Vec::new();
        for (index, worktree) in rows.iter().enumerate() {
            if index == 0 || rows[index - 1].project != worktree.project {
                list.push(
                    muted()
                        .flex_none()
                        .px(px(8.0))
                        .pt(px(6.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(cut_text(("code-worktree-project", index), worktree.project.clone()))
                        .into_any_element(),
                );
            }
            list.push(self.row(index, worktree, cx));
        }
        v_flex()
            .w(px(MENU_WIDTH))
            .gap_1()
            .key_context(CONTEXT)
            .debug_selector(|| "code-worktree-menu".into())
            .when(!filtered, |menu| menu.track_focus(&self.menu_focus))
            .on_action(cx.listener(|this, _: &MenuUp, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &MenuDown, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &MenuConfirm, _, cx| this.confirm(cx)))
            .on_action(cx.listener(|this, _: &MenuCancel, _, cx| {
                this.menu_open = false;
                cx.notify();
            }))
            .when(filtered, |menu| {
                menu.child(
                    div()
                        .debug_selector(|| "code-worktree-filter".into())
                        .child(Input::new(&self.filter)),
                )
            })
            .when(rows.is_empty(), |menu| {
                menu.child(
                    muted()
                        .debug_selector(|| "code-worktree-none".into())
                        .p(px(8.0))
                        .child("No worktree matches"),
                )
            })
            .child(
                v_flex()
                    .id("code-worktree-list")
                    .max_h(px(320.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(list),
            )
            .into_any_element()
    }

    /// The editor's colour theme, opening the list of all.
    fn theme_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chosen = self.state.read(cx).theme();
        let state = self.state.clone();
        Button::new("code-theme")
            .ghost()
            .label(themes::theme(chosen).name)
            .dropdown_caret(true)
            .tooltip("Editor colour theme")
            .debug_selector(|| "code-theme".into())
            .h(px(28.0))
            .px(px(8.0))
            .text_size(px(META_FONT_SIZE))
            .text_color(color(tokens::TEXT_MUTED))
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for theme in &THEMES {
                    let state = state.clone();
                    let item = PopupMenuItem::new(theme.name).checked(theme.id == chosen);
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        state.update(cx, |state, cx| state.set_theme(theme.id, cx));
                    }));
                }
                menu
            })
    }

    /// How the editor shows text: wrapping and size.
    fn look_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.read(cx);
        let (wrap, size) = (state.wrap(), state.font_size());
        let button = |id: &'static str, name: IconName, tip: &'static str| {
            icon_button(id, name)
                .debug_selector(move || id.into())
                .tooltip(tip)
        };
        let resize = |step: f32| {
            cx.listener(move |this, _, _, cx| {
                this.state
                    .update(cx, |state, cx| state.change_font_size(step, cx));
            })
        };
        h_flex()
            .gap_1()
            .child(
                button("code-wrap", IconName::TextWrap, "Wrap long lines")
                    .toggled(wrap)
                    .when(wrap, |b| {
                        b.icon(icon(IconName::TextWrap, tokens::ACCENT))
                            .bg(color(tokens::SELECTION_BG))
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |state, cx| state.toggle_wrap(cx));
                    })),
            )
            .child(
                button("code-font-smaller", IconName::AArrowDown, "Smaller text")
                    .disabled(size <= EDITOR_FONT_MIN)
                    .on_click(resize(-1.0)),
            )
            .child(
                button("code-font-larger", IconName::AArrowUp, "Larger text")
                    .disabled(size >= EDITOR_FONT_MAX)
                    .on_click(resize(1.0)),
            )
    }

    /// The chosen worktree, opening the list of all.
    fn selector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.read(cx);
        let chosen = state.selected().cloned();
        let empty = state.worktrees().is_empty();
        let label = h_flex()
            .gap_2()
            .items_center()
            .child(icon(IconName::GitBranch, tokens::TEXT_MUTED))
            .map(|label| {
                let text = |text: SharedString| div().relative().top(px(-LABEL_LIFT)).child(text);
                match &chosen {
                    Some(w) => label
                        .child(text(w.project.clone()).text_color(color(tokens::TEXT_MUTED)))
                        .child(text("/".into()).text_color(color(tokens::TEXT_MUTED)))
                        .child(text(middle_cut(&w.name, NAME_CHARS).into())),
                    None => label.child(text("Choose a worktree".into())),
                }
            })
            .child(icon(IconName::ChevronDown, tokens::TEXT_MUTED));
        let trigger = Button::new("code-worktree-selector")
            .ghost()
            .disabled(empty)
            .debug_selector(|| "code-worktree-selector".into())
            .when_some(chosen, |button, w| {
                button.tooltip(format!("{}\n{}", w.name, w.path.display()))
            })
            .child(label);
        let focus = if self.has_filter(cx) {
            self.filter.focus_handle(cx)
        } else {
            self.menu_focus.clone()
        };
        let (toggled, content) = (cx.entity().downgrade(), cx.entity().downgrade());
        Popover::new("code-worktrees")
            .trigger(trigger)
            .open(self.menu_open)
            .track_focus(&focus)
            .on_open_change(move |open, window, cx| {
                let open = *open;
                toggled
                    .update(cx, |this, cx| {
                        this.menu_open = open;
                        if open {
                            this.opened(window, cx);
                        }
                        cx.notify();
                    })
                    .ok();
            })
            .content(move |_, _, cx| {
                content
                    .update(cx, |this, cx| this.menu(cx))
                    .unwrap_or_else(|_| div().into_any_element())
            })
    }
}

impl Render for TopBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h(px(TOP_BAR_HEIGHT))
            .flex_none()
            .w_full()
            .px(px(12.0))
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .child(self.selector(cx))
            .child(div().flex_1())
            .child(self.theme_picker(cx))
            .child(self.look_buttons(cx))
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use trlui_core::TrluiPaths;

    use super::*;
    use crate::code::test_support::{FakeSource, worktree};
    use crate::code::view::CodeView;
    use crate::code::worktrees::KnownWorktree;

    struct Fixture<'a> {
        state: Entity<CodeState>,
        view: Entity<CodeView>,
        cx: &'a mut VisualTestContext,
        _dir: tempfile::TempDir,
    }

    fn open(cx: &mut TestAppContext, list: Vec<KnownWorktree>) -> Fixture<'_> {
        cx.update(|cx| {
            gpui_component::init(cx);
            bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        let source = Rc::new(FakeSource::new(list, Some("/a"), cx));
        let state = cx.update(|cx| cx.new(|cx| CodeState::new(paths, source, cx)));
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| CodeView::new(state.clone(), window, cx));
            built = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let view: Entity<CodeView> = built.unwrap();
        cx.update(|window, cx| {
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        Fixture {
            state,
            view,
            cx,
            _dir: dir,
        }
    }

    fn few() -> Vec<KnownWorktree> {
        let mut gone = worktree("trlui", "old", "/gone");
        gone.missing = true;
        vec![
            worktree("trlui", "master", "/a"),
            gone,
            worktree("trlui", "editor", "/b"),
            worktree("shop", "main", "/c"),
        ]
    }

    /// Nine, one more than fits without a filter.
    fn many() -> Vec<KnownWorktree> {
        let mut list = few();
        for path in ["/d", "/e", "/f", "/g", "/h"] {
            list.push(worktree("zoo", path, path));
        }
        list
    }

    impl Fixture<'_> {
        fn click(&mut self, selector: &'static str) {
            let bounds = self.cx.debug_bounds(selector).expect(selector);
            self.cx
                .simulate_click(bounds.center(), Modifiers::default());
            self.cx.run_until_parked();
        }

        fn keys(&mut self, keys: &str) {
            self.cx.simulate_keystrokes(keys);
            self.cx.run_until_parked();
        }

        fn shows(&mut self, selector: &'static str) -> bool {
            self.cx.debug_bounds(selector).is_some()
        }

        fn selected(&mut self) -> String {
            self.state.read_with(self.cx, |s, _| {
                s.selected().unwrap().path.to_string_lossy().into_owned()
            })
        }

        fn view_is_focused(&mut self) -> bool {
            let view = self.view.clone();
            self.cx
                .update(|window, cx| view.read(cx).focus_handle(cx).is_focused(window))
        }

        fn menu_is_open(&mut self) -> bool {
            self.shows("code-worktree-menu")
        }
    }

    #[gpui::test]
    fn a_click_chooses(cx: &mut TestAppContext) {
        let mut f = open(cx, few());
        f.click("code-worktree-selector");
        assert!(f.menu_is_open());
        assert!(!f.shows("code-worktree-filter"));
        f.click("code-worktree-/c");
        assert_eq!(f.selected(), "/c");
        assert!(!f.menu_is_open());
        assert!(f.view_is_focused());
    }

    #[gpui::test]
    fn a_missing_worktree_cannot_be_chosen(cx: &mut TestAppContext) {
        let mut f = open(cx, few());
        f.click("code-worktree-selector");
        f.click("code-worktree-/gone");
        assert_eq!(f.selected(), "/a");
        assert!(f.menu_is_open());
    }

    #[gpui::test]
    fn arrows_and_enter_choose(cx: &mut TestAppContext) {
        let mut f = open(cx, few());
        f.click("code-worktree-selector");
        // Down from the chosen one, over the missing one.
        f.keys("down enter");
        assert_eq!(f.selected(), "/b");
        assert!(!f.menu_is_open());
        assert!(f.view_is_focused());

        f.click("code-worktree-selector");
        f.keys("down down down enter");
        assert_eq!(f.selected(), "/c", "it stops at the last");
        f.click("code-worktree-selector");
        f.keys("up up up up enter");
        assert_eq!(f.selected(), "/a", "and at the first");
    }

    #[gpui::test]
    fn escape_changes_nothing_and_gives_the_focus_back(cx: &mut TestAppContext) {
        for list in [few(), many()] {
            let mut f = open(cx, list);
            f.click("code-worktree-selector");
            assert!(!f.view_is_focused());
            f.keys("down escape");
            assert!(!f.menu_is_open());
            assert_eq!(f.selected(), "/a");
            assert!(f.view_is_focused());
        }
    }

    #[gpui::test]
    fn many_worktrees_have_a_focused_filter(cx: &mut TestAppContext) {
        let mut f = open(cx, many());
        f.click("code-worktree-selector");
        assert!(f.shows("code-worktree-filter"));
        f.cx.simulate_input("shop");
        f.cx.run_until_parked();
        assert!(f.shows("code-worktree-/c"));
        assert!(!f.shows("code-worktree-/b"));
        f.keys("enter");
        assert_eq!(f.selected(), "/c");
        assert!(!f.menu_is_open());

        // The filter starts empty again, and the arrows work from it.
        f.click("code-worktree-selector");
        assert!(f.shows("code-worktree-/b"));
        f.keys("down enter");
        assert_eq!(f.selected(), "/d");
    }

    #[gpui::test]
    fn a_filter_that_matches_nothing(cx: &mut TestAppContext) {
        let mut f = open(cx, many());
        f.click("code-worktree-selector");
        f.cx.simulate_input("qqq");
        f.cx.run_until_parked();
        assert!(f.shows("code-worktree-none"));
        f.keys("down enter");
        assert_eq!(f.selected(), "/a");
    }

    #[gpui::test]
    fn with_no_worktrees_the_selector_does_nothing(cx: &mut TestAppContext) {
        let mut f = open(cx, vec![]);
        f.click("code-worktree-selector");
        assert!(!f.menu_is_open());
    }
}
