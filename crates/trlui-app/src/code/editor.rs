//! The editor of one file: how it is set up, its keys and commands, and the
//! colours of SQL.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, Focusable as _, HighlightStyle,
    InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, RenderOnce, SharedString, Styled as _, Window,
    actions, div, prelude::FluentBuilder as _, px,
};
use gpui_base::input::{DiagnosticColors, InputEditorStyle};
use gpui_component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Selectable as _, Sizable as _};
use gpui_component::input::language_config::LanguageConfig;
use gpui_component::input::{
    AutoClosingPair, Editor, EditorState, Enter, FoldRange, HighlightStyleResolver, IndentInline,
    InputEdit, InputHighlighter, Rope, RopeExt as _, ShowCompletions, SyntaxContext, TabSize,
    set_language_config,
};
use trlui_code::edit::{self, Edited, Indent, Sel};
use trlui_code::language::Language;
use trlui_db::Dialect;
use trlui_db::sql::highlight::{Highlight, highlight};

use super::themes::Colours;
use crate::theme::EDITOR_PAD_RIGHT;
use gpui_kit_assets::IconName;

actions!(
    code_editor,
    [
        Save,
        SaveAll,
        CloseFile,
        NextTab,
        PreviousTab,
        ReopenClosed,
        ToggleComment,
        MoveLineUp,
        MoveLineDown,
        DuplicateLines,
        DeleteLines,
        SelectOccurrence,
        CopyLines,
        CutLines,
        NextMatch,
        PreviousMatch,
        CloseFind,
        GoNextMatch,
        GoPreviousMatch,
        AcceptOrNewLine,
        AcceptOrIndent
    ]
);

/// Around the editor.
const CONTEXT: &str = "CodeEditor";
/// The component's own input, inside it.
const INPUT_CONTEXT: &str = "CodeEditor > Input";
/// The text itself, not the fields of the find panel drawn over it.
const TEXT_CONTEXT: &str = "CodeEditor > (Input && mode == editor)";
/// Those fields.
const FIND_CONTEXT: &str = "CodeEditor > SearchPanel > Input";
/// The whole tab, and the places in it that take the focus: the keys for files.
pub(super) const SCREEN_CONTEXTS: [&str; 5] = [
    "Code",
    "Code > Input",
    "Code > CodeTree",
    "Code > CodeSearch",
    "Code > CodeQuickOpen",
];
/// The component's own key, for accepting a suggestion and for a new line.
const ENTER: Enter = Enter {
    secondary: false,
    shift: false,
};
/// Above this SQL isn't coloured: it is lexed whole after every edit.
const SQL_COLOURED: usize = 256 * 1024;

