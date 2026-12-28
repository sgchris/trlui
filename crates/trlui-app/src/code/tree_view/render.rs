//! Drawing the tree.

use super::*;

impl TreeView {
    pub(super) fn line(&self, index: usize, naming: Option<Naming>) -> Option<Line<'_>> {
        let rows = self.rows();
        let Some(n) = naming else {
            return rows.get(index).map(Line::Row);
        };
        if index == n.at {
            return Some(Line::Name { depth: n.depth });
        }
        if n.problem && index == n.at + 1 {
            return Some(Line::Problem { depth: n.depth });
        }
        let mut row = index;
        if index > n.at {
            row -= usize::from(!n.replaces) + usize::from(n.problem);
        }
        rows.get(row).map(Line::Row)
    }

    /// The line to bring into view.
    pub(super) fn line_to_show(&self, naming: Option<Naming>) -> Option<usize> {
        if let Some(n) = naming {
            return Some(n.at + usize::from(n.problem));
        }
        self.selected_row().map(|(at, _)| at)
    }

    pub(super) fn render_lines(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let naming = self.naming_place();
        let focused = self.focus.is_focused(window);
        range
            .filter_map(|index| {
                Some(match self.line(index, naming)? {
                    Line::Row(row) => self.render_row(index, row, focused, cx),
                    Line::Name { depth } => self.render_name(depth),
                    Line::Problem { depth } => self.render_problem(depth),
                })
            })
            .collect()
    }

    pub(super) fn render_row(
        &self,
        index: usize,
        row: &Row,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let RowKind::Error(error) = &row.kind {
            return line_shell(row.depth)
                .child(div().w(px(16.0)).flex_none())
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(META_FONT_SIZE))
                        .text_color(color(tokens::TEXT_MUTED))
                        .child(format!("Can't open: {error}")),
                )
                .into_any_element();
        }
        let selected = self.selected.as_ref() == Some(&row.path);
        let (chevron, kind_icon) = match row.kind {
            RowKind::Dir { expanded: true, .. } => {
                (Some(IconName::ChevronDown), IconName::FolderOpen)
            }
            RowKind::Dir { .. } => (Some(IconName::ChevronRight), IconName::Folder),
            _ => (None, file_icon(&row.path)),
        };
        let selector = {
            let root = self.tree.as_ref().map(Tree::root);
            let below = root.and_then(|root| row.path.strip_prefix(root).ok());
            let path = row.path.clone();
            let below = below.map(Path::to_path_buf).unwrap_or(path);
            move || format!("code-row-{}", below.to_string_lossy().replace('\\', "/"))
        };
        let (path, right) = (row.path.clone(), row.path.clone());
        line_shell(row.depth)
            .id(("code-row", index))
            .debug_selector(selector)
            .cursor_pointer()
            .border_1()
            .border_color(if selected && focused {
                color(tokens::ACCENT)
            } else {
                gpui::transparent_black()
            })
            .when(selected, |line| line.bg(color(tokens::SELECTION_BG)))
            .when(!selected, |line| line.hover(|s| s.bg(color(tokens::HOVER))))
            .child(
                div()
                    .w(px(16.0))
                    .flex_none()
                    .children(chevron.map(|c| icon(c, tokens::TEXT_MUTED).size(px(14.0)))),
            )
            .child(icon(kind_icon, tokens::TEXT_MUTED))
            .child(div().min_w_0().truncate().child(name_of(&row.path)))
            .on_click(
                cx.listener(move |this, _, window, cx| this.clicked(path.clone(), window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event, window, cx| {
                    this.right_click(Some(right.clone()), event, window, cx)
                }),
            )
            .into_any_element()
    }

    pub(super) fn render_name(&self, depth: usize) -> AnyElement {
        let Some(naming) = &self.naming else {
            return line_shell(depth).into_any_element();
        };
        let kind = match naming.target {
            Target::New { folder: true, .. } | Target::Rename { folder: true, .. } => {
                IconName::Folder
            }
            _ => IconName::File,
        };
        line_shell(depth)
            .child(div().w(px(16.0)).flex_none())
            .child(icon(kind, tokens::TEXT_MUTED))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "code-name".into())
                    // The input has a menu of its own.
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(Input::new(&naming.input).small()),
            )
            .into_any_element()
    }

    pub(super) fn render_problem(&self, depth: usize) -> AnyElement {
        let problem = self
            .naming
            .as_ref()
            .and_then(|n| n.problem.clone())
            .unwrap_or_default();
        line_shell(depth)
            .child(div().w(px(16.0)).flex_none())
            .child(
                div()
                    .id("code-name-problem")
                    .debug_selector(|| "code-name-problem".into())
                    .min_w_0()
                    .truncate()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(crate::theme::Status::Error.hex()))
                    .child(problem.clone())
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(problem.clone()).build(window, cx)
                    }),
            )
            .into_any_element()
    }

    pub(super) fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str, name, tip: &'static str| {
            icon_button(id, name)
                .tooltip(tip)
                .debug_selector(move || id.into())
        };
        h_flex()
            .w_full()
            .h(px(36.0))
            .flex_none()
            .items_center()
            .px(px(8.0))
            .gap_1()
            .child(div().flex_1().child(sidebar_switch(false, {
                let this = cx.weak_entity();
                move |search, _, cx| {
                    if search {
                        this.update(cx, |_, cx| cx.emit(TreeEvent::ShowSearch)).ok();
                    }
                }
            })))
            .child(
                button("code-new-file", IconName::FilePlus, "New file")
                    .on_click(cx.listener(|this, _, window, cx| this.start_new(false, window, cx))),
            )
            .child(
                button("code-new-folder", IconName::FolderPlus, "New folder")
                    .on_click(cx.listener(|this, _, window, cx| this.start_new(true, window, cx))),
            )
            .child(
                button("code-collapse", IconName::ListCollapse, "Collapse all")
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            )
            .into_any_element()
    }
}

