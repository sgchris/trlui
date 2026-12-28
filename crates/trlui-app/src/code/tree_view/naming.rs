//! Typing the name of a new or renamed item in its row.

use super::*;

impl TreeView {
    /// Where a new item goes: in the selected folder, or beside the selected file.
    pub(super) fn new_parent(&self) -> Option<PathBuf> {
        let root = self.tree.as_ref()?.root();
        Some(match self.selected_row() {
            Some((_, row)) if matches!(row.kind, RowKind::Dir { .. }) => row.path.clone(),
            Some((_, row)) => row.path.parent().unwrap_or(root).to_path_buf(),
            None => root.to_path_buf(),
        })
    }

    pub(super) fn start_new(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.new_parent() else {
            return;
        };
        let folded = self.rows().iter().any(|row| {
            row.path == parent
                && matches!(
                    row.kind,
                    RowKind::Dir {
                        expanded: false,
                        ..
                    }
                )
        });
        if folded {
            self.toggle(&parent, cx);
        }
        self.start_naming(Target::New { parent, folder }, String::new(), window, cx);
    }

    pub(super) fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, row)) = self.selected_row() else {
            return;
        };
        let target = Target::Rename {
            path: row.path.clone(),
            folder: matches!(row.kind, RowKind::Dir { .. }),
        };
        let name = name_of(&row.path);
        self.start_naming(target, name, window, cx);
    }

    pub(super) fn start_naming(
        &mut self,
        target: Target,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A file's name is selected up to its extension, a folder's whole.
        let selected = match &target {
            Target::Rename { folder: false, .. } => name.rfind('.').filter(|&dot| dot > 0),
            _ => None,
        }
        .unwrap_or(name.len());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.check_name(cx),
                InputEvent::PressEnter { .. } => this.commit(false, window, cx),
                InputEvent::Blur => this.blurred(window, cx),
                InputEvent::Focus => {}
            },
        );
        input.update(cx, |input, cx| input.set_selected_range(0..selected, cx));
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.naming = Some(NameInput {
            target,
            input,
            problem: None,
            busy: false,
            _subscription: subscription,
        });
        self.scroll_pending = true;
        cx.notify();
    }

    pub(super) fn blurred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = &self.naming else {
            return;
        };
        // The window lost the focus, not the input.
        if naming.input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        // Scrolling a half-typed name out of sight isn't finishing it.
        if !self.name_in_view() {
            return self.cancel_naming(false, window, cx);
        }
        self.commit(true, window, cx);
    }

    /// Whether any of the line holding the name input is on screen.
    pub(super) fn name_in_view(&self) -> bool {
        let Some(naming) = self.naming_place() else {
            return false;
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        let top = px(ROW_HEIGHT * naming.at as f32) + handle.offset().y;
        top + px(ROW_HEIGHT) > px(0.) && top < handle.bounds().size.height
    }

    /// Where the typed name leads, or what is wrong with it.
    pub(super) fn typed_destination(&self, cx: &App) -> Option<Result<Option<PathBuf>, SharedString>> {
        let naming = self.naming.as_ref()?;
        let folder = match &naming.target {
            Target::New { parent, .. } => Some(parent.as_path()),
            Target::Rename { path, .. } => path.parent(),
        };
        let siblings = folder.and_then(|dir| self.tree.as_ref()?.entries(dir));
        let name = naming.input.read(cx).value();
        Some(destination(&naming.target, &name, siblings))
    }

    pub(super) fn check_name(&mut self, cx: &mut Context<Self>) {
        let problem = self.typed_destination(cx).and_then(Result::err);
        if let Some(naming) = &mut self.naming {
            naming.problem = problem;
            cx.notify();
        }
    }

    pub(super) fn cancel_naming(&mut self, focus_tree: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.naming = None;
        if focus_tree {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Make the change the typed name asks for. `left` when the input lost the focus.
    pub(super) fn commit(&mut self, left: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.naming.as_ref().is_none_or(|naming| naming.busy) {
            return;
        }
        let dest = match self.typed_destination(cx) {
            Some(Ok(Some(dest))) => dest,
            Some(Err(problem)) if !left => {
                if let Some(naming) = &mut self.naming {
                    naming.problem = Some(problem);
                    cx.notify();
                }
                return;
            }
            _ => return self.cancel_naming(!left, window, cx),
        };
        let Some(root) = self.tree.as_ref().map(|t| t.root().to_path_buf()) else {
            return;
        };
        let Some(naming) = &mut self.naming else {
            return;
        };
        naming.busy = true;
        let target = naming.target.clone();
        let generation = self.generation;
        let changed = {
            let (target, dest) = (target.clone(), dest.clone());
            cx.background_spawn(async move {
                match &target {
                    Target::New { folder: true, .. } => fs_ops::create_dir(&root, &dest),
                    Target::New { folder: false, .. } => fs_ops::create_file(&root, &dest),
                    Target::Rename { path, .. } => fs_ops::rename(&root, path, &dest),
                }
            })
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = changed.await;
            this.update_in(cx, |this, window, cx| {
                if generation == this.generation {
                    this.changed(target, dest, result, left, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The disk has answered.
    pub(super) fn changed(
        &mut self,
        target: Target,
        dest: PathBuf,
        result: Result<(), FsError>,
        left: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The input may have been cancelled, or another started, meanwhile.
        let same = self.naming.as_ref().is_some_and(|n| n.target == target);
        if let Err(e) = result {
            match &mut self.naming {
                Some(naming) if same && !left => {
                    naming.busy = false;
                    naming.problem = Some(e.to_string().into());
                    let handle = naming.input.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                    cx.notify();
                }
                _ => {
                    if same {
                        self.cancel_naming(false, window, cx);
                    }
                    notify_error(e.to_string(), window, cx);
                }
            }
            return;
        }
        if same {
            self.cancel_naming(!left, window, cx);
        }
        let Some(tree) = &mut self.tree else {
            return;
        };
        let root = tree.root().to_path_buf();
        match target {
            Target::Rename { path, .. } => {
                tree.moved(&path, &dest);
                if let Some(parent) = path.parent() {
                    self.load(parent.to_path_buf(), cx);
                }
                self.select(Some(dest.clone()), cx);
                cx.emit(TreeEvent::Renamed {
                    from: path,
                    to: dest,
                });
            }
            Target::New { folder, .. } => {
                tree.reveal(&dest);
                // Every folder above may have gained something.
                let above = dest.ancestors().skip(1);
                for dir in above.take_while(|dir| dir.starts_with(&root)) {
                    self.load(dir.to_path_buf(), cx);
                }
                self.select(Some(dest.clone()), cx);
                if !folder {
                    cx.emit(TreeEvent::Open {
                        path: dest,
                        keep_focus: false,
                    });
                }
            }
        }
        self.unfolded(cx);
    }

    /// Where the name input goes among the rows.
    pub(super) fn naming_place(&self) -> Option<Naming> {
        let naming = self.naming.as_ref()?;
        let rows = self.rows();
        let problem = naming.problem.is_some();
        let place = |at, depth, replaces| Naming {
            at,
            depth,
            replaces,
            problem,
        };
        Some(match &naming.target {
            Target::Rename { path, .. } => {
                let at = rows.iter().position(|row| &row.path == path)?;
                place(at, rows[at].depth, true)
            }
            Target::New { parent, folder } => {
                let root = self.tree.as_ref()?.root();
                let (mut at, depth) = if parent == root {
                    (0, 0)
                } else {
                    let i = rows.iter().position(|row| &row.path == parent)?;
                    (i + 1, rows[i].depth + 1)
                };
                if !folder {
                    // After the folders, and what they hold.
                    while rows.get(at).is_some_and(|row| {
                        row.depth > depth
                            || (row.depth == depth && matches!(row.kind, RowKind::Dir { .. }))
                    }) {
                        at += 1;
                    }
                }
                place(at, depth, false)
            }
        })
    }
}