/// Install the keys and the language rules. Call after `gpui_component::init`.
pub fn install(cx: &mut App) {
    let mac = cfg!(target_os = "macos");
    let pick = |mac_key: &'static str, other: &'static str| if mac { mac_key } else { other };
    // An app-wide key counts as bound where the focus is, so these are bound as
    // deep as the focus goes, and later, to win over it.
    for context in SCREEN_CONTEXTS {
        let screen = Some(context);
        cx.bind_keys([
            KeyBinding::new(pick("cmd-s", "ctrl-s"), Save, screen),
            KeyBinding::new(pick("cmd-shift-s", "ctrl-shift-s"), SaveAll, screen),
            KeyBinding::new(pick("cmd-w", "ctrl-w"), CloseFile, screen),
            KeyBinding::new(pick("cmd-shift-t", "ctrl-shift-t"), ReopenClosed, screen),
            KeyBinding::new("ctrl-tab", NextTab, screen),
            KeyBinding::new("ctrl-shift-tab", PreviousTab, screen),
        ]);
    }
    let input = Some(TEXT_CONTEXT);
    cx.bind_keys([
        KeyBinding::new(pick("cmd-/", "ctrl-/"), ToggleComment, input),
        KeyBinding::new("alt-up", MoveLineUp, input),
        KeyBinding::new("alt-down", MoveLineDown, input),
        KeyBinding::new(pick("cmd-shift-d", "ctrl-shift-d"), DuplicateLines, input),
        KeyBinding::new(pick("cmd-shift-k", "ctrl-shift-k"), DeleteLines, input),
        KeyBinding::new(pick("cmd-d", "ctrl-d"), SelectOccurrence, input),
        KeyBinding::new(pick("cmd-c", "ctrl-c"), CopyLines, input),
        KeyBinding::new(pick("cmd-x", "ctrl-x"), CutLines, input),
        KeyBinding::new("enter", AcceptOrNewLine, input),
        KeyBinding::new("tab", AcceptOrIndent, input),
        KeyBinding::new("ctrl-space", ShowCompletions, input),
        KeyBinding::new("f3", NextMatch, Some(CONTEXT)),
        KeyBinding::new("shift-f3", PreviousMatch, Some(CONTEXT)),
        KeyBinding::new("escape", CloseFind, input),
        KeyBinding::new("escape", CloseFind, Some(FIND_CONTEXT)),
    ]);
    if mac {
        // The component's replace; its own key finds in files.
        cx.bind_keys([KeyBinding::new(
            "cmd-alt-f",
            gpui_component::input::Replace,
            Some(INPUT_CONTEXT),
        )]);
    }
    // A `'` starts lifetimes in Rust and symbols in Scala.
    for language in ["rust", "scala"] {
        set_language_config(language, without_single_quotes(), cx);
    }
}

/// The keys that walk the matches of find. Call after `quick_open::bind_keys`:
/// these come before its `Ctrl+G` and hand it back while find is closed.
pub fn bind_find_keys(cx: &mut App) {
    let (next, previous) = if cfg!(target_os = "macos") {
        ("cmd-g", "cmd-shift-g")
    } else {
        ("ctrl-g", "ctrl-shift-g")
    };
    for context in [TEXT_CONTEXT, FIND_CONTEXT] {
        cx.bind_keys([
            KeyBinding::new(next, GoNextMatch, Some(context)),
            KeyBinding::new(previous, GoPreviousMatch, Some(context)),
        ]);
    }
}

fn without_single_quotes() -> LanguageConfig {
    let pairs = [("(", ")"), ("[", "]"), ("{", "}"), ("\"", "\"")];
    LanguageConfig::default().auto_closing_pairs(pairs.map(|(open, close)| {
        AutoClosingPair::new(open, close).not_in([SyntaxContext::String, SyntaxContext::Comment])
    }))
}

/// The component's name for a file's language.
fn grammar(language: &Language, large: bool) -> &'static str {
    if large { "text" } else { language.grammar }
}

