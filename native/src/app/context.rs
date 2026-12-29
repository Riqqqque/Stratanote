use super::*;

struct Entry {
    cmd: &'static str,
    name: &'static str,
    hint: &'static str,
}
pub(super) struct Menu {
    origin: (f32, f32),
    bounds: Rect,
    path: String,
    items: Vec<Entry>,
    pub selected: Option<usize>,
}
impl Menu {
    fn row(&self, i: usize) -> Rect {
        Rect::new(
            self.bounds.x + 5.,
            self.bounds.y + 5. + 30. * i as f32,
            self.bounds.w - 10.,
            30.,
        )
    }
    pub fn at(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.items.len()).find(|&i| self.row(i).contains(x, y))
    }
    pub fn draw(&self, c: &Canvas, t: Theme) {
        c.round(self.bounds, 9., t.panel);
        c.border(self.bounds, 9., t.line, 1.);
        for (i, item) in self.items.iter().enumerate() {
            let active = self.selected == Some(i);
            let r = c.button(self.row(i), active);
            if active {
                c.round(r, 5., t.selected);
            }
            let color = if active { t.strong } else { t.ink };
            c.text(
                r.x + 10.,
                r.y + (r.h - 15.6) * 0.5,
                item.name,
                13.,
                500,
                color,
            );
            let x = r.x + r.w - c.measure(item.hint, 12., 400) - 10.;
            c.text(x, r.y + (r.h - 14.4) * 0.5, item.hint, 12., 400, t.sub);
        }
    }
}

