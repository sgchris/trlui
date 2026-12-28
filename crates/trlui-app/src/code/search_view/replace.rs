//! Replacing what a search found, and putting it back.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use gpui::{App, AppContext as _, Context, Window};
use trlui_code::file;
use trlui_code::search::{self, Chosen, FileMatches, LineMatch, ReplaceReport, Replaced};

use super::super::replace_dialog;
use super::{Row, SearchView, count, counted, in_files, name_of};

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

/// Whether `text` still holds `lines`, which are in order, where the search
/// found them.
fn still_there(text: &str, lines: &[LineMatch]) -> bool {
    let (mut number, mut counted) = (0, 0);
    lines.iter().all(|line| {
        let Some(between) = text.as_bytes().get(counted..line.start) else {
            return false;
        };
        number += between.iter().filter(|&&b| b == b'\n').count();
        counted = line.start;
        number == line.line as usize
            && text
                .get(line.start..)
                .is_some_and(|rest| rest.starts_with(&line.text))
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
            .filter(|file| documents.text_of(&file.path, cx).is_none())
            .map(chosen)
            .collect();
        if !search::can_undo(&on_disk) {
            body.push_str(" This can't be undone.");
        }
        let this = cx.weak_entity();
        replace_dialog::open(
            title.into(),
            body.into(),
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
        for file in files.iter().filter(|file| file.path.starts_with(&root)) {
            let Some(text) = self.documents.read(cx).text_of(&file.path, cx) else {
                on_disk.push(chosen(file));
                continue;
            };
            if !still_there(&text, &file.lines) {
                skipped.push((file.path.clone(), search::CHANGED.into()));
                continue;
            }
            let lines = file.lines.iter().map(|line| line.line).collect();
            let edits = search::replace_edits(&text, &matcher, &with);
            let edits = search::on_lines(&text, edits, &lines);
            let (after, back) = search::apply(&text, &edits);
            self.documents.update(cx, |documents, cx| {
                documents.apply_edits(&file.path, edits, window, cx)
            });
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
        let written = cx.background_spawn(async move {
            let report = search::replace_on_disk(&on_disk, &matcher, &with);
            drop(done);
            report
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let mut report = written.await;
            this.update(cx, |this, cx| {
                this.replacing = None;
                if this.root.as_ref() != Some(&root) {
                    return;
                }
                report.skipped.append(&mut skipped);
                this.replaced(generation, files, report, edited, undoable, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn replaced(
        &mut self,
        generation: u64,
        files: Vec<FileMatches>,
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
        let lines: HashMap<&PathBuf, &[LineMatch]> = files
            .iter()
            .filter(|file| done.contains(&file.path))
            .map(|file| (&file.path, &file.lines[..]))
            .collect();
        let matches: usize = lines.values().map(|lines| count(lines)).sum();
        // A newer search has its own results.
        if generation == self.generation {
            for (path, lines) in &lines {
                let Some(at) = self.results.iter().position(|f| f.matches.path == **path) else {
                    continue;
                };
                let gone: HashSet<u32> = lines.iter().map(|line| line.line).collect();
                let left = &mut self.results[at].matches.lines;
                left.retain(|line| !gone.contains(&line.line));
                if left.is_empty() {
                    self.results.remove(at);
                }
            }
        }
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
            format!("Replaced {}", in_files(matches, lines.len()))
        } else {
            "Nothing was replaced".to_string()
        };
        let touched: HashSet<PathBuf> = files.iter().map(|file| file.path.clone()).collect();
        self.banner = Some(Banner {
            text,
            notes,
            undo: (undoable && matches > 0).then_some(Undo {
                disk: report.done,
                open,
            }),
        });
        // Where the rest of those files is now.
        self.changed(|file| touched.contains(&file.path), cx);
        self.listed_changed(cx);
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
