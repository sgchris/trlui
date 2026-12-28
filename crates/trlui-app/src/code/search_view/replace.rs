//! Replacing what a search found, and putting it back.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use gpui::{App, AppContext as _, Context, Window};
use trlui_code::file;
use trlui_code::search::{self, Chosen, FileMatches, LineMatch, ReplaceReport, Replaced};

use super::super::documents::DocumentsEvent;
use super::{Row, SearchView, count, counted, in_files, name_of, search_files};
use crate::shell::confirm::{ConfirmSpec, open_confirm_on_primary};
use crate::shell::toast::{Toast, ToastKind};

/// What was replaced in an open file.
pub(super) struct Edited {
    path: PathBuf,
    before: String,
    after: String,
    back: Vec<(Range<usize>, String)>,
}

pub(super) struct Undo {
    disk: Vec<Replaced>,
    open: Vec<Edited>,
}

/// What the last replacement did.
pub(super) struct Banner {
    pub text: String,
    pub notes: Vec<String>,
    pub undo: Option<Undo>,
}

/// Whether every line of `listed` is in `now` as it was, with no match more
/// or less. With `cut`, a line may have matches that weren't listed.
fn as_listed(listed: &[LineMatch], now: &[LineMatch], cut: bool) -> bool {
    let now: HashMap<u32, &LineMatch> = now.iter().map(|line| (line.line, line)).collect();
    listed.iter().all(|line| {
        now.get(&line.line).is_some_and(|now| {
            now.start == line.start
                && now.text == line.text
                && now.ranges.starts_with(&line.ranges)
                && (cut || now.ranges.len() == line.ranges.len())
        })
    })
}

impl SearchView {
    /// The listed matches that a row's replace button stands for.
    pub(super) fn scope(&self, row: Row) -> Vec<FileMatches> {
        match row {
            Row::File(i) => vec![self.results[i].matches.clone()],
            Row::Line(i, j) => {
                let file = &self.results[i].matches;
                vec![FileMatches {
                    path: file.path.clone(),
                    lines: vec![file.lines[j].clone()],
                    stamp: file.stamp,
                }]
            }
        }
    }

    pub(super) fn can_replace(&self, cx: &App) -> bool {
        self.replacing.is_none() && !self.results.is_empty() && self.is_current(cx)
    }

