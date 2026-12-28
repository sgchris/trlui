//! Suggestions while typing: keywords and the words of open files.

use std::cell::Cell;

use gpui::{App, AppContext as _, Task, WeakEntity, Window};
use gpui_component::input::{CompletionProvider, Rope, RopeExt as _};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    CompletionTriggerKind, Range, TextEdit,
};
use trlui_code::complete::suggest;

use super::document::Document;
use super::documents::Documents;

/// Typing fewer word characters than this opens no list.
const TYPED: usize = 2;

/// The source of suggestions of one file's editor.
pub struct WordCompletion {
    documents: WeakEntity<Documents>,
    doc: WeakEntity<Document>,
    /// The last edit put in more than one character.
    pasted: Cell<bool>,
}

impl WordCompletion {
    pub fn new(documents: WeakEntity<Documents>, doc: WeakEntity<Document>) -> Self {
        Self {
            documents,
            doc,
            pasted: Cell::new(false),
        }
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl CompletionProvider for WordCompletion {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        context: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let none = || Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        let invoked = context.trigger_kind == CompletionTriggerKind::INVOKED;
        if !invoked && self.pasted.get() {
            return none();
        }
        let (Some(doc), Some(documents)) = (self.doc.upgrade(), self.documents.upgrade()) else {
            return none();
        };
        let mut before: Vec<char> = text
            .chars_at(offset)
            .reversed()
            .take_while(|&c| is_word(c))
            .collect();
        before.reverse();
        let count = before.len();
        let prefix: String = before.into_iter().collect();
        // A number is not the start of a word.
        if prefix.starts_with(|c: char| c.is_numeric()) || (!invoked && count < TYPED) {
            return none();
        }
        let after: String = text.chars_at(offset).take_while(|&c| is_word(c)).collect();
        let whole = format!("{prefix}{after}");
        let file = doc.read(cx);
        if file.large {
            return none();
        }
        let (language, here) = (file.language, file.words.clone());
        let others = documents.read(cx).other_words(&doc, language, cx);
        let range = Range::new(
            text.offset_to_position(offset - prefix.len()),
            text.offset_to_position(offset),
        );
        cx.background_spawn(async move {
            let mut found = suggest(&prefix, language, &here, &others);
            // With the caret inside a word, the word itself is no suggestion.
            let elsewhere =
                here.count(&whole) > 1 || others.iter().any(|words| words.count(&whole) > 0);
            found.retain(|s| s.keyword || s.text != whole || whole == prefix || elsewhere);
            let items = found.into_iter().map(|s| CompletionItem {
                kind: Some(if s.keyword {
                    CompletionItemKind::KEYWORD
                } else {
                    CompletionItemKind::TEXT
                }),
                detail: s.keyword.then(|| "keyword".to_string()),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                    range,
                    new_text: s.text.clone(),
                })),
                label: s.text,
                ..Default::default()
            });
            Ok(CompletionResponse::Array(items.collect()))
        })
    }

    /// Every edit asks, so the open list never holds ranges of an older text.
    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        self.pasted.set(new_text.chars().count() > 1);
        true
    }
}
