//! Following the disk: what changes under the open files.

use super::*;

impl Documents {
    /// Look at the file on disk and follow what happened to it.
    pub(super) fn check(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(&path).cloned() else {
            return;
        };
        if doc.read(cx).editor.is_none() {
            // It may be readable now.
            if matches!(doc.read(cx).content, Content::Failed(_))
                && self.active_path() == Some(&path)
            {
                doc.update(cx, |doc, _| doc.content = Content::Idle);
                self.load(path, cx);
            }
            return;
        }
        // While it is being written, what is on disk says nothing.
        if let Some(saving) = doc.read(cx).saving.clone() {
            cx.spawn(async move |this, cx| {
                saving.recv().await.ok();
                this.update(cx, |this, cx| this.check(path, cx)).ok();
            })
            .detach();
            return;
        }
        let revision = doc.read(cx).revision;
        let reading = {
            let path = path.clone();
            cx.background_spawn(async move { file::load(&path) })
        };
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let found = reading.await;
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if this.docs.get(&path) != Some(&doc) {
                            return;
                        }
                        if doc.read(cx).revision != revision || doc.read(cx).saving.is_some() {
                            this.check(path, cx);
                        } else {
                            this.found(&doc, found, window, cx);
                        }
                    })
                })
                .ok();
        })
        .detach();
    }

    /// The disk has answered a check.
    pub(super) fn found(
        &mut self,
        doc: &Entity<Document>,
        found: Result<TextFile, LoadError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dirty, saved, path) = {
            let doc = doc.read(cx);
            (doc.dirty, doc.saved, doc.path.clone())
        };
        match found {
            Ok(file) if file.stamp == saved => self.set_disk(doc, DiskState::Same, None, cx),
            Ok(file) if !dirty && (file.stamp.len > FULL_LIMIT) != doc.read(cx).large => {
                // Colours and words go by size, so it is opened afresh.
                doc.update(cx, |doc, cx| {
                    doc.unload(cx);
                    cx.notify();
                });
                self.load(path, cx);
            }
            Ok(file) if !dirty => self.replace(doc, file, window, cx),
            Ok(file) => self.set_disk(doc, DiskState::Changed, Some(file), cx),
            Err(LoadError::Missing) if dirty => self.set_disk(doc, DiskState::Deleted, None, cx),
            Err(LoadError::Missing) => self.remove(&[path], false, window, cx),
            Err(e @ (LoadError::NotText | LoadError::TooLarge(_))) => {
                if dirty {
                    self.set_disk(doc, DiskState::Changed, None, cx);
                } else {
                    doc.update(cx, |doc, cx| {
                        doc.unload(cx);
                        doc.content = Content::Failed(failure(&e));
                        cx.notify();
                    });
                    cx.emit(DocumentsEvent::ActiveChanged);
                    cx.notify();
                }
            }
            // Held by another program for a moment, or the like.
            Err(LoadError::Io(e)) => tracing::warn!(%e, "can't look at {}", path.display()),
        }
    }

    pub(super) fn set_disk(
        &mut self,
        doc: &Entity<Document>,
        disk: DiskState,
        theirs: Option<TextFile>,
        cx: &mut Context<Self>,
    ) {
        let changed = doc.update(cx, |doc, cx| {
            let changed = doc.disk != disk;
            doc.disk = disk;
            doc.theirs = theirs;
            if disk != DiskState::Changed {
                doc.refused = false;
            }
            cx.notify();
            changed
        });
        if changed {
            cx.notify();
        }
    }

    /// Show what is on disk now, keeping the caret and the scroll on their
    /// lines. Undo goes back to the earlier text.
    pub(super) fn replace(
        &mut self,
        doc: &Entity<Document>,
        file: TextFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = doc.read(cx).editor.clone() else {
            return;
        };
        let (caret, line) = doc.read(cx).current_position(cx);
        let old = editor.read(cx).text().to_string();
        let line_start: usize = old.split_inclusive('\n').take(line).map(str::len).sum();
        let caret = carry_offset(&old, &file.text, caret);
        let line_start = carry_offset(&old, &file.text, line_start);
        let line = file.text[..line_start].matches('\n').count();
        doc.update(cx, |doc, cx| {
            // Set first, so that the change it sends finds the file clean.
            doc.saved_text = Rope::from(file.text.as_str());
            doc.saved = file.stamp;
            doc.was_crlf = file.eol == Eol::Mixed && (doc.was_crlf || doc.eol == Eol::Crlf);
            doc.eol = file.eol;
            doc.bom = file.bom;
            doc.disk = DiskState::Same;
            doc.theirs = None;
            doc.refused = false;
            doc.dirty = false;
            doc.revision += 1;
            doc.restore_scroll = Some(line);
            cx.notify();
        });
        // Only what differs, so that undo doesn't keep both texts whole.
        let (range, with) = middle(&old, &file.text);
        let with = with.to_string();
        editor.update(cx, |editor, cx| {
            editor.begin_undo_group();
            editor.set_selected_range(range, cx);
            editor.replace(with, window, cx);
            editor.set_selected_range(caret..caret, cx);
            editor.end_undo_group();
        });
        cx.emit(DocumentsEvent::DirtyChanged);
        cx.notify();
    }

    /// Take what is on disk, giving up the unsaved text.
    pub fn reload(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(doc) = self.get(path).cloned() else {
            return;
        };
        let path = doc.read(cx).path.clone();
        if let Some(saving) = doc.read(cx).saving.clone() {
            cx.spawn(async move |this, cx| {
                saving.recv().await.ok();
                this.update(cx, |this, cx| this.reload(&path, cx)).ok();
            })
            .detach();
            return;
        }
        let revision = doc.read(cx).revision;
        let reading = {
            let path = path.clone();
            cx.background_spawn(async move { file::load(&path) })
        };
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let found = reading.await;
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if this.docs.get(&path) != Some(&doc) {
                            return;
                        }
                        if doc.read(cx).revision != revision || doc.read(cx).saving.is_some() {
                            return this.reload(&path, cx);
                        }
                        match found {
                            Ok(file) => this.replace(&doc, file, window, cx),
                            Err(e) => this.found(&doc, Err(e), window, cx),
                        }
                    })
                })
                .ok();
        })
        .detach();
    }

    /// The user has seen the change and keeps their text: the next save may
    /// write over it.
    pub fn keep_mine(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(doc) = self.get(path).cloned() else {
            return;
        };
        doc.update(cx, |doc, cx| {
            if let Some(theirs) = doc.theirs.take() {
                doc.saved = theirs.stamp;
                doc.saved_text = Rope::from(theirs.text.as_str());
                doc.revision += 1;
            }
            doc.disk = DiskState::Same;
            doc.refused = false;
            doc.update_dirty(cx);
            cx.notify();
        });
        cx.emit(DocumentsEvent::DirtyChanged);
        cx.notify();
    }

    /// Something changed on disk: look at the open files it may concern.
    pub fn disk_changed(&mut self, changes: &Changes, cx: &mut Context<Self>) {
        // Folded once: a burst can name thousands of paths.
        let fold =
            |path: &Path| -> PathBuf { path.components().map(|c| folded(c.as_os_str())).collect() };
        let changed: HashSet<PathBuf> = changes.files.iter().map(|f| fold(f)).collect();
        let concerned: Vec<PathBuf> = self
            .docs
            .keys()
            .filter(|path| {
                changes.everything || fold(path).ancestors().any(|at| changed.contains(at))
            })
            .cloned()
            .collect();
        for path in concerned {
            self.check(path, cx);
        }
        self.look_for_roots(cx);
    }
}