    pub(super) fn ask_replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_replace(cx) || self.searching || self.cut {
            return;
        }
        // What is asked about is what gets replaced.
        let files: Vec<FileMatches> = self.results.iter().map(|f| f.matches.clone()).collect();
        let with = self.replacement.read(cx).value().to_string();
        let what = in_files(self.matches(), files.len());
        let (title, mut body) = if with.is_empty() {
            (
                format!("Delete {what}?"),
                "The matched text is removed.".to_string(),
            )
        } else {
            (
                format!("Replace {what}?"),
                format!("Replace them with “{with}”."),
            )
        };
        let documents = self.documents.read(cx);
        let on_disk: Vec<Chosen> = files
            .iter()
            .filter(|file| !documents.is_loaded(&file.path, cx))
            .map(chosen)
            .collect();
        if !search::can_undo(&on_disk) {
            body.push_str(" This can't be undone.");
        }
        let this = cx.weak_entity();
        let spec = ConfirmSpec {
            title: title.into(),
            body: body.into(),
            items: Vec::new(),
            confirm_label: "Replace".into(),
            destructive: false,
            focus_cancel: false,
        };
        open_confirm_on_primary(
            spec,
            move |window, cx| {
                let (files, with) = (files.clone(), with.clone());
                this.update(cx, |this, cx| this.replace(files, with, window, cx))
                    .ok();
            },
            window,
            cx,
        );
    }

    /// Replace in the listed lines of `files`: open files in their editors,
    /// the others on disk.
    pub(super) fn replace(
        &mut self,
        files: Vec<FileMatches>,
        with: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(root), Some((_, matcher))) = (self.root.clone(), &self.searched) else {
            return;
        };
        if self.replacing.is_some() {
            return;
        }
        let matcher = matcher.clone();
        self.banner = None;
        let mut on_disk = Vec::new();
        let mut edited = Vec::new();
        let mut skipped: Vec<(PathBuf, String)> = Vec::new();
        // What each open file holds once its turn is over.
        let mut texts: HashMap<PathBuf, String> = HashMap::new();
        for file in files.iter().filter(|file| file.path.starts_with(&root)) {
            let Some(text) = self.documents.read(cx).text_of(&file.path, cx) else {
                on_disk.push(chosen(file));
                continue;
            };
            let now = search::search_file(&root, &file.path, &matcher, Some(&text));
            if !now.is_some_and(|(now, _)| as_listed(&file.lines, &now.lines, self.cut)) {
                skipped.push((file.path.clone(), search::CHANGED.into()));
                texts.insert(file.path.clone(), text);
                continue;
            }
            let lines = file.lines.iter().map(|line| line.line).collect();
            let edits = search::replace_edits(&text, &matcher, &with);
            let edits = search::on_lines(&text, edits, &lines);
            let (after, back) = search::apply(&text, &edits);
            self.documents.update(cx, |documents, cx| {
                documents.apply_edits(&file.path, edits, window, cx)
            });
            texts.insert(file.path.clone(), after.clone());
            edited.push(Edited {
                path: file.path.clone(),
                before: text,
                after,
                back,
            });
        }
        let (done, replacing) = smol::channel::bounded::<()>(1);
        self.replacing = Some(replacing);
        let undoable = search::can_undo(&on_disk);
        let written = {
            let (root, touched) = (root.clone(), files.clone());
            let cancel = self.cancel.clone();
            cx.background_spawn(async move {
                let report = search::replace_on_disk(&on_disk, &matcher, &with);
                // Quitting needn't wait for the looking again.
                drop(done);
                // At once, so that the rows never stand for what was there
                // before.
                let touched = touched
                    .into_iter()
                    .map(|file| {
                        let text = texts.remove(&file.path);
                        (file.path, text)
                    })
                    .collect();
                let again = search_files(&root, &matcher, touched, &cancel);
                (report, again)
            })
        };
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let (mut report, again) = written.await;
            this.update(cx, |this, cx| {
                this.replacing = None;
                report.skipped.append(&mut skipped);
                if this.root.as_ref() != Some(&root) {
                    this.tell_of_other(&report, edited.len(), cx);
                    return;
                }
                this.replaced(&files, report, edited, undoable, cx);
                // A newer search has its own results.
                if this.generation == generation {
                    this.replacements += 1;
                    this.searched_again(again, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The worktree was switched while it was written: what happened there
    /// would otherwise go unsaid.
    fn tell_of_other(&self, report: &ReplaceReport, edited: usize, cx: &mut Context<Self>) {
        let done = report.done.len() + edited;
        let left = report.skipped.len();
        let mut text = format!(
            "Replaced in {} of the other worktree. It can't be undone.",
            counted(done, "file", "files")
        );
        if left > 0 {
            let were = if left == 1 { "was" } else { "were" };
            text = format!(
                "{text} {} {were} left alone.",
                counted(left, "file", "files")
            );
        }
        self.documents.update(cx, |_, cx| {
            cx.emit(DocumentsEvent::Toast(Toast {
                kind: ToastKind::Info,
                message: text.into(),
            }))
        });
    }

    fn replaced(
        &mut self,
        files: &[FileMatches],
        report: ReplaceReport,
        open: Vec<Edited>,
        undoable: bool,
        cx: &mut Context<Self>,
    ) {
        let done: HashSet<&PathBuf> = report
            .done
            .iter()
            .map(|file| &file.path)
            .chain(open.iter().map(|file| &file.path))
            .collect();
        let replaced = files.iter().filter(|file| done.contains(&file.path));
        let (in_how_many, matches) = replaced.fold((0, 0), |(files, matches), file| {
            (files + 1, matches + count(&file.lines))
        });
        let changed = report
            .skipped
            .iter()
            .filter(|(_, why)| why == search::CHANGED)
            .count();
        let mut notes = Vec::new();
        if changed > 0 {
            let were = if changed == 1 { "was" } else { "were" };
            notes.push(format!(
                "{} changed since the search and {were} left alone.",
                counted(changed, "file", "files")
            ));
        }
        notes.extend(
            report
                .skipped
                .iter()
                .filter(|(_, why)| why != search::CHANGED)
                .map(|(path, why)| format!("{} was left alone: {why}.", name_of(path))),
        );
        let text = if matches > 0 {
            format!("Replaced {}", in_files(matches, in_how_many))
        } else {
            "Nothing was replaced".to_string()
        };
        self.banner = Some(Banner {
            text,
            notes,
            undo: (undoable && matches > 0).then_some(Undo {
                disk: report.done,
                open,
            }),
        });
        cx.notify();
    }

    /// Put back what the last replacement changed.
    pub(super) fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.replacing.is_some() {
            return;
        }
        let Some(undo) = self.banner.as_mut().and_then(|banner| banner.undo.take()) else {
            return;
        };
        let mut failed: Vec<(PathBuf, String)> = Vec::new();
        let mut closed = Vec::new();
        for file in undo.open {
            match self.documents.read(cx).text_of(&file.path, cx) {
                Some(text) if text == file.after => {
                    self.documents.update(cx, |documents, cx| {
                        documents.apply_edits(&file.path, file.back, window, cx)
                    });
                }
                Some(text) if text == file.before => {}
                Some(_) => failed.push((file.path, CHANGED_AFTER.into())),
                // Closed since; it may have been saved first.
                None => closed.push(file),
            }
        }
        let (done, replacing) = smol::channel::bounded::<()>(1);
        self.replacing = Some(replacing);
        let disk = undo.disk;
        let restored = cx.background_spawn(async move {
            let mut failed = search::undo_replace(&disk);
            failed.extend(
                closed
                    .into_iter()
                    .filter_map(|file| Some((file.path.clone(), restore_closed(&file).err()?))),
            );
            drop(done);
            failed
        });
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            failed.extend(restored.await);
            this.update(cx, |this, cx| {
                this.replacing = None;
                if this.root != root {
                    return;
                }
                this.search_now(cx);
                if !failed.is_empty() {
                    let notes = failed
                        .iter()
                        .map(|(path, why)| format!("{} wasn't restored: {why}.", name_of(path)));
                    this.banner = Some(Banner {
                        text: "Undone in part".into(),
                        notes: notes.collect(),
                        undo: None,
                    });
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

const CHANGED_AFTER: &str = "it changed since the replacement";

fn restore_closed(file: &Edited) -> Result<(), String> {
    let found = file::load(&file.path).map_err(|e| e.to_string())?;
    if found.text == file.before {
        return Ok(());
    }
    if found.text != file.after {
        return Err(CHANGED_AFTER.into());
    }
    let (eol, bom, stamp) = (found.eol, found.bom, found.stamp);
    file::save(&file.path, &file.before, eol, bom, Some(&stamp))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn chosen(file: &FileMatches) -> Chosen {
    Chosen {
        path: file.path.clone(),
        stamp: file.stamp,
        lines: file.lines.iter().map(|line| line.line).collect(),
    }
}
