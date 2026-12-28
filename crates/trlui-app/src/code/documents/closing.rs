//! Closing tabs, and opening them again.

use super::*;

impl Documents {
    /// Close tabs of the shown set, asking once when any of them is unsaved.
    pub fn close(&mut self, which: Close, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.order().to_vec();
        let at = |path: &Path| {
            self.spelt(path)
                .and_then(|p| order.iter().position(|o| *o == p))
        };
        let targets: Vec<PathBuf> = match &which {
            Close::One(path) => at(path).map(|i| order[i].clone()).into_iter().collect(),
            Close::Others(path) => match at(path) {
                Some(keep) => order
                    .iter()
                    .filter(|p| **p != order[keep])
                    .cloned()
                    .collect(),
                None => Vec::new(),
            },
            Close::ToTheRight(path) => at(path).map_or_else(Vec::new, |i| order[i + 1..].to_vec()),
            Close::Saved => order
                .iter()
                .filter(|p| self.docs.get(*p).is_some_and(|d| !d.read(cx).dirty))
                .cloned()
                .collect(),
            Close::All => order.clone(),
        };
        let dirty: Vec<PathBuf> = targets
            .iter()
            .filter(|p| self.docs.get(*p).is_some_and(|d| d.read(cx).dirty))
            .cloned()
            .collect();
        if dirty.is_empty() {
            self.remove(&targets, true, window, cx);
            return;
        }
        let names: Vec<String> = dirty.iter().map(|p| name_of(p)).collect();
        let (save, discard) = (cx.weak_entity(), cx.weak_entity());
        if self.root.as_ref().is_some_and(|r| self.gone.contains(r)) {
            let discard_all = move |window: &mut Window, cx: &mut App| {
                discard
                    .update(cx, |this, cx| this.remove(&targets, true, window, cx))
                    .ok();
            };
            bars::ask_discard(&names.join(", "), discard_all, window, cx);
            return;
        }
        let (all, named) = (targets.clone(), dirty.clone());
        close_dialog::open(
            &names,
            move |window, cx| {
                save.update(cx, |this, cx| {
                    this.save_and_close(all.clone(), dirty.clone(), window, cx)
                })
                .ok();
            },
            move |window, cx| {
                discard
                    .update(cx, |this, cx| {
                        // One that was edited after the question stays.
                        let unasked = |p: &PathBuf| {
                            !named.contains(p) && this.docs.get(p).is_some_and(|d| d.read(cx).dirty)
                        };
                        let closing: Vec<PathBuf> =
                            targets.iter().filter(|p| !unasked(p)).cloned().collect();
                        this.remove(&closing, true, window, cx);
                    })
                    .ok();
            },
            window,
            cx,
        );
    }

    /// Save `dirty`, then close `targets`, all but what couldn't be saved.
    pub(in crate::code) fn save_and_close(
        &mut self,
        targets: Vec<PathBuf>,
        dirty: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saves: Vec<(PathBuf, Task<bool>)> = dirty
            .into_iter()
            .map(|path| {
                let save = self.save_one(&path, false, true, cx);
                (path, save)
            })
            .collect();
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            let mut kept = Vec::new();
            for (path, save) in saves {
                if !save.await {
                    kept.push(path);
                }
            }
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if !kept.is_empty() {
                            cx.emit(not_saved(&kept));
                        }
                        // Typing goes on while the files are written.
                        let edited =
                            |p: &PathBuf| this.docs.get(p).is_some_and(|d| d.read(cx).dirty);
                        let closing: Vec<PathBuf> = targets
                            .into_iter()
                            .filter(|p| !kept.contains(p) && !edited(p))
                            .collect();
                        this.remove(&closing, true, window, cx);
                    })
                })
                .ok();
        })
        .detach();
    }

    /// Take the tabs away. `closed` ones can be opened again.
    pub(super) fn remove(
        &mut self,
        paths: &[PathBuf],
        closed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let positions: HashMap<&PathBuf, (usize, usize)> = paths
            .iter()
            .filter_map(|p| Some((p, self.docs.get(p)?.read(cx).current_position(cx))))
            .collect();
        let focused = self
            .active()
            .and_then(|d| d.read(cx).editor.clone())
            .is_some_and(|editor| {
                gpui::Focusable::focus_handle(editor.read(cx), cx).contains_focused(window, cx)
            });
        let before = self.active_path().map(Path::to_path_buf);
        for tabs in self.sets.values_mut() {
            if let Some(active) = &tabs.active
                && paths.contains(active)
                && let Some(at) = tabs.order.iter().position(|p| p == active)
            {
                // The nearest one staying, on the right and else on the left.
                let stays = |p: &&PathBuf| !paths.contains(*p);
                let next = tabs.order[at..].iter().find(stays);
                tabs.active = next
                    .or_else(|| tabs.order[..at].iter().rev().find(stays))
                    .cloned();
            }
            for path in paths {
                if !tabs.order.contains(path) {
                    continue;
                }
                tabs.order.retain(|p| p != path);
                if closed && let Some(position) = positions.get(path) {
                    tabs.closed.retain(|(p, _)| p != path);
                    tabs.closed.push((path.clone(), *position));
                    if tabs.closed.len() > CLOSED {
                        tabs.closed.remove(0);
                    }
                }
            }
        }
        for path in paths {
            if self.sets.values().all(|t| !t.order.contains(path)) {
                self.docs.remove(path);
            }
        }
        let active = self.active_path().map(Path::to_path_buf);
        if active != before
            && let Some(active) = active
        {
            self.show(active, focused, window, cx);
        }
        self.remember_now(cx);
        cx.emit(DocumentsEvent::ActiveChanged);
        cx.emit(DocumentsEvent::DirtyChanged);
        cx.notify();
    }

    /// Open the last closed file of this worktree, where it was left.
    pub fn reopen_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        loop {
            let Some(root) = self.root.clone() else {
                return;
            };
            let Some(tabs) = self.sets.get_mut(&root) else {
                return;
            };
            let Some((path, position)) = tabs.closed.pop() else {
                return;
            };
            if tabs.order.contains(&path) {
                continue;
            }
            self.docs
                .entry(path.clone())
                .or_insert_with(|| cx.new(|_| Document::new(path.clone(), position)));
            self.open(path, None, window, cx);
            return;
        }
    }
}