/// The part of `old` to replace, and with what, to make it `new`. Neither end
/// of the part is inside a character or a CRLF pair.
fn middle<'a>(old: &str, new: &'a str) -> (Range<usize>, &'a str) {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let mut start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    while !old.is_char_boundary(start) || old[..start].ends_with('\r') {
        start -= 1;
    }
    let most = a.len().min(b.len()) - start;
    let tails = a.iter().rev().zip(b.iter().rev());
    let mut end = tails.take(most).take_while(|(x, y)| x == y).count();
    while !old.is_char_boundary(old.len() - end) || old[old.len() - end..].starts_with('\n') {
        end -= 1;
    }
    (start..old.len() - end, &new[start..new.len() - end])
}

#[cfg(test)]
mod tests {
    use super::middle;

    #[test]
    fn only_what_differs_is_replaced_and_no_character_is_split() {
        for (old, new, range, with) in [
            ("abc", "abXc", 2..2, "X"),
            ("aé!", "aè!", 1..3, "è"),
            ("a\r\nb", "a\nb", 1..3, "\n"),
            ("a\nb", "a\r\nb", 1..2, "\r\n"),
            ("aa", "aaa", 2..2, "a"),
            ("same", "same", 4..4, ""),
        ] {
            assert_eq!(middle(old, new), (range, with), "{old:?} to {new:?}");
        }
    }
}
