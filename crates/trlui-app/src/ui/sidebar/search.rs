//! Searching the text of every thread, in place of the project tree (Spec §7.3).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, HighlightStyle, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledText, Subscription, Task, Window, actions, div, prelude::FluentBuilder as _,
    px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_core::ids::SessionId;
use trlui_core::transcript::search::{self, Cache, Matcher, Query, Thread, ThreadHits};

use super::branch_label;
use crate::state::{AppState, ThreadInfo};
use crate::theme::{META_FONT_SIZE, Status, color, tokens};
use crate::ui::{cut_styled, cut_text};

pub const CONTEXT: &str = "ThreadSearch";
/// How long after the last key the search starts.
const DEBOUNCE: Duration = Duration::from_millis(150);

actions!(thread_search, [SelectUp, SelectDown, CloseSearch]);

pub fn bind_keys(cx: &mut App) {
    // Also inside the input, ahead of what it does with these keys.
    for context in [CONTEXT.to_string(), format!("{CONTEXT} > Input")] {
        let context = Some(context.as_str());
        cx.bind_keys([
            KeyBinding::new("up", SelectUp, context),
            KeyBinding::new("down", SelectDown, context),
            KeyBinding::new("escape", CloseSearch, context),
        ]);
    }
}

pub enum ThreadSearchEvent {
    Close,
}

/// One line of the list that can be chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// The thread itself, its title marked if that matched.
    Thread(usize),
    Hit(usize, usize),
}

/// What a search found, with what to say about each thread.
struct Results {
    query: Query,
    threads: Vec<ThreadHits>,
    infos: HashMap<SessionId, ThreadInfo>,
}

pub struct ThreadSearch {
    app_state: Entity<AppState>,
    input: Entity<InputState>,
    case: bool,
    word: bool,
    regex: bool,
    /// Transcripts read so far.
    cache: Arc<Mutex<Cache>>,
    /// What the last search was asked for.
    asked: Query,
    results: Option<Results>,
    rows: Vec<Row>,
    selected: usize,
    error: Option<SharedString>,
    searching: bool,
    cancel: Arc<AtomicBool>,
    task: Option<Task<()>>,
    scroll: ScrollHandle,
    _typed: Subscription,
}

impl EventEmitter<ThreadSearchEvent> for ThreadSearch {}

fn lock(cache: &Mutex<Cache>) -> std::sync::MutexGuard<'_, Cache> {
    cache.lock().unwrap_or_else(|e| e.into_inner())
}

/// The messages of each thread, read where a file has changed.
fn read(cache: &Mutex<Cache>, infos: &[ThreadInfo]) -> Vec<Thread> {
    let mut cache = lock(cache);
    infos
        .iter()
        .map(|info| Thread {
            id: info.id.clone(),
            title: info.title.clone(),
            updated_at: info.updated_at,
            messages: cache.messages(&info.id, &info.transcript),
        })
        .collect()
}

fn date(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%e %b %Y").to_string().trim_start().to_string()
}

fn marked(text: &str, ranges: &[std::ops::Range<usize>]) -> StyledText {
    let mark = HighlightStyle {
        background_color: Some(color(tokens::WARNING_BG)),
        ..Default::default()
    };
    StyledText::new(text.to_string())
        .with_highlights(ranges.iter().map(|r| (r.clone(), mark)))
}