/// One line, indented by its depth.
pub(super) fn line_shell(depth: usize) -> gpui::Div {
    h_flex()
        .w_full()
        .h(px(ROW_HEIGHT))
        .flex_none()
        .items_center()
        .gap_1()
        .pl(px(4.0 + INDENT * depth as f32))
        .pr(px(8.0))
        .rounded(px(6.0))
}

impl Render for TreeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let naming = self.naming_place();
        // Its row was folded away or has gone from disk: the keys are the tree's again.
        if naming.is_none() && self.naming.take().is_some() {
            window.focus(&self.focus, cx);
        }
        let count = naming.map_or(self.rows().len(), |n| n.len(self.rows().len()));
        if self.scroll_pending
            && let Some(line) = self.line_to_show(naming)
        {
            self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
            self.scroll_pending = false;
        }
        // While a name is typed the keys are the input's.
        macro_rules! on_keys {
            ($run:expr) => {
                cx.listener(move |this: &mut Self, _, window, cx| {
                    if this.naming.is_some() {
                        cx.propagate();
                        return;
                    }
                    let run: fn(&mut Self, &mut Window, &mut Context<Self>) = $run;
                    run(this, window, cx);
                })
            };
        }
        let menu = self.menu.as_ref().map(|(menu, at, _)| {
            deferred(
                anchored()
                    .position(*at)
                    .snap_to_window_with_margin(px(8.0))
                    .child(menu.clone()),
            )
            .with_priority(1)
        });
        // With no row selected the list itself shows where the focus is.
        let ring = self.selected.is_none() && self.focus.is_focused(window);
        v_flex()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action::<SelectPrevious>(on_keys!(|this, _, cx| this.step(false, cx)))
            .on_action::<SelectNext>(on_keys!(|this, _, cx| this.step(true, cx)))
            .on_action::<Unfold>(on_keys!(|this, _, cx| this.unfold(cx)))
            .on_action::<Fold>(on_keys!(|this, _, cx| this.fold(cx)))
            .on_action(cx.listener(|this, _: &OpenRow, window, cx| {
                // On a button in the header `Enter` presses it.
                if this.naming.is_some() || !this.focus.is_focused(window) {
                    cx.propagate();
                    return;
                }
                this.activate(false, cx);
            }))
            .on_action::<RenameRow>(on_keys!(|this, window, cx| this.start_rename(window, cx)))
            .on_action::<DeleteRow>(on_keys!(|this, window, cx| this.request_delete(window, cx)))
            .on_action::<ShowContextMenu>(on_keys!(|this, window, cx| {
                this.open_menu_at_selection(window, cx)
            }))
            .on_action(cx.listener(|this, _: &CancelName, window, cx| {
                if this.naming.is_some() {
                    this.cancel_naming(true, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(|this, event, _, cx| this.type_ahead(event, cx)))
            .child(self.header(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(3.0))
                    .border_1()
                    .border_color(if ring {
                        color(tokens::ACCENT)
                    } else {
                        gpui::transparent_black()
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event, window, cx| {
                            this.right_click(None, event, window, cx)
                        }),
                    )
                    .child(
                        uniform_list("code-tree", count, cx.processor(Self::render_lines))
                            .track_scroll(&self.scroll)
                            .size_full(),
                    ),
            )
            .children(menu)
    }
}