pub fn new_state(
    language: &'static Language,
    large: bool,
    indent: Indent,
    wrap: bool,
    text: &str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<EditorState> {
    let grammar = grammar(language, large);
    let tab = match indent {
        Indent::Tabs => TabSize {
            tab_size: 4,
            hard_tabs: true,
        },
        Indent::Spaces(tab_size) => TabSize {
            tab_size,
            hard_tabs: false,
        },
    };
    let text = text.to_string();
    let state = cx.new(|cx| {
        EditorState::new(window, cx)
            .language(grammar)
            .line_number(true)
            .soft_wrap(wrap)
            .searchable(true)
            .folding(true)
            .indent_guides(true)
            .auto_close(true)
            .tab_size(tab)
            .default_value(text)
    });
    if grammar == "sql" {
        state.update(cx, |state, cx| {
            state.set_highlighter_factory(
                Rc::new(|_| Some(Box::new(SqlColours::default()) as Box<dyn InputHighlighter>)),
                cx,
            );
        });
    }
    state
}

/// After a rename gave the file another language.
pub fn set_language(state: &Entity<EditorState>, language: &Language, large: bool, cx: &mut App) {
    let grammar = grammar(language, large);
    state.update(cx, |state, cx| {
        // SQL has its own adapter, which stays with the editor; the others
        // share one, which an editor that started as SQL doesn't have.
        if state.language_name() != "sql" && grammar != "sql" {
            state.set_highlighter(grammar, cx);
        }
    });
}

/// The editor, with the commands of its keys.
pub fn view(
    state: &Entity<EditorState>,
    language: &'static Language,
    font_size: f32,
    colours: Option<&'static Colours>,
) -> impl IntoElement + use<> {
    let on = |state: &Entity<EditorState>| state.clone();
    let (comment, up, down, duplicate, delete) =
        (on(state), on(state), on(state), on(state), on(state));
    let (go_next, go_previous) = (on(state), on(state));
    let (occurrence, copy, cut, next, previous, close, enter, tab) = (
        on(state),
        on(state),
        on(state),
        on(state),
        on(state),
        on(state),
        on(state),
        on(state),
    );
    div()
        .size_full()
        .min_h(px(0.0))
        // Around the component: its own paddings are set anew at every drawing.
        .pr(px(EDITOR_PAD_RIGHT))
        .when_some(
            colours.and_then(|c| c.highlight.style.editor_background),
            |view, background| view.bg(background),
        )
        .debug_selector(|| "code-editor".into())
        .key_context(CONTEXT)
        .on_action(move |_: &ToggleComment, window, cx| {
            command(&comment, window, cx, |text, sels| {
                edit::toggle_comment(text, sels, language)
            });
        })
        .on_action(move |_: &MoveLineUp, window, cx| {
            command(&up, window, cx, |text, sels| {
                edit::move_lines(text, sels, true)
            });
        })
        .on_action(move |_: &MoveLineDown, window, cx| {
            command(&down, window, cx, |text, sels| {
                edit::move_lines(text, sels, false)
            });
        })
        .on_action(move |_: &DuplicateLines, window, cx| {
            command(&duplicate, window, cx, |text, sels| {
                Some(edit::duplicate_lines(text, sels))
            });
        })
        .on_action(move |_: &DeleteLines, window, cx| {
            command(&delete, window, cx, |text, sels| {
                Some(edit::delete_lines(text, sels))
            });
        })
        .on_action(move |_: &SelectOccurrence, _, cx| {
            occurrence.update(cx, |state, cx| {
                let text = state.text().to_string();
                if let Some(sels) = edit::next_occurrence(&text, &selections(state)) {
                    select(state, sels, cx);
                }
            });
        })
        .on_action(move |_: &CopyLines, _, cx| {
            if !take_lines(&copy, cx) {
                cx.propagate();
            }
        })
        .on_action(move |_: &CutLines, window, cx| {
            if take_lines(&cut, cx) {
                command(&cut, window, cx, |text, sels| {
                    Some(edit::delete_lines(text, sels))
                });
            } else {
                cx.propagate();
            }
        })
        .on_action(move |_: &NextMatch, _, cx| {
            next.update(cx, |state, cx| {
                state.next_search_match(cx);
            });
        })
        .on_action(move |_: &PreviousMatch, _, cx| {
            previous.update(cx, |state, cx| {
                state.previous_search_match(cx);
            });
        })
        .on_action(move |_: &GoNextMatch, _, cx| {
            if !walk_matches(&go_next, true, cx) {
                cx.propagate();
            }
        })
        .on_action(move |_: &GoPreviousMatch, _, cx| {
            if !walk_matches(&go_previous, false, cx) {
                cx.propagate();
            }
        })
        .on_action(move |_: &CloseFind, window, cx| {
            if !close_find(&close, window, cx) {
                cx.propagate();
            }
        })
        .on_action(move |_: &AcceptOrNewLine, window, cx| {
            if !accept(&enter, window, cx) {
                enter.update(cx, |state, cx| state.dismiss_completion_overlay(cx));
                window.dispatch_action(Box::new(ENTER), cx);
            }
        })
        .on_action(move |_: &AcceptOrIndent, window, cx| {
            if !accept(&tab, window, cx) {
                window.dispatch_action(Box::new(IndentInline), cx);
            }
        })
        .child(
            Editor::new(state)
                .appearance(false)
                .h_full()
                .text_size(px(font_size)),
        )
        .children(colours.map(|colours| Recolour {
            state: state.clone(),
            colours,
        }))
}

/// Gives one editor the colours of its theme. The component colours every
/// editor from the app's theme while it is rendered, so this is rendered right
/// after it and has the last word.
#[derive(IntoElement)]
struct Recolour {
    state: Entity<EditorState>,
    colours: &'static Colours,
}

impl RenderOnce for Recolour {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = editor_style(self.colours, cx);
        self.state
            .update(cx, |state, _| state.set_editor_style(style));
        div().absolute().size_0()
    }
}