impl ThreadSearch {
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search all threads"));
        let typed = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Change => this.search(true, cx),
                InputEvent::PressEnter { .. } => this.open(this.selected, window, cx),
                _ => {}
            }
        });
        let this = Self {
            app_state,
            input,
            case: false,
            word: false,
            regex: false,
            cache: Arc::default(),
            asked: Query::default(),
            results: None,
            rows: Vec::new(),
            selected: 0,
            error: None,
            searching: false,
            cancel: Arc::default(),
            task: None,
            scroll: ScrollHandle::new(),
            _typed: typed,
        };
        // Read ahead, so that the first search is quick.
        let (cache, infos) = (this.cache.clone(), this.app_state.read(cx).threads());
        cx.background_spawn(async move {
            read(&cache, &infos);
        })
        .detach();
        this
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle: FocusHandle = self.input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn query(&self, cx: &App) -> Query {
        Query {
            text: self.input.read(cx).value().to_string(),
            case: self.case,
            word: self.word,
            regex: self.regex,
        }
    }

    /// Search for what is typed now; `wait` for the typing to pause.
    fn search(&mut self, wait: bool, cx: &mut Context<Self>) {
        let query = self.query(cx);
        // The input also reports a change where nothing changed, as on `Enter`.
        if query == self.asked {
            return;
        }
        self.asked = query.clone();
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        self.task = None;
        self.error = None;
        // The mark was of the text searched for before.
        self.app_state.update(cx, |s, cx| s.clear_highlight(cx));
        let matcher = match Matcher::new(&query) {
            Ok(matcher) => matcher,
            Err(why) => {
                self.error = (!query.text.trim().is_empty()).then(|| why.into());
                self.searching = false;
                self.results = None;
                self.rows.clear();
                cx.notify();
                return;
            }
        };
        self.searching = true;
        cx.notify();
        let (cache, cancel) = (self.cache.clone(), self.cancel.clone());
        self.task = Some(cx.spawn(async move |this, cx| {
            if wait {
                cx.background_executor().timer(DEBOUNCE).await;
            }
            let Ok(infos) = this.update(cx, |this, cx| this.app_state.read(cx).threads()) else {
                return;
            };
            let found = cx
                .background_spawn(async move {
                    let threads = read(&cache, &infos);
                    let found = search::search(&threads, &matcher, &cancel)?;
                    let infos = infos.into_iter().map(|i| (i.id.clone(), i)).collect();
                    Some(Results { query, threads: found, infos })
                })
                .await;
            let Some(results) = found else { return };
            this.update(cx, |this, cx| this.show(results, cx)).ok();
        }));
    }

    fn show(&mut self, results: Results, cx: &mut Context<Self>) {
        self.rows = results
            .threads
            .iter()
            .enumerate()
            .flat_map(|(i, thread)| {
                let hits = thread
                    .hits
                    .iter()
                    .enumerate()
                    .filter(|(_, hit)| hit.at != search::At::Title)
                    .map(move |(j, _)| Row::Hit(i, j));
                std::iter::once(Row::Thread(i)).chain(hits)
            })
            .collect();
        self.results = Some(results);
        self.selected = 0;
        self.searching = false;
        self.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let last = self.rows.len().saturating_sub(1);
        self.selected = if down {
            (self.selected + 1).min(last)
        } else {
            self.selected.saturating_sub(1)
        };
        if let Some(&row) = self.rows.get(self.selected) {
            self.scroll.scroll_to_item(self.child_of(row));
        }
        cx.notify();
    }

    /// The place of a row among the list's children: threads hold their hits.
    fn child_of(&self, row: Row) -> usize {
        match row {
            Row::Thread(i) | Row::Hit(i, _) => i,
        }
    }

    fn open(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(&row), Some(results)) = (self.rows.get(index), self.results.as_ref()) else {
            return;
        };
        self.selected = index;
        let (thread, at) = match row {
            Row::Thread(i) => (&results.threads[i], search::At::Title),
            Row::Hit(i, j) => (&results.threads[i], results.threads[i].hits[j].at.clone()),
        };
        let (id, query) = (thread.id.clone(), results.query.clone());
        self.app_state
            .update(cx, |s, cx| s.open_match(id, at, query, cx));
        // The keys stay with the search.
        self.focus(window, cx);
        cx.notify();
    }

    fn row_shell(&self, index: usize, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let selected = index == self.selected;
        div()
            .id(("thread-search-row", index))
            .w_full()
            .min_w_0()
            .rounded(px(6.0))
            .cursor_pointer()
            .when(selected, |r| r.bg(color(tokens::SELECTION_BG)))
            .when(!selected, |r| r.hover(|s| s.bg(color(tokens::HOVER))))
            .on_click(cx.listener(move |this, _, window, cx| this.open(index, window, cx)))
    }

    fn list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(results) = &self.results else {
            return Vec::new();
        };
        let mut blocks = Vec::new();
        let (mut index, mut hit_number) = (0, 0);
        for (i, thread) in results.threads.iter().enumerate() {
            let Some(info) = results.infos.get(&thread.id) else {
                continue;
            };
            let branch = branch_label(self.app_state.read(cx).branch(&info.worktree));
            let title = thread.hits.iter().find(|h| h.at == search::At::Title);
            let ranges = title.map_or(&[][..], |h| &h.ranges);
            let place = format!("{} · {branch} · {}", info.project, date(info.updated_at));
            let header = self
                .row_shell(index, cx)
                .debug_selector(move || format!("thread-search-thread-{i}"))
                .px(px(8.0))
                .py(px(4.0))
                .flex()
                .flex_col()
                .child(
                    cut_styled(("thread-title", i), info.title.clone(), marked(&info.title, ranges))
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(
                    cut_text(("thread-place", i), place)
                        .text_size(px(META_FONT_SIZE))
                        .text_color(color(tokens::TEXT_MUTED)),
                );
            index += 1;
            let mut block = v_flex().w_full().pb(px(4.0)).child(header);
            for (j, hit) in thread.hits.iter().enumerate() {
                if hit.at == search::At::Title {
                    continue;
                }
                let number = hit_number;
                block = block.child(
                    self.row_shell(index, cx)
                        .debug_selector(move || format!("thread-search-hit-{number}"))
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .pl(px(20.0))
                        .pr(px(8.0))
                        .text_size(px(META_FONT_SIZE))
                        .child(cut_styled(
                            SharedString::from(format!("thread-hit-{i}-{j}")),
                            hit.snippet.clone(),
                            marked(&hit.snippet, &hit.ranges),
                        )),
                );
                index += 1;
                hit_number += 1;
            }
            if thread.more > 0 {
                block = block.child(
                    div()
                        .pl(px(20.0))
                        .text_size(px(META_FONT_SIZE))
                        .text_color(color(tokens::TEXT_MUTED))
                        .child(format!("{} more", thread.more)),
                );
            }
            blocks.push(block.into_any_element());
        }
        blocks
    }

    fn status(&self) -> AnyElement {
        let text: SharedString = match (&self.error, &self.results) {
            (Some(error), _) => error.clone(),
            _ if self.searching => "Searching…".into(),
            (None, None) => "".into(),
            (None, Some(results)) if results.threads.is_empty() => "No matches".into(),
            (None, Some(results)) => match results.threads.len() {
                1 => "1 thread".into(),
                n => format!("{n} threads").into(),
            },
        };
        let failed = self.error.is_some();
        div()
            .flex_none()
            .px(px(16.0))
            .py(px(4.0))
            .text_size(px(META_FONT_SIZE))
            .text_color(color(if failed { Status::Error.hex() } else { tokens::TEXT_MUTED }))
            .when(failed, |d| d.debug_selector(|| "thread-search-error".into()))
            .child(text)
            .into_any_element()
    }

    fn toggle(
        &self,
        id: &'static str,
        name: IconName,
        tip: &'static str,
        on: bool,
        flip: fn(&mut Self),
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(name)
            .tooltip(tip)
            .selected(on)
            .debug_selector(move || id.into())
            .on_click(cx.listener(move |this, _, window, cx| {
                flip(this);
                this.search(false, cx);
                this.focus(window, cx);
            }))
    }
}

impl Render for ThreadSearch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toggles = h_flex()
            .child(self.toggle(
                "thread-search-case",
                IconName::CaseSensitive,
                "Match case",
                self.case,
                |this| this.case = !this.case,
                cx,
            ))
            .child(self.toggle(
                "thread-search-word",
                IconName::WholeWord,
                "Match whole word",
                self.word,
                |this| this.word = !this.word,
                cx,
            ))
            .child(self.toggle(
                "thread-search-regex",
                IconName::Regex,
                "Use regular expression",
                self.regex,
                |this| this.regex = !this.regex,
                cx,
            ));
        v_flex()
            .size_full()
            .key_context(CONTEXT)
            .debug_selector(|| "thread-search".into())
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|_, _: &CloseSearch, _, cx| cx.emit(ThreadSearchEvent::Close)))
            .child(
                div()
                    .flex_none()
                    .px(px(8.0))
                    .child(Input::new(&self.input).small().suffix(toggles)),
            )
            .child(self.status())
            .child(
                v_flex()
                    .id("thread-search-results")
                    .flex_1()
                    .min_h_0()
                    .px(px(8.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(self.list(cx)),
            )
    }
}
