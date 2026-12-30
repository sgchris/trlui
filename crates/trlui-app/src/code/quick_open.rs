//! The box over the editor that goes to a file or a line.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::Focusable as _;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, FontWeight, HighlightStyle,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, Window, actions, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::input::{Input, InputEvent, InputState, Position};
use gpui_component::{h_flex, v_flex};
use trlui_code::index::{match_recent, parse_query, rank};
use trlui_code::watch::Changes;

use super::documents::Documents;
use super::editor::SCREEN_CONTEXTS;
use super::indexer::Indexer;
use super::state::CodeState;
use super::tree_view::file_icon;
use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::{cut_styled, cut_text, icon};

const CONTEXT: &str = "CodeQuickOpen";
/// Rows in sight; the rest scroll.
const ROWS: usize = 12;
/// How many files the box lists at most.
const RESULTS: usize = 20;
/// The files opened last, whose matches are listed before any other.
const RECENT_FIRST: usize = 20;
const ROW_HEIGHT: f32 = 32.0;
const WIDTH: f32 = 600.0;

actions!(code_quick_open, [OpenQuick, GoToLine, Up, Down, Cancel]);

/// Call after `gpui_component::init` and the editor's keys.
pub fn bind_keys(cx: &mut App) {
    let open = if cfg!(target_os = "macos") {
        "cmd-p"
    } else {
        "ctrl-p"
    };
    for context in SCREEN_CONTEXTS {
        cx.bind_keys([
            KeyBinding::new(open, OpenQuick, Some(context)),
            KeyBinding::new("ctrl-g", GoToLine, Some(context)),
        ]);
    }
    // Also inside the input, ahead of what it does with these keys.
    for context in [CONTEXT.to_string(), format!("{CONTEXT} > Input")] {
        let context = Some(context.as_str());
        cx.bind_keys([
            KeyBinding::new("up", Up, context),
            KeyBinding::new("down", Down, context),
            KeyBinding::new("escape", Cancel, context),
        ]);
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// Below the worktree, `/` separated.
    path: String,
    /// Character positions in `path`.
    matched: Vec<u32>,
}

pub struct QuickOpen {
    documents: Entity<Documents>,
    indexer: Entity<Indexer>,
    input: Entity<InputState>,
    open: bool,
    rows: Vec<Row>,
    /// The pattern the rows are for.
    ranked: Option<String>,
    selected: usize,
    /// `Enter` came before the rows of the text did.
    waiting: bool,
    /// Goes up with every ranking; an earlier one is dropped.
    generation: u64,
    cancel: Arc<AtomicBool>,
    /// Had the focus when the box opened.
    previous: Option<FocusHandle>,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

/// `path` below `root`, `/` separated.
fn relative(path: &std::path::Path, root: &std::path::Path) -> Option<String> {
    let below = path.strip_prefix(root).ok()?;
    Some(below.to_string_lossy().replace('\\', "/"))
}

impl QuickOpen {
    pub fn new(
        state: Entity<CodeState>,
        documents: Entity<Documents>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let indexer = cx.new(|cx| Indexer::new(state, cx));
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Go to file"));
        let typed =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.query_changed(window, cx),
                    InputEvent::PressEnter { .. } => this.confirm(window, cx),
                    InputEvent::Focus | InputEvent::Blur => {}
                },
            );
        let mut root = indexer.read(cx).root().cloned();
        let indexed = cx.observe_in(&indexer, window, move |this, indexer, window, cx| {
            let now = indexer.read(cx).root().cloned();
            if now != root {
                // Nothing of the other worktree stays.
                root = now;
                this.rows.clear();
                // The focus may have gone elsewhere, such as to another tab.
                let held = this.input.read(cx).focus_handle(cx).is_focused(window);
                this.close(held, window, cx);
            } else if this.open {
                // The recent files don't come from the list.
                if !parse_query(&this.input.read(cx).value()).pattern.is_empty() {
                    this.ranked = None;
                    this.rank(true, window, cx);
                }
            }
            cx.notify();
        });
        Self {
            documents,
            indexer,
            input,
            open: false,
            rows: Vec::new(),
            ranked: None,
            selected: 0,
            waiting: false,
            generation: 0,
            cancel: Arc::default(),
            previous: None,
            scroll: ScrollHandle::new(),
            _subscriptions: [typed, indexed],
        }
    }

    #[cfg(test)]
    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    #[cfg(test)]
    pub fn paths(&self) -> Vec<String> {
        self.rows.iter().map(|row| row.path.clone()).collect()
    }

    pub fn disk_changed(&mut self, changes: &Changes, cx: &mut Context<Self>) {
        self.indexer
            .update(cx, |indexer, cx| indexer.disk_changed(changes, cx));
    }

    /// Stop whatever runs, such as before quitting.
    pub fn stop(&self, cx: &App) {
        self.cancel.store(true, Ordering::Relaxed);
        self.indexer.read(cx).stop();
    }

    /// Open the box, or close it when it is open.
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(true, window, cx);
        } else {
            self.show("", window, cx);
        }
    }

    /// Open the box with `text` typed.
    pub fn show(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.indexer.read(cx).root().is_none() {
            return;
        }
        if !self.open {
            self.previous = window.focused(cx);
            // Only watched folders report changes on Linux.
            if cfg!(target_os = "linux") {
                self.indexer.update(cx, |indexer, cx| indexer.rebuild(cx));
            }
        }
        self.open = true;
        self.ranked = None;
        self.rows.clear();
        let text = text.to_string();
        self.input.update(cx, |input, cx| {
            let end = text.chars().count() as u32;
            input.set_value(text, window, cx);
            input.set_cursor_position(Position::new(0, end), window, cx);
        });
        self.query_changed(window, cx);
    }

    fn close(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.waiting = false;
        self.cancel.store(true, Ordering::Relaxed);
        let previous = self.previous.take();
        if restore {
            match previous {
                Some(previous) => window.focus(&previous, cx),
                None => self
                    .documents
                    .update(cx, |documents, cx| documents.focus_active(window, cx)),
            }
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn indexer(&self) -> &Entity<Indexer> {
        &self.indexer
    }

    /// The files opened last, newest first, without the one shown.
    fn recent(&self, cx: &App) -> Vec<String> {
        let documents = self.documents.read(cx);
        let Some(root) = documents.root() else {
            return Vec::new();
        };
        let active = documents.active_path();
        documents
            .recent()
            .iter()
            .filter(|path| Some(path.as_path()) != active)
            .filter_map(|path| relative(path, root))
            .take(RECENT_FIRST)
            .collect()
    }

    fn query_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.waiting = false;
        let text = self.input.read(cx).value();
        let pattern = parse_query(&text).pattern;
        if !pattern.is_empty() {
            if self.ranked.as_deref() != Some(pattern) {
                self.rank(false, window, cx);
            } else {
                // The rows are of this text; a ranking of another may still run.
                self.cancel.store(true, Ordering::Relaxed);
                self.generation += 1;
            }
            cx.notify();
            return;
        }
        // Nothing to rank: the recent files, or a line of the current one.
        self.generation += 1;
        self.cancel.store(true, Ordering::Relaxed);
        self.ranked = Some(String::new());
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        self.rows = if text.is_empty() {
            let rows = self.recent(cx).into_iter();
            rows.map(|path| Row {
                path,
                matched: Vec::new(),
            })
            .collect()
        } else {
            Vec::new()
        };
        if text.is_empty() {
            self.drop_missing(cx);
        }
        cx.notify();
    }

    /// Take the recent files that are gone from the list.
    fn drop_missing(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.indexer.read(cx).root().cloned() else {
            return;
        };
        let rows = self.rows.clone();
        let generation = self.generation;
        let there = cx.background_spawn(async move {
            rows.into_iter()
                .filter(|row| root.join(&row.path).is_file())
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let there = there.await;
            this.update(cx, |this, cx| {
                if this.generation == generation && this.rows != there {
                    this.rows = there;
                    this.selected = this.selected.min(this.rows.len().saturating_sub(1));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Rank the files for the typed pattern; the rows stay until it is done.
    /// With `keep` the selected file stays selected.
    fn rank(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        let pattern = parse_query(&text).pattern.to_string();
        if pattern.is_empty() {
            return;
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        self.generation += 1;
        let generation = self.generation;
        let index = self.indexer.read(cx).index().clone();
        let Some(root) = self.indexer.read(cx).root().cloned() else {
            return;
        };
        let recent = self.recent(cx);
        let ranking = {
            let (pattern, cancel) = (pattern.clone(), self.cancel.clone());
            cx.background_spawn(async move {
                let hits = rank(&index, &pattern, &recent, RESULTS, &cancel)?;
                // The recent ones first, whether or not the index has them yet.
                let mut rows: Vec<Row> = match_recent(&pattern, &recent)
                    .into_iter()
                    .map(|(at, matched)| Row {
                        path: recent[at].clone(),
                        matched,
                    })
                    .filter(|row| root.join(&row.path).is_file())
                    .collect();
                let first: HashSet<String> = rows.iter().map(|row| row.path.clone()).collect();
                let others = hits.into_iter().map(|hit| Row {
                    path: index.files[hit.file].to_string(),
                    matched: hit.matched,
                });
                rows.extend(others.filter(|row| !first.contains(&row.path)));
                rows.truncate(RESULTS);
                Some(rows)
            })
        };
        cx.spawn_in(window, async move |this, cx| {
            let Some(rows) = ranking.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                let kept = keep
                    .then(|| this.rows.get(this.selected))
                    .flatten()
                    .filter(|_| this.selected > 0)
                    .map(|row| row.path.clone());
                this.selected = kept
                    .and_then(|path| rows.iter().position(|row| row.path == path))
                    .unwrap_or(0);
                this.rows = rows;
                this.ranked = Some(pattern);
                this.scroll.scroll_to_item(this.selected);
                if std::mem::take(&mut this.waiting) {
                    this.confirm(window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Go where the text and the selection say.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let text = self.input.read(cx).value();
        let query = parse_query(&text);
        let at = query.line.map(|line| {
            let column = query.column.unwrap_or(1).saturating_sub(1);
            Position::new(line.saturating_sub(1), column)
        });
        let path: PathBuf = if query.pattern.is_empty() && !text.is_empty() {
            let current = self.documents.read(cx).active_path();
            match (current, at) {
                (Some(current), Some(_)) => current.to_path_buf(),
                _ => return,
            }
        } else {
            // Never a file of the text before.
            if self.ranked.as_deref() != Some(query.pattern) {
                self.waiting = true;
                return;
            }
            let root = self.indexer.read(cx).root();
            match (root, self.rows.get(self.selected)) {
                (Some(root), Some(row)) => root.join(&row.path),
                _ => return,
            }
        };
        self.close(false, window, cx);
        self.documents
            .update(cx, |documents, cx| documents.open(path, at, window, cx));
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let last = self.rows.len().saturating_sub(1);
        self.selected = if down {
            (self.selected + 1).min(last)
        } else {
            self.selected.saturating_sub(1)
        };
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    /// What to say when there are no rows.
    fn note(&self, cx: &App) -> Option<String> {
        let text = self.input.read(cx).value();
        let query = parse_query(&text);
        if query.pattern.is_empty() && !text.is_empty() {
            let documents = self.documents.read(cx);
            let name = documents
                .active_path()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned());
            return Some(match (name, query.line) {
                (None, _) => "No file open".to_string(),
                (Some(_), None) => "Type a line number".to_string(),
                (Some(name), Some(line)) => format!("Go to line {line} of {name}"),
            });
        }
        if !self.rows.is_empty() {
            return None;
        }
        if text.is_empty() {
            Some("Type the name of a file".to_string())
        } else {
            (self.ranked.as_deref() == Some(query.pattern)).then(|| "No matching files".to_string())
        }
    }

    fn row(&self, index: usize, row: &Row, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (folder, name) = row.path.rsplit_once('/').unwrap_or(("", &row.path));
        let before = row.path.chars().count() - name.chars().count();
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let highlights: Vec<_> = name
            .char_indices()
            .enumerate()
            .filter(|(i, _)| row.matched.binary_search(&((before + i) as u32)).is_ok())
            .map(|(_, (at, c))| (at..at + c.len_utf8(), bold))
            .collect();
        h_flex()
            .id(("code-quick-row", index))
            .debug_selector(move || format!("code-quick-row-{index}"))
            .w_full()
            .h(px(ROW_HEIGHT))
            .flex_none()
            .px(px(8.0))
            .gap_2()
            .items_center()
            .rounded(px(6.0))
            .cursor_pointer()
            .when(index == self.selected, |r| {
                r.bg(color(tokens::SELECTION_BG))
            })
            .when(index != self.selected, |r| {
                r.hover(|s| s.bg(color(tokens::HOVER)))
            })
            .child(icon(
                file_icon(std::path::Path::new(name)),
                tokens::TEXT_MUTED,
            ))
            .child(
                cut_styled(
                    ("code-quick-name", index),
                    name.to_string(),
                    StyledText::new(name.to_string()).with_highlights(highlights),
                )
                .flex_none()
                .max_w(px(WIDTH * 0.6)),
            )
            .child(
                cut_text(("code-quick-folder", index), folder.to_string())
                    .flex_1()
                    .text_ellipsis_start()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::TEXT_MUTED)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = index;
                this.confirm(window, cx);
            }))
    }
}

impl Render for QuickOpen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div();
        }
        let note = self.note(cx);
        let rows: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| self.row(i, row, cx).into_any_element())
            .collect();
        let muted = |text: String| {
            div()
                .px(px(8.0))
                .py(px(6.0))
                .text_size(px(META_FONT_SIZE))
                .text_color(color(tokens::TEXT_MUTED))
                .child(text)
        };
        let card = v_flex()
            .debug_selector(|| "code-quick".into())
            .key_context(CONTEXT)
            .w(px(WIDTH))
            .max_w_full()
            .p(px(4.0))
            .gap(px(4.0))
            .bg(color(tokens::SURFACE))
            .border_1()
            .border_color(color(tokens::BORDER))
            .rounded(px(12.0))
            .occlude()
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.close(true, window, cx)))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close(true, window, cx)))
            .child(Input::new(&self.input))
            .child(
                v_flex()
                    .id("code-quick-rows")
                    .max_h(px(ROW_HEIGHT * ROWS as f32))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows),
            )
            .children(note.map(muted))
            .children(
                self.indexer
                    .read(cx)
                    .is_building()
                    .then(|| muted("Indexing…".to_string())),
            );
        div()
            .absolute()
            .top(px(12.0))
            .left_0()
            .right_0()
            .px(px(12.0))
            .flex()
            .justify_center()
            .child(card)
    }
}
