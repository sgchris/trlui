//! The Search side of the sidebar: find and replace in the files of the
//! worktree.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, ScrollStrategy,
    SharedString, Styled as _, Subscription, Task, UniformListScrollHandle, Window, actions, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{Selectable as _, Sizable as _, h_flex};
use trlui_code::search::{
    self, FileMatches, LineMatch, Matcher, SearchEvent, SearchOptions, UNSAVED,
};
use trlui_code::watch::Changes;

use super::documents::{Documents, DocumentsEvent};
use super::editor::SCREEN_CONTEXTS;
use super::state::CodeState;

mod render;
mod replace;

use replace::Banner;

const CONTEXT: &str = "CodeSearch";
const ROW_HEIGHT: f32 = 28.0;
/// How long after the last key the search starts.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// Shorter patterns are only searched for with `Enter`.
const TYPED: usize = 2;

actions!(
    code_search,
    [
        FindInFiles,
        NextResult,
        PreviousResult,
        SelectUp,
        SelectDown,
        OpenResult
    ]
);

/// Call after `gpui_component::init` and the editor's keys.
pub fn bind_keys(cx: &mut App) {
    let find = if cfg!(target_os = "macos") {
        "cmd-shift-f"
    } else {
        "ctrl-shift-f"
    };
    for context in SCREEN_CONTEXTS.into_iter().chain(["CodeEditor > Input"]) {
        cx.bind_keys([
            KeyBinding::new(find, FindInFiles, Some(context)),
            KeyBinding::new("f4", NextResult, Some(context)),
            KeyBinding::new("shift-f4", PreviousResult, Some(context)),
        ]);
    }
    // Also inside the inputs, ahead of what they do with these keys.
    for context in [CONTEXT.to_string(), format!("{CONTEXT} > Input")] {
        let context = Some(context.as_str());
        cx.bind_keys([
            KeyBinding::new("up", SelectUp, context),
            KeyBinding::new("down", SelectDown, context),
        ]);
    }
    cx.bind_keys([KeyBinding::new("enter", OpenResult, Some(CONTEXT))]);
}

pub enum SearchViewEvent {
    ShowFiles,
}

/// The `Files | Search` switch at the top of the sidebar.
pub fn sidebar_switch(
    search: bool,
    choose: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let choose = Rc::new(choose);
    let side = |id: &'static str, label: &'static str, shows_search: bool| {
        let choose = choose.clone();
        Button::new(id)
            .ghost()
            .small()
            .label(label)
            .selected(search == shows_search)
            .debug_selector(move || id.into())
            .on_click(move |_, window, cx| choose(shows_search, window, cx))
    };
    h_flex()
        .gap(px(2.0))
        .child(side("code-show-files", "Files", false))
        .child(side("code-show-search", "Search", true))
}

/// What searching files again found: `None` for a file without matches.
type Found = HashMap<PathBuf, Option<(FileMatches, bool)>>;

/// Search each of these again; `text` stands for a file open in an editor.
fn search_files(
    root: &Path,
    matcher: &Matcher,
    files: Vec<(PathBuf, Option<String>)>,
    cancel: &AtomicBool,
) -> Found {
    let mut found = Found::new();
    for (path, text) in files {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let again = search::search_file(root, &path, matcher, text.as_deref());
        // Held by another program for a moment: what was listed still stands.
        if again.is_none()
            && text.is_none()
            && std::fs::File::open(&path).is_err_and(|e| e.kind() != io::ErrorKind::NotFound)
        {
            continue;
        }
        found.insert(path, again);
    }
    found
}

struct Listed {
    matches: FileMatches,
    folded: bool,
}

/// One line of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    File(usize),
    Line(usize, usize),
}