impl App {
    pub(super) fn context_menu(&mut self, x: f32, y: f32) {
        let mut items = Vec::new();
        let mut add = |cmd, name, hint| items.push(Entry { cmd, name, hint });
        let (hit, mut path) = self
            .hit()
            .map(|h| (h.cmd, h.value.clone()))
            .unwrap_or_default();
        let create = self.can_create() && !self.ws.partial && !self.ws.readonly;
        let link = !self.ws.readonly && !self.ws.partial && self.ws.paths.len() > 1;
        let on_graph = self.layout.graph.contains(x, y) && self.mode != Mode::Note;
        if on_graph && hit.is_empty() {
            let Some(node) = self.graph.context(x, y) else {
                return;
            };
            self.focus = Focus::Graph;
            path = node;
            if path.is_empty() {
                if create {
                    add("dot", "Create note here", "");
                }
                if link && !self.graph.linking() {
                    add("link-from", "Link notes", "");
                }
                if self.graph.linking() {
                    add("stop-link", "Stop linking", "Esc");
                }
                add("fit", "Fit graph", "");
                if !self.active.is_empty() {
                    add(
                        "split",
                        if self.mode == Mode::Split {
                            "Close split"
                        } else {
                            "Split with editor"
                        },
                        "Ctrl+Shift+G",
                    );
                }
            } else if path.starts_with('?') {
                if self.local() && create {
                    add("resolve", "Resolve link", "");
                }
            } else {
                if link {
                    add("link-from", "Link from here", "");
                }
                add("open", "Open note", "");
                if self.mode == Mode::Graph {
                    add("beside", "Open beside graph", "");
                }
                if self.graph.linking() {
                    add("stop-link", "Stop linking", "Esc");
                }
            }
        } else if matches!(hit, "open" | "options" | "close-tab") {
            add("open", "Open note", "");
            if self.layout.tabs.contains(x, y) {
                add("close-tab", "Close tab", "");
            }
            if self.mode != Mode::Note && link {
                add("link-from", "Link from here", "");
            }
        } else if hit == "folder" {
            if self.local() && create {
                add("in-folder", "New note in folder", "");
            }
            add(
                "folder",
                if self.tree.collapsed.contains(&path) {
                    "Expand folder"
                } else {
                    "Collapse folder"
                },
                "",
            );
        } else if hit == "graph" && self.mode == Mode::Graph {
            add("fit", "Fit graph", "");
            add("graph", "Close graph", "Ctrl+G");
        } else if hit.is_empty() && self.layout.editor.contains(x, y) && !self.active.is_empty() {
            self.focus = Focus::Editor;
            self.graph.blur();
            if let Some(e) = self.editors.get_mut(&self.active) {
                e.context_at(x, y);
            }
            if !self.ws.readonly {
                add("undo", "Undo", "Ctrl+Z");
                add("redo", "Redo", "Ctrl+Y");
                add("cut", "Cut", "Ctrl+X");
            }
            add("copy", "Copy", "Ctrl+C");
            if !self.ws.readonly {
                add("paste", "Paste", "Ctrl+V");
            }
            add("all", "Select all", "Ctrl+A");
            if !self.ws.readonly && !self.ws.partial {
                add("link", "Link note", "Ctrl+K");
                add("photo", "Insert photo", "Ctrl+Shift+I");
            }
            add(
                "source",
                if self.source {
                    "Live preview"
                } else {
                    "Markdown source"
                },
                "Ctrl+E",
            );
        } else if hit.is_empty()
            && (self.layout.tree.contains(x, y)
                || self.layout.tabs.contains(x, y)
                || self.layout.editor.contains(x, y))
        {
            if create {
                add("new", "New note", "Ctrl+N");
            }
            if !self.ws.paths.is_empty() {
                add("switch", "Quick switcher", "Ctrl+O");
            }
            add("projects", "Projects", "Ctrl+Shift+P");
            if self.local() && !self.ws.partial {
                add("trash", "View trash", "");
            }
        }
        if !items.is_empty() && self.ws.paths.contains(&path) {
            items.push(Entry {
                cmd: "copy-path",
                name: "Copy note path",
                hint: "",
            });
            if self.local() && create {
                items.push(Entry {
                    cmd: "rename",
                    name: "Rename or move",
                    hint: "",
                });
                items.push(Entry {
                    cmd: "remove",
                    name: "Move to trash",
                    hint: "",
                });
            }
        }
        if items.is_empty() {
            return;
        }
        let w = 232.;
        let h = 10. + items.len() as f32 * 30.;
        let bounds = Rect::new(
            x.min(self.w - w - 5.).max(5.),
            y.min(self.h - h - 5.).max(5.),
            w,
            h,
        );
        self.menu = Some(Menu {
            origin: (x, y),
            bounds,
            path,
            items,
            selected: None,
        });
    }
    pub(super) fn menu_key(&mut self, key: u32) {
        let Some(mut menu) = self.menu.take() else {
            return;
        };
        let count = menu.items.len();
        let i = menu.selected.unwrap_or(0);
        match key {
            27 => return,
            13 => return self.choose_menu(menu, i),
            38 => menu.selected = Some((i + count - 1) % count),
            40 | 9 => menu.selected = Some(menu.selected.map_or(0, |k| (k + 1) % count)),
            _ => {}
        }
        self.menu = Some(menu);
    }
    pub(super) fn choose_menu(&mut self, m: Menu, i: usize) {
        let p = &m.path;
        let cmd = m.items[i].cmd;
        match cmd {
            "dot" if self.can_create() && !self.ws.readonly && !self.ws.partial => {
                if !self.local() && !self.ws.shared {
                    match self.select("default") {
                        Err(e) => return self.error(e),
                        Ok(()) if !self.local() => return,
                        _ => self.graph_mode(false),
                    }
                }
                if self.flush() {
                    self.show(
                        Form::GraphNote(m.origin.0, m.origin.1),
                        "Create note here",
                        vec![
                            Item::Input(
                                "path".into(),
                                "Note name or folder/name".into(),
                                String::new(),
                                false,
                            ),
                            Item::Primary("create".into(), "Add to graph".into()),
                        ],
                    );
                }
            }
            "in-folder" if self.local() && self.flush() => self.show(
                Form::InFolder(p.clone()),
                "New note in folder",
                vec![
                    Item::Input(
                        "path".into(),
                        format!("Note name in {p}"),
                        String::new(),
                        false,
                    ),
                    Item::Primary("create".into(), "Create".into()),
                ],
            ),
            "beside" => {
                self.open(p);
                if self.mode == Mode::Note && self.active == *p {
                    self.graph_mode(true);
                }
            }
            "link-from" if !self.ws.readonly && !self.ws.partial => {
                self.focus = Focus::Graph;
                self.graph.start_link(p);
            }
            "stop-link" => self.graph.stop_link(),
            "fit" => self.graph.fit(),
            "resolve" => self.node(p.clone()),
            "copy-path" => platform::copy(p),
            "cut" | "copy" | "paste" | "all" | "undo" | "redo" => {
                let vk = match cmd {
                    "cut" => 88,
                    "copy" => 67,
                    "paste" => 86,
                    "all" => 65,
                    "undo" => 90,
                    _ => 89,
                };
                self.key(vk, true, false, false);
            }
            _ => self.action(cmd, p),
        }
    }
}