fn editor_style(colours: &Colours, cx: &App) -> InputEditorStyle {
    let theme = &colours.highlight.style;
    let app = cx.theme();
    let foreground = theme.editor_foreground.unwrap_or(app.foreground);
    InputEditorStyle {
        foreground,
        muted_foreground: theme.editor_line_number.unwrap_or(app.muted_foreground),
        background: theme.editor_background.unwrap_or(app.background),
        border: colours.guide,
        selection: colours.selection,
        caret: colours.caret,
        diagnostics: DiagnosticColors {
            error: theme.status.error(cx),
            warning: theme.status.warning(cx),
            info: theme.status.info(cx),
            hint: theme.status.hint(cx),
        },
        highlight_styles: colours.highlight.clone(),
        editor_invisible: theme.editor_invisible,
        editor_active_line: theme.editor_active_line,
        editor_gutter_background: theme.editor_background,
        // As the component draws them; setting a style replaces its own.
        fold_icon_renderer: Some(Rc::new(|row, folded| {
            Button::new(("fold-icon", row))
                .ghost()
                .icon(if folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .xsmall()
                .rounded(ButtonRounded::Small)
                .size(px(14.0))
                .selected(folded)
                .into_any_element()
        })),
    }
}

/// Show the next or previous match. With find closed, macOS selects it and
/// elsewhere nothing happens. Says whether the key was used.
fn walk_matches(state: &Entity<EditorState>, forwards: bool, cx: &mut App) -> bool {
    state.update(cx, |state, cx| {
        let open = state.search_session().open;
        if !open && !cfg!(target_os = "macos") {
            return false;
        }
        let shown = if forwards {
            state.next_search_match(cx)
        } else {
            state.previous_search_match(cx)
        };
        // Without the box nothing marks the match, so select it.
        if !open && let Some(range) = shown {
            state.set_selected_range(range, cx);
        }
        true
    })
}

/// Close find and stay with the match that was shown: the caret goes to it,
/// unless it is scrolled away, or the keys are in the text and the caret is in
/// sight there. Says whether find was open and had nothing to give way to.
fn close_find(state: &Entity<EditorState>, window: &mut Window, cx: &mut App) -> bool {
    let in_text = state.focus_handle(cx).is_focused(window);
    state.update(cx, |state, cx| {
        // Escape closes the suggestions and extra carets first.
        if in_text && (state.completion_menu_state().open || state.selections().len() > 1) {
            return false;
        }
        let search = state.search_session();
        if !search.open {
            return false;
        }
        let shown = search
            .matcher
            .current()
            .and_then(|at| search.matcher.matched_ranges().get(at).cloned());
        let rows = state.visible_row_range();
        let in_sight = |offset: usize| {
            let line = state.text().offset_to_position(offset).line as usize;
            rows.as_ref().is_some_and(|rows| rows.contains(&line))
        };
        if let Some(range) = shown
            && in_sight(range.start)
            && !(in_text && in_sight(state.cursor()))
        {
            state.set_selected_range(range, cx);
        }
        state.close_search(cx);
        state.focus(window, cx);
        true
    })
}

/// Take the highlighted suggestion, if the list is open.
fn accept(state: &Entity<EditorState>, window: &mut Window, cx: &mut App) -> bool {
    state.update(cx, |state, cx| {
        state.route_overlay_action(Box::new(ENTER), window, cx)
    })
}

fn selections(state: &EditorState) -> Vec<Sel> {
    state
        .selections()
        .into_iter()
        .map(|(range, reversed)| Sel { range, reversed })
        .collect()
}

fn select(state: &mut EditorState, sels: Vec<Sel>, cx: &mut Context<EditorState>) {
    let sels = sels.into_iter().map(|s| (s.range, s.reversed)).collect();
    state.set_selections(sels, cx);
}

/// Run a line command as one step that can be undone.
fn command(
    state: &Entity<EditorState>,
    window: &mut Window,
    cx: &mut App,
    run: impl FnOnce(&str, &[Sel]) -> Option<Edited>,
) {
    state.update(cx, |state, cx| {
        let text = state.text().to_string();
        let Some(edited) = run(&text, &selections(state)) else {
            return;
        };
        state.begin_undo_group();
        // From the end, so that earlier ranges stay where they are.
        for (range, new) in edited.edits.into_iter().rev() {
            state.set_selected_range(range, cx);
            state.replace(new, window, cx);
        }
        select(state, edited.sels, cx);
        state.end_undo_group();
    });
}

/// With nothing selected, copy the whole lines of the carets. Says whether it
/// did; a selection is left to the component.
fn take_lines(state: &Entity<EditorState>, cx: &mut App) -> bool {
    let state = state.read(cx);
    let sels = selections(state);
    if sels.iter().any(|s| !s.range.is_empty()) {
        return false;
    }
    let lines = edit::copied_lines(&state.text().to_string(), &sels);
    cx.write_to_clipboard(ClipboardItem::new_string(lines));
    true
}

/// The component's name for each colour.
fn style_name(kind: Highlight) -> Option<&'static str> {
    Some(match kind {
        Highlight::Keyword => "keyword",
        Highlight::Function => "function",
        Highlight::Str => "string",
        Highlight::Number => "number",
        Highlight::Comment => "comment",
        Highlight::QuotedIdent => "property",
        Highlight::Param => "variable",
        Highlight::Operator => "operator",
        Highlight::Plain => return None,
    })
}

