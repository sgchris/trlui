//! One open file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, Entity, SharedString, Subscription, Task};
use gpui_component::input::{EditorState, Position, Rope};
use trlui_code::complete::WordIndex;
use trlui_code::edit::Indent;
use trlui_code::file::{Eol, Stamp, TextFile};
use trlui_code::language::{Language, PLAIN};

use super::marks::Marks;

/// Where to take the caret.
pub enum Goal {
    Place(Position),
    /// Bytes of the text.
    Select(std::ops::Range<usize>),
}

/// How the file on disk relates to what was loaded or saved last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskState {
    Same,
    Changed,
    Deleted,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    /// Only a name so far: it loads when it is first shown.
    Idle,
    Loading,
    Ready,
    /// Why there is no editor.
    Failed(SharedString),
}

pub struct Document {
    pub(super) path: PathBuf,
    /// Without links, known once loaded.
    pub(super) real: Option<PathBuf>,
    pub(super) language: &'static Language,
    pub(super) content: Content,
    pub(super) editor: Option<Entity<EditorState>>,
    /// Gone with the editor.
    pub(super) marks: Option<Marks>,
    pub(super) eol: Eol,
    /// The file was CRLF until a change on disk mixed its line endings.
    pub(super) was_crlf: bool,
    pub(super) bom: bool,
    pub(super) saved: Stamp,
    pub(super) saved_text: Rope,
    pub(super) disk: DiskState,
    /// What is on disk instead, when known.
    pub(super) theirs: Option<TextFile>,
    /// A save found the change and wrote nothing.
    pub(super) refused: bool,
    /// Closed when the save under way is done.
    pub(super) saving: Option<smol::channel::Receiver<()>>,
    /// Goes up when what is compared with changes; a check started before is dropped.
    pub(super) revision: u64,
    pub(super) dirty: bool,
    /// Too large for highlighting and suggestions.
    pub(super) large: bool,
    pub(super) indent: Indent,
    pub(super) words: Arc<WordIndex>,
    pub(super) indexing: Option<Task<()>>,
    /// Caret and first visible line, for when there is no editor.
    pub(super) position: (usize, usize),
    /// A scroll line to restore once the editor knows its line height.
    pub(super) restore_scroll: Option<usize>,
    /// The text line to keep at the top after wrapping or the text size changed,
    /// and how many more drawings may be spent on getting there.
    pub(super) anchor: Option<(usize, u32)>,
    /// The offset to bring to the middle of the editor, and how many more
    /// drawings may be spent on it.
    pub(super) center: Option<(usize, u32)>,
    /// Where to put the caret once loaded.
    pub(super) go_to: Option<Goal>,
    /// Every selection, and how many characters they hold, for the status bar.
    pub(super) selections: Vec<(std::ops::Range<usize>, bool)>,
    pub(super) selected: usize,
    pub(super) subscriptions: Vec<Subscription>,
}

impl Document {
    pub(super) fn new(path: PathBuf, position: (usize, usize)) -> Self {
        Self {
            path,
            real: None,
            language: &PLAIN,
            content: Content::Idle,
            editor: None,
            marks: None,
            eol: Eol::Lf,
            was_crlf: false,
            bom: false,
            saved: Stamp { len: 0, hash: 0 },
            saved_text: Rope::default(),
            disk: DiskState::Same,
            theirs: None,
            refused: false,
            saving: None,
            revision: 0,
            dirty: false,
            large: false,
            indent: Indent::Spaces(4),
            words: Arc::default(),
            indexing: None,
            position,
            restore_scroll: None,
            anchor: None,
            center: None,
            go_to: None,
            selections: Vec::new(),
            selected: 0,
            subscriptions: Vec::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn editor(&self) -> Option<&Entity<EditorState>> {
        self.editor.as_ref()
    }

    pub fn is_dirty(&self, _cx: &App) -> bool {
        self.dirty
    }

    /// Compare the editor with what was saved. Says whether that changed.
    pub(super) fn update_dirty(&mut self, cx: &App) -> bool {
        let Some(editor) = &self.editor else {
            return false;
        };
        let text = editor.read(cx).text();
        // Lengths differ after most keys, which spares reading both texts.
        let dirty = text.len() != self.saved_text.len() || *text != self.saved_text;
        std::mem::replace(&mut self.dirty, dirty) != dirty
    }

    /// Caret and first visible line.
    pub(super) fn current_position(&self, cx: &App) -> (usize, usize) {
        let Some(editor) = &self.editor else {
            return self.position;
        };
        let editor = editor.read(cx);
        // From the offset: the rows the component lays out start above the view.
        let pending = self.restore_scroll.or(self.anchor.map(|(line, _)| line));
        let line = pending.unwrap_or_else(|| {
            editor.line_height().map_or(self.position.1, |height| {
                let down = -f32::from(editor.scroll_offset().y) / f32::from(height);
                down.max(0.0).round() as usize
            })
        });
        (editor.cursor(), line)
    }

    /// Keep the name and the place, drop the text and its undo.
    pub(super) fn unload(&mut self, cx: &App) {
        self.position = self.current_position(cx);
        self.editor = None;
        self.marks = None;
        self.anchor = None;
        self.center = None;
        self.content = Content::Idle;
        self.subscriptions.clear();
        self.words = Arc::default();
        self.indexing = None;
        self.saved_text = Rope::default();
        self.disk = DiskState::Same;
        self.theirs = None;
        self.refused = false;
        self.revision += 1;
    }
}
