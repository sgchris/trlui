//! Writing open files.

use super::*;

impl Documents {
    /// True once the file holds what the editor held. `force` writes over a
    /// change on disk and brings a deleted file back.
    pub fn save(&mut self, path: &Path, force: bool, cx: &mut Context<Self>) -> Task<bool> {
        self.save_one(path, force, false, cx)
    }

    /// `quiet` leaves telling about a failure to the caller.
    pub(super) fn save_one(
        &mut self,
        path: &Path,
        force: bool,
        quiet: bool,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let Some(doc) = self.get(path).cloned() else {
            return Task::ready(true);
        };
        let path = doc.read(cx).path.clone();
        let Some(editor) = doc.read(cx).editor.clone() else {
            return Task::ready(true);
        };
        if let Some(saving) = doc.read(cx).saving.clone() {
            return cx.spawn(async move |this, cx| {
                saving.recv().await.ok();
                match this.update(cx, |this, cx| this.save_one(&path, force, quiet, cx)) {
                    Ok(save) => save.await,
                    Err(_) => false,
                }
            });
        }
        if !doc.read(cx).dirty && !force {
            return Task::ready(true);
        }
        let Some(root) = self.root_of(&path) else {
            return Task::ready(true);
        };
        // A copy of the rope is cheap; its text is made in the background.
        let text = editor.read(cx).text().clone();
        // Forced, it writes over what the user has been told about, no more.
        let (eol, was_crlf, bom, expected, absent) = {
            let doc = doc.read(cx);
            let expected = match (force, doc.disk, &doc.theirs) {
                (true, DiskState::Changed, Some(theirs)) => Some(theirs.stamp),
                (true, DiskState::Changed, None) | (true, DiskState::Deleted, _) => None,
                _ => Some(doc.saved),
            };
            let absent = force && doc.disk == DiskState::Deleted;
            (doc.eol, doc.was_crlf, doc.bom, expected, absent)
        };
        let (done, saving) = smol::channel::bounded::<()>(1);
        doc.update(cx, |doc, _| doc.saving = Some(saving));
        let writing = {
            let (path, root, text) = (path.clone(), root.clone(), text.clone());
            cx.background_spawn(async move {
                // A deleted worktree's folder is never made again.
                if !root.is_dir() {
                    return None;
                }
                // Made again since the user was told it was deleted.
                if absent && std::fs::symlink_metadata(&path).is_ok() {
                    return Some(Err(SaveError::ChangedOnDisk));
                }
                let text = text.to_string();
                // Undone to before the change that mixed them, the text is
                // CRLF again.
                let eol = match eol {
                    Eol::Mixed if was_crlf && !text.contains('\r') => Eol::Crlf,
                    eol => eol,
                };
                // Saving anyway brings the file's folder back too.
                if force
                    && let Some(dir) = path.parent()
                    && dir.starts_with(&root)
                    && let Err(e) = std::fs::create_dir_all(dir)
                {
                    return Some(Err(SaveError::Io(e)));
                }
                Some(file::save(&path, &text, eol, bom, expected.as_ref()))
            })
        };
        cx.spawn(async move |this, cx| {
            let written = writing.await;
            let saved = this.update(cx, |this, cx| {
                doc.update(cx, |doc, _| doc.saving = None);
                drop(done);
                this.written(&doc, root, text, written, quiet, cx)
            });
            saved.unwrap_or(false)
        })
    }

    pub(super) fn written(
        &mut self,
        doc: &Entity<Document>,
        root: PathBuf,
        text: Rope,
        written: Option<Result<file::Stamp, SaveError>>,
        quiet: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let path = doc.read(cx).path.clone();
        match written {
            None => {
                self.set_gone(root, true, cx);
                false
            }
            Some(Ok(stamp)) => {
                doc.update(cx, |doc, cx| {
                    doc.saved = stamp;
                    doc.saved_text = text;
                    doc.disk = DiskState::Same;
                    doc.theirs = None;
                    doc.refused = false;
                    doc.revision += 1;
                    // More may have been typed while it was written.
                    doc.update_dirty(cx);
                    cx.notify();
                });
                cx.emit(DocumentsEvent::Saved(path));
                cx.emit(DocumentsEvent::DirtyChanged);
                cx.notify();
                true
            }
            Some(Err(SaveError::ChangedOnDisk)) => {
                doc.update(cx, |doc, cx| {
                    doc.disk = DiskState::Changed;
                    doc.refused = true;
                    cx.notify();
                });
                cx.notify();
                // To have what is there at hand.
                self.check(path, cx);
                false
            }
            Some(Err(SaveError::Missing)) => {
                self.set_disk(doc, DiskState::Deleted, None, cx);
                false
            }
            Some(Err(SaveError::Io(e))) => {
                tracing::error!(%e, "save failed");
                if !quiet {
                    cx.emit(toast(format!("Couldn't save {}: {e}", name_of(&path))));
                }
                false
            }
        }
    }

    /// Save every unsaved file, of every worktree. One toast names those that
    /// weren't saved.
    pub fn save_all(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let saves: Vec<(PathBuf, Task<bool>)> = self
            .dirty_paths(cx)
            .into_iter()
            .map(|path| {
                let save = self.save_one(&path, false, true, cx);
                (path, save)
            })
            .collect();
        cx.spawn(async move |this, cx| {
            let mut failed = Vec::new();
            for (path, save) in saves {
                if !save.await {
                    failed.push(path);
                }
            }
            if failed.is_empty() {
                return true;
            }
            this.update(cx, |_, cx| cx.emit(not_saved(&failed))).ok();
            false
        })
    }

    /// Done when the saves under way are. Nothing is saved by itself.
    pub fn finish_saving(&self, cx: &mut Context<Self>) -> Task<()> {
        let saving: Vec<_> = self
            .docs
            .values()
            .filter_map(|d| d.read(cx).saving.clone())
            .collect();
        cx.background_spawn(async move {
            for save in saving {
                save.recv().await.ok();
            }
        })
    }
}