/// Colours from Trlui's own lexer, which needs no valid SQL.
#[derive(Default)]
pub struct SqlColours {
    spans: Vec<(Range<usize>, Highlight)>,
}

impl SqlColours {
    fn apply(&mut self, text: &Rope) {
        self.spans = if text.len() > SQL_COLOURED {
            Vec::new()
        } else {
            let text = text.to_string();
            highlight(&text, 0..text.len(), Dialect::Postgres)
        };
    }
}

impl InputHighlighter for SqlColours {
    fn language(&self) -> SharedString {
        "sql".into()
    }

    fn update(
        &mut self,
        _edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        self.apply(text);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let first = self.spans.partition_point(|(r, _)| r.end <= range.start);
        let mut out = Vec::new();
        let mut at = range.start;
        for (span, kind) in &self.spans[first..] {
            let (start, end) = (span.start.max(at), span.end.min(range.end));
            if start >= end {
                break;
            }
            if at < start {
                out.push((at..start, HighlightStyle::default()));
            }
            let style = style_name(*kind).and_then(|name| resolver.style(name));
            out.push((start..end, style.unwrap_or_default()));
            at = end;
        }
        if at < range.end {
            out.push((at..range.end, HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(&self, _text: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_is_coloured_up_to_256_kb() {
        let mut colours = SqlColours::default();
        colours.apply(&Rope::from("select 1 -- x"));
        assert!(
            colours
                .spans
                .iter()
                .any(|(_, kind)| *kind == Highlight::Keyword)
        );
        colours.apply(&Rope::from("select 1;\n".repeat(30_000).as_str()));
        assert!(colours.spans.is_empty());
    }
}