/// A match the editor was taken to.
#[derive(Debug, Clone, PartialEq)]
struct At {
    path: PathBuf,
    line: u32,
    /// Where the file was listed, for when it no longer is.
    file: usize,
    /// Which match of the line.
    nth: usize,
}

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn in_files(matches: usize, files: usize) -> String {
    format!(
        "{} in {}",
        counted(matches, "match", "matches"),
        counted(files, "file", "files")
    )
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn count(lines: &[LineMatch]) -> usize {
    lines.iter().map(|line| line.ranges.len()).sum()
}

pub struct SearchView {
    state: Entity<CodeState>,
    documents: Entity<Documents>,
    query: Entity<InputState>,
    replacement: Entity<InputState>,
    include: Entity<InputState>,
    exclude: Entity<InputState>,
    case: bool,
    word: bool,
    regex: bool,
    show_replace: bool,
    show_filters: bool,
    root: Option<PathBuf>,
    results: Vec<Listed>,
    rows: Vec<Row>,
    /// What the results are of, and how it was matched.
    searched: Option<(SearchOptions, Arc<Matcher>)>,
    searching: bool,
    /// There are more matches than are listed.
    cut: bool,
    error: Option<SharedString>,
    /// By the line's text, which stays when lines above it change.
    left_lines: HashSet<(PathBuf, String)>,
    /// Goes up with every search; what an earlier one finds is dropped.
    generation: u64,
    cancel: Arc<AtomicBool>,
    debounce: Option<Task<()>>,
    /// Listed files that changed since they were searched.
    stale: BTreeSet<PathBuf>,
    refresh: Option<Task<()>>,
    refreshing: bool,
    /// Goes up with every replacement; what was read before it is out of date.
    replacements: u64,
    selected: Option<usize>,
    current: Option<At>,
    banner: Option<Banner>,
    /// Closed when the replacement under way is done.
    replacing: Option<smol::channel::Receiver<()>>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SearchViewEvent> for SearchView {}

impl SearchView {
    pub fn new(
        state: Entity<CodeState>,
        documents: Entity<Documents>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = |placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let query = input("Search", cx);
        let replacement = input("Replace", cx);
        let include = input("Include: *.rs, src/**", cx);
        let exclude = input("Exclude", cx);
        let mut subscriptions = vec![cx.observe(&state, |this, _, cx| this.follow(cx))];
        for searched in [&query, &include, &exclude] {
            subscriptions.push(cx.subscribe(
                searched,
                |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => this.typed(cx),
                    InputEvent::PressEnter { .. } => this.search_now(cx),
                    InputEvent::Focus | InputEvent::Blur => {}
                },
            ));
        }
        subscriptions.push(cx.subscribe(&replacement, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        }));
        subscriptions.push(
            cx.subscribe(
                &documents,
                |this, _, event: &DocumentsEvent, cx| match event {
                    DocumentsEvent::Edited(path) => this.changed(|file| file.path == *path, cx),
                    // A file searched in the editor may have been saved or closed.
                    DocumentsEvent::DirtyChanged => this.changed(|file| file.stamp == UNSAVED, cx),
                    _ => {}
                },
            ),
        );
        let root = state.read(cx).root().map(Path::to_path_buf);
        Self {
            state,
            documents,
            query,
            replacement,
            include,
            exclude,
            case: false,
            word: false,
            regex: false,
            show_replace: false,
            show_filters: false,
            root,
            results: Vec::new(),
            rows: Vec::new(),
            searched: None,
            searching: false,
            cut: false,
            error: None,
            left_lines: HashSet::new(),
            generation: 0,
            cancel: Arc::default(),
            debounce: None,
            stale: BTreeSet::new(),
            refresh: None,
            refreshing: false,
            replacements: 0,
            selected: None,
            current: None,
            banner: None,
            replacing: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Stop whatever runs, such as before quitting.
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_replacing(&self) -> bool {
        self.replacing.is_some()
    }

    /// Done when the replacement under way is.
    pub fn finish_replacing(&self, cx: &App) -> Task<()> {
        let replacing = self.replacing.clone();
        cx.background_spawn(async move {
            if let Some(replacing) = replacing {
                replacing.recv().await.ok();
            }
        })
    }

    /// Results are of one worktree only.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let root = self.state.read(cx).root().map(Path::to_path_buf);
        if root != self.root {
            self.root = root;
            self.clear(cx);
        }
    }

    /// Forget the results, and stop looking for them.
    fn clear(&mut self, cx: &mut Context<Self>) {
        self.stop();
        self.generation += 1;
        self.results.clear();
        self.rows.clear();
        self.searched = None;
        self.searching = false;
        self.cut = false;
        self.error = None;
        self.left_lines.clear();
        self.debounce = None;
        self.stale.clear();
        self.refresh = None;
        self.refreshing = false;
        self.selected = None;
        self.current = None;
        self.banner = None;
        cx.notify();
    }

    /// Put the caret in the pattern, which is `selection` when there is one.
    pub fn focus_query(
        &mut self,
        selection: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let filled = selection.is_some();
        self.query.update(cx, |query, cx| {
            if let Some(selection) = selection {
                query.set_value(selection, window, cx);
            }
            let end = query.value().len();
            query.set_selected_range(0..end, cx);
        });
        let handle = self.query.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        if filled {
            self.typed(cx);
        }
    }

    fn options(&self, cx: &App) -> SearchOptions {
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        SearchOptions {
            text: value(&self.query),
            case: self.case,
            word: self.word,
            regex: self.regex,
            include: value(&self.include),
            exclude: value(&self.exclude),
        }
    }

    /// Whether the results are of what is typed now.
    fn is_current(&self, cx: &App) -> bool {
        self.searched
            .as_ref()
            .is_some_and(|(options, _)| *options == self.options(cx))
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        let options = self.options(cx);
        if options.text.chars().count() < TYPED {
            // Unless `Enter` asked for it.
            if !self.is_current(cx) {
                self.clear(cx);
            }
            return;
        }
        if self.is_current(cx) {
            self.debounce = None;
            return;
        }
        // Nothing more of the old text arrives under the new one. Half a
        // search isn't the results of that text either.
        if self.searching {
            self.stop();
            self.generation += 1;
            self.searching = false;
            self.searched = None;
        }
        let pause = cx.background_executor().timer(DEBOUNCE);
        self.debounce = Some(cx.spawn(async move |this, cx| {
            pause.await;
            this.update(cx, |this, cx| this.search_now(cx)).ok();
        }));
        cx.notify();
    }

    pub(super) fn search_now(&mut self, cx: &mut Context<Self>) {
        let options = self.options(cx);
        self.clear(cx);
        let Some(root) = self.root.clone() else {
            return;
        };
        if options.text.is_empty() {
            return;
        }
        let matcher = match Matcher::new(&options) {
            Ok(matcher) => Arc::new(matcher),
            Err(e) => {
                self.error = Some(e.into());
                return;
            }
        };
        self.searched = Some((options, matcher.clone()));
        self.searching = true;
        self.cancel = Arc::default();
        let generation = self.generation;
        let open = self.documents.read(cx).differing_texts(cx);
        let (found, finding) = smol::channel::unbounded();
        let cancel = self.cancel.clone();
        cx.background_spawn(async move {
            search::search(&root, &matcher, &open, found, cancel);
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(first) = finding.recv().await {
                let mut events = vec![first];
                while let Ok(next) = finding.try_recv() {
                    events.push(next);
                }
                let taken = this.update(cx, |this, cx| this.found(generation, events, cx));
                if !taken.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Take in what a search found; false when it is no longer wanted.
    fn found(&mut self, generation: u64, events: Vec<SearchEvent>, cx: &mut Context<Self>) -> bool {
        if generation != self.generation {
            return false;
        }
        let mut batch = Vec::new();
        for event in events {
            match event {
                SearchEvent::File(matches) => batch.push(matches),
                SearchEvent::Done { cut, .. } => {
                    self.searching = false;
                    self.cut = cut;
                }
            }
        }
        // In order among themselves, below what is there, which stays put.
        batch.sort_by(|a, b| a.path.cmp(&b.path));
        self.results.extend(batch.into_iter().map(|matches| Listed {
            matches,
            folded: false,
        }));
        self.listed_changed(cx);
        true
    }

    fn listed_changed(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        for (i, file) in self.results.iter().enumerate() {
            self.rows.push(Row::File(i));
            if !file.folded {
                let lines = 0..file.matches.lines.len();
                self.rows.extend(lines.map(|j| Row::Line(i, j)));
            }
        }
        self.selected = self
            .selected
            .filter(|_| !self.rows.is_empty())
            .map(|at| at.min(self.rows.len() - 1));
        cx.notify();
    }

    /// Follow what the watcher saw.
    pub fn disk_changed(&mut self, changes: &Changes, cx: &mut Context<Self>) {
        // By the folders above each file: both lists may be long.
        self.changed(
            |file| changes.everything || file.path.ancestors().any(|at| changes.files.contains(at)),
            cx,
        );
    }

    /// Search the listed files that `concerns` again, a moment later.
    fn changed(&mut self, concerns: impl Fn(&FileMatches) -> bool, cx: &mut Context<Self>) {
        let listed = self.results.iter().map(|file| &file.matches);
        let paths: Vec<PathBuf> = listed
            .filter(|file| concerns(file))
            .map(|file| file.path.clone())
            .collect();
        if paths.is_empty() {
            return;
        }
        self.stale.extend(paths);
        self.search_again_later(cx);
    }

    fn search_again_later(&mut self, cx: &mut Context<Self>) {
        let pause = cx.background_executor().timer(DEBOUNCE);
        self.refresh = Some(cx.spawn(async move |this, cx| {
            pause.await;
            this.update(cx, |this, cx| this.search_again(cx)).ok();
        }));
    }

    fn search_again(&mut self, cx: &mut Context<Self>) {
        // One at a time, so that an earlier one never overtakes a later one.
        if self.refreshing || self.stale.is_empty() {
            return;
        }
        let (Some(root), Some((_, matcher))) = (self.root.clone(), &self.searched) else {
            return;
        };
        let matcher = matcher.clone();
        let paths = std::mem::take(&mut self.stale);
        let mut open = self.documents.read(cx).differing_texts(cx);
        let paths: Vec<(PathBuf, Option<String>)> = paths
            .into_iter()
            .map(|path| {
                let text = open.remove(&path);
                (path, text)
            })
            .collect();
        self.refreshing = true;
        let (generation, replaced) = (self.generation, self.replacements);
        let cancel = self.cancel.clone();
        let searched =
            cx.background_spawn(async move { search_files(&root, &matcher, paths, &cancel) });
        cx.spawn(async move |this, cx| {
            let searched = searched.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.refreshing = false;
                if this.replacements != replaced {
                    // Read before the replacement wrote: read them again.
                    this.stale.extend(searched.into_keys());
                } else {
                    this.searched_again(searched, cx);
                }
                if !this.stale.is_empty() {
                    this.search_again_later(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Take in files that were searched again.
    fn searched_again(&mut self, mut found: Found, cx: &mut Context<Self>) {
        let (left, mut cut) = (&self.left_lines, false);
        self.results.retain_mut(|file| {
            let Some(again) = found.remove(&file.matches.path) else {
                return true;
            };
            let Some((mut matches, more)) = again else {
                return false;
            };
            cut |= more;
            let path = matches.path.clone();
            matches
                .lines
                .retain(|line| !left.contains(&(path.clone(), line.text.clone())));
            let keep = !matches.lines.is_empty();
            file.matches = matches;
            keep
        });
        self.cut |= cut;
        self.listed_changed(cx);
    }

    /// Take a file or a line off the list; replacing leaves it alone.
    pub fn leave_out(&mut self, row: usize, cx: &mut Context<Self>) {
        match self.rows.get(row) {
            Some(&Row::File(i)) => {
                self.results.remove(i);
            }
            Some(&Row::Line(i, j)) => {
                let file = &mut self.results[i].matches;
                let line = file.lines.remove(j);
                self.left_lines.insert((file.path.clone(), line.text));
                if file.lines.is_empty() {
                    self.results.remove(i);
                }
            }
            None => return,
        }
        self.listed_changed(cx);
    }

    fn matches(&self) -> usize {
        self.results.iter().map(|f| count(&f.matches.lines)).sum()
    }

    pub fn status_text(&self, _cx: &App) -> String {
        if self.replacing.is_some() {
            return "Replacing…".into();
        }
        if let Some(error) = &self.error {
            return error.to_string();
        }
        if self.searched.is_none() {
            return String::new();
        }
        if self.results.is_empty() {
            return if self.searching {
                "Searching…".into()
            } else if self.banner.is_some() {
                String::new()
            } else {
                "No results".into()
            };
        }
        if self.cut {
            return "Showing the first 10,000 matches".into();
        }
        in_files(self.matches(), self.results.len())
    }

    #[cfg(test)]
    pub fn shows_filters(&self) -> bool {
        self.show_filters
    }

    #[cfg(test)]
    pub fn query(&self) -> &Entity<InputState> {
        &self.query
    }

    #[cfg(test)]
    pub fn query_text(&self, cx: &App) -> String {
        self.query.read(cx).value().to_string()
    }

    /// `name:line:matches` of every listed line.
    #[cfg(test)]
    pub fn listed(&self) -> Vec<String> {
        self.results
            .iter()
            .flat_map(|file| {
                let name = name_of(&file.matches.path);
                file.matches
                    .lines
                    .iter()
                    .map(move |line| format!("{name}:{}:{}", line.line, line.ranges.len()))
            })
            .collect()
    }

    /// Select a row and bring it into view.
    fn select(&mut self, row: usize, cx: &mut Context<Self>) {
        self.selected = Some(row);
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        window.focus(&self.focus, cx);
        let last = self.rows.len() - 1;
        let row = match self.selected {
            None => 0,
            Some(at) if down => (at + 1).min(last),
            Some(at) => at.saturating_sub(1),
        };
        self.select(row, cx);
    }

    /// A file row folds; a line row opens its first match.
    fn activate(&mut self, row: usize, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.rows.get(row) {
            Some(&Row::File(i)) => {
                self.selected = Some(row);
                self.results[i].folded = !self.results[i].folded;
                self.listed_changed(cx);
            }
            Some(&Row::Line(i, j)) => {
                self.select(row, cx);
                self.go_to(i, j, 0, focus, window, cx);
            }
            None => {}
        }
    }

    fn go_to(
        &mut self,
        file: usize,
        line: usize,
        nth: usize,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches = &self.results[file].matches;
        let found = &matches.lines[line];
        let Some(range) = found.ranges.get(nth) else {
            return;
        };
        let range = found.start + range.start..found.start + range.end;
        let path = matches.path.clone();
        self.current = Some(At {
            path: path.clone(),
            line: found.line,
            file,
            nth,
        });
        self.documents.update(cx, |documents, cx| {
            documents.open_selecting(path, range, focus, window, cx)
        });
    }

    /// The next or previous match, in the order listed, going round.
    pub fn next_match(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let all: Vec<(usize, usize, usize)> = self
            .results
            .iter()
            .enumerate()
            .flat_map(|(i, file)| {
                let lines = file.matches.lines.iter().enumerate();
                lines.flat_map(move |(j, line)| (0..line.ranges.len()).map(move |k| (i, j, k)))
            })
            .collect();
        if all.is_empty() {
            return;
        }
        let now = self.current.as_ref().and_then(|at| {
            all.iter().position(|&(i, j, k)| {
                let file = &self.results[i].matches;
                file.path == at.path && file.lines[j].line == at.line && k == at.nth
            })
        });
        // The one it was at is gone: go on from its place.
        let after = self.current.as_ref().map(|at| {
            let listed = self
                .results
                .iter()
                .position(|file| file.matches.path == at.path);
            let past = all.iter().position(|&(i, j, _)| match listed {
                Some(file) => {
                    i > file || (i == file && self.results[i].matches.lines[j].line >= at.line)
                }
                None => i >= at.file,
            });
            let past = past.unwrap_or(all.len());
            if forward {
                past % all.len()
            } else {
                (past + all.len() - 1) % all.len()
            }
        });
        let next = match now {
            None if after.is_some() => after.unwrap_or_default(),
            None if forward => 0,
            None => all.len() - 1,
            Some(now) if forward => (now + 1) % all.len(),
            Some(now) => (now + all.len() - 1) % all.len(),
        };
        let (i, j, k) = all[next];
        if self.results[i].folded {
            self.results[i].folded = false;
            self.listed_changed(cx);
        }
        if let Some(row) = self.rows.iter().position(|&r| r == Row::Line(i, j)) {
            self.select(row, cx);
        }
        // The focus stays with the list or the pattern when it is there.
        let here = self.focus.contains_focused(window, cx)
            || self.query.read(cx).focus_handle(cx).is_focused(window);
        self.go_to(i, j, k, !here, window, cx);
    }
}
