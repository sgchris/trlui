//! Reading files into editors, and putting the caret and scroll back.

use super::*;
use crate::code::marks::Marks;

impl Documents {
    /// Read the file in the background, unless it is there or on its way.
    pub(super) fn load(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(&path).cloned() else {
            return;
        };
        if !matches!(doc.read(cx).content, Content::Idle) {
            return;
        }
        doc.update(cx, |doc, cx| {
            doc.content = Content::Loading;
            cx.notify();
        });
        let reading = {
            let path = path.clone();
            cx.background_spawn(async move { read(&path) })
        };
        let revision = doc.read(cx).revision;
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let loaded = reading.await;
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        // Unless it was let go meanwhile: then another is on its way.
                        let renamed = doc.read(cx).path != path;
                        if renamed || doc.read(cx).revision == revision {
                            this.loaded(doc, path, loaded, window, cx)
                        }
                    })
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn loaded(
        &mut self,
        doc: Entity<Document>,
        path: PathBuf,
        loaded: Loaded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = doc.read(cx).path.clone();
        // Closed, or opened again, meanwhile.
        if self.docs.get(&now) != Some(&doc) || doc.read(cx).content != Content::Loading {
            return;
        }
        if now != path {
            doc.update(cx, |doc, _| doc.content = Content::Idle);
            self.load(now, cx);
            return;
        }
        if self.merge(&doc, &path, loaded.real.as_deref(), window, cx) {
            return;
        }
        let file = match loaded.result {
            Ok(file) => file,
            Err(e) => {
                doc.update(cx, |doc, cx| {
                    doc.content = Content::Failed(failure(&e));
                    cx.notify();
                });
                cx.emit(DocumentsEvent::ActiveChanged);
                cx.notify();
                return;
            }
        };
        let (language, large, indent) = (loaded.language, loaded.large, loaded.indent);
        let wrap = self.look.0;
        let editor = editor::new_state(language, large, indent, wrap, &file.text, window, cx);
        let completion = WordCompletion::new(cx.weak_entity(), doc.downgrade());
        let (caret, line) = doc.read(cx).position;
        editor.update(cx, |editor, cx| {
            let mut caret = caret.min(file.text.len());
            while !file.text.is_char_boundary(caret) {
                caret -= 1;
            }
            editor.set_selected_range(caret..caret, cx);
            editor.lsp_mut().completion_provider = Some(Rc::new(completion));
        });
        let changes = {
            let doc = doc.downgrade();
            cx.subscribe(&editor, move |this, _, event: &InputEvent, cx| {
                if let (InputEvent::Change, Some(doc)) = (event, doc.upgrade()) {
                    this.edited(&doc, cx);
                }
            })
        };
        // Caret moves and scrolling only notify.
        let moves = {
            let doc = doc.downgrade();
            cx.observe(&editor, move |this, _, cx| {
                if let Some(doc) = doc.upgrade() {
                    this.moved(&doc, cx);
                }
            })
        };
        let marks = Marks::new(&editor, cx);
        doc.update(cx, |doc, cx| {
            doc.marks = Some(marks);
            doc.real = loaded.real;
            doc.language = language;
            doc.large = large;
            doc.indent = indent;
            doc.words = Arc::new(loaded.words);
            doc.eol = file.eol;
            doc.bom = file.bom;
            doc.saved = file.stamp;
            doc.saved_text = Rope::from(file.text.as_str());
            doc.editor = Some(editor);
            doc.content = Content::Ready;
            doc.restore_scroll = (line > 0).then_some(line);
            doc.dirty = false;
            doc.disk = DiskState::Same;
            doc.subscriptions = vec![changes, moves];
            cx.notify();
        });
        self.go_to(&doc, window, cx);
        self.restore_after_layout(&doc, cx);
        // One that finishes late stays behind.
        if self.focus_wanted.as_deref() == Some(&path) && self.active_path() == Some(&path) {
            self.focus_active(window, cx);
        }
        cx.emit(DocumentsEvent::ActiveChanged);
        cx.notify();
    }

    /// The file has a tab already, under another name: keep that one.
    pub(super) fn merge(
        &mut self,
        doc: &Entity<Document>,
        path: &Path,
        real: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(real), Some(root)) = (real, self.root_of(path)) else {
            return false;
        };
        let other = self.sets[&root].order.iter().find(|open| {
            open.as_path() != path
                && self.docs.get(*open).is_some_and(|other| {
                    other != doc && other.read(cx).real.as_deref() == Some(real)
                })
        });
        let Some(other) = other.cloned() else {
            return false;
        };
        let Some(tabs) = self.sets.get_mut(&root) else {
            return false;
        };
        tabs.order.retain(|p| p != path);
        let was_active = tabs.active.as_deref() == Some(path);
        if was_active {
            tabs.active = Some(other.clone());
        }
        self.docs.remove(path);
        let go_to = doc.update(cx, |doc, _| doc.go_to.take());
        if let Some(doc) = self.docs.get(&other) {
            doc.update(cx, |doc, _| doc.go_to = go_to);
        }
        if was_active && self.root.as_deref() == Some(&root) {
            let focus = self.focus_wanted.is_some();
            self.show(other, focus, window, cx);
        }
        cx.emit(DocumentsEvent::ActiveChanged);
        cx.notify();
        true
    }

    /// Put the caret where it was asked for.
    pub(super) fn go_to(&mut self, doc: &Entity<Document>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = doc.read(cx).editor.clone() else {
            return;
        };
        let Some(at) = doc.update(cx, |doc, _| doc.go_to.take()) else {
            return;
        };
        // Where to go wins over where it was.
        doc.update(cx, |doc, _| {
            doc.restore_scroll = None;
            doc.anchor = None;
            doc.center = None;
        });
        // Only the newest result is marked, in whichever file it is.
        self.clear_found(cx);
        let mut found = None;
        let focused = window.focused(cx);
        editor.update(cx, |editor, cx| match at {
            Goal::Place(at) => editor.set_cursor_position(at, window, cx),
            Goal::Select(range) => {
                let text = editor.text();
                let length = text.len();
                // The text may have changed since the range was found.
                let range = range.start.min(length)..range.end.min(length);
                // Setting a position scrolls to it, setting a range alone doesn't.
                let start = text.offset_to_position(range.start);
                editor.unfold_at(start, cx);
                editor.set_cursor_position(start, window, cx);
                editor.set_selected_range(range.clone(), cx);
                found = Some(range);
            }
        });
        if let Some(range) = found {
            doc.update(cx, |doc, _| doc.center = Some((range.start, CENTER_DRAWS)));
            if let Some(marks) = doc.read(cx).marks.clone() {
                marks.show_found(range, cx);
            }
        }
        // Setting the position takes the focus, which may not be wanted.
        if self.focus_wanted.is_none()
            && let Some(focused) = focused
        {
            window.focus(&focused, cx);
        }
    }

    /// Scroll to the remembered line, once the editor knows how high one is.
    /// Says whether there is no more waiting to do.
    pub(super) fn restore_scroll(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) -> bool {
        let (Some(editor), Some(line)) = (doc.read(cx).editor.clone(), doc.read(cx).restore_scroll)
        else {
            return true;
        };
        let Some(height) = editor.read(cx).line_height() else {
            return false;
        };
        doc.update(cx, |doc, _| doc.restore_scroll = None);
        let y = -f64::from(f32::from(height)) * line as f64;
        editor.update(cx, |editor, cx| editor.set_scroll_y_f64(y, cx));
        true
    }

    /// The first layout tells nobody, so look until it has happened. A file
    /// that isn't drawn is seen to when it is shown.
    pub(super) fn restore_after_layout(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        if doc.read(cx).restore_scroll.is_none() {
            return;
        }
        let doc = doc.downgrade();
        cx.spawn(async move |this, cx| {
            for _ in 0..LAYOUT_LOOKS {
                cx.background_executor().timer(LAYOUT_PAUSE).await;
                let done = this.update(cx, |this, cx| {
                    doc.upgrade()
                        .is_none_or(|doc| this.restore_scroll(&doc, cx))
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }
}
