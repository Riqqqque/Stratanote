use super::*;
use Icon::Command;
use Icon::*;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::new(x, y, w.max(0.), h.max(0.))
}
fn icon(c: &Canvas, i: Icon, r: Rect, size: f32, color: u32) {
    icons::paint(
        c,
        i,
        rect(r.x + (r.w - size) / 2., r.y + (r.h - size) / 2., size, size),
        color,
    )
}
fn text(c: &Canvas, r: Rect, s: &str, size: f32, weight: u16, color: u32) {
    c.clip(r);
    c.text(r.x, r.y + (r.h - size * 1.2) / 2., s, size, weight, color);
    c.pop()
}
fn hit(hits: &mut Vec<Hit>, r: Rect, cmd: &'static str, p: &str, hint: &'static str) {
    hits.push(Hit {
        rect: r,
        cmd,
        value: p.into(),
        hint,
    })
}
impl App {
    fn hot(&self, r: Rect) -> bool {
        self.menu.is_none()
            && self.dialog.is_none()
            && !self.settings
            && r.contains(self.mx, self.my)
    }
    fn button(
        &mut self,
        c: &Canvas,
        r: Rect,
        i: Icon,
        cmd: &'static str,
        hint: &'static str,
        on: bool,
    ) {
        let t = self.theme();
        let hot = self.hot(r);
        let visual = c.button(r, hot);
        if hot || on {
            c.round(visual, 6., if hot { t.hover } else { t.selected });
        }
        icon(
            c,
            i,
            visual,
            if r.w >= 31. { 18. } else { 16. },
            if on || hot { t.strong } else { t.dim },
        );
        hit(&mut self.hits, r, cmd, "", hint);
    }
    fn labeled_button(
        &mut self,
        c: &Canvas,
        r: Rect,
        i: Icon,
        cmd: &'static str,
        label: &'static str,
        hint: &'static str,
    ) {
        let t = self.theme();
        let hot = self.hot(r);
        let visual = c.button(r, hot);
        c.round(visual, 6., if hot { t.selected } else { t.hover });
        let width = c.measure(label, 12., 600).ceil() + 2.;
        let x = visual.x + (visual.w - width - 21.) * 0.5;
        icon(c, i, rect(x, visual.y, 16., visual.h), 16., t.accent);
        c.centered(
            rect(x + 21., visual.y, width, visual.h),
            label,
            12.,
            600,
            t.strong,
        );
        hit(&mut self.hits, r, cmd, "", hint);
    }
    fn rail(&mut self, c: &Canvas) {
        let t = self.theme();
        let h = self.h;
        c.fill(rect(0., 0., 44., h), t.side);
        c.fill(rect(43., 0., 1., h), t.line);
        let offset = if self.can_create() {
            self.button(
                c,
                rect(6., 49., 32., 32.),
                FilePlus2,
                "new",
                if self.ws.shared {
                    "New server note · Ctrl+N"
                } else {
                    "New note · Ctrl+N"
                },
                false,
            );
            35.
        } else {
            0.
        };
        for (y, i, cmd, hint, on) in [
            (5., PanelLeft, "sidebar", "Toggle sidebar · Ctrl+\\", false),
            (
                49. + offset,
                Command,
                "switch",
                "Quick switcher · Ctrl+O",
                false,
            ),
            (
                84. + offset,
                Search,
                "search",
                "Search · Ctrl+Shift+F",
                false,
            ),
            (
                119. + offset,
                Network,
                "graph",
                "Graph view · Ctrl+G",
                self.mode == Mode::Graph,
            ),
            (
                154. + offset,
                Columns2,
                "split",
                "Split graph · Ctrl+Shift+G",
                self.mode == Mode::Split,
            ),
            (
                if self.ws.shared { h - 72. } else { h - 107. },
                Users,
                "sharing",
                "Shared notes",
                false,
            ),
            (h - 37., Settings, "settings", "Settings · Ctrl+,", false),
        ] {
            self.button(c, rect(6., y, 32., 32.), i, cmd, hint, on)
        }
        if !self.ws.shared {
            self.button(
                c,
                rect(6., h - 72., 32., 32.),
                FolderOpen,
                "projects",
                "Projects · Ctrl+Shift+P",
                false,
            )
        }
        if self.updater.ready.is_some() {
            c.circle(32., h - 30., 4., t.accent)
        }
    }
    fn sidebar(&mut self, c: &Canvas, right: f32) {
        let t = self.theme();
        let h = self.h;
        let w = right - 45.;
        let tools = right - 63.;
        c.fill(rect(44., 0., w, h), t.side);
        c.fill(rect(44., 39., w, 1.), t.line);
        c.fill(rect(44., h - 42., w, 1.), t.line);
        self.button(
            c,
            rect(tools, 6., 28., 28.),
            Files,
            "files",
            "Files",
            !self.tree.search,
        );
        self.button(
            c,
            rect(tools + 29., 6., 28., 28.),
            Search,
            "search",
            "Search",
            self.tree.search,
        );
        let projects = rect(51., 6., (tools - 54.).min(95.), 28.);
        if projects.w >= 86. {
            self.labeled_button(
                c,
                projects,
                FolderOpen,
                "projects",
                "Projects",
                "Create or switch projects · Ctrl+Shift+P",
            );
        } else {
            let visual = c.button(projects, self.hot(projects));
            c.round(
                visual,
                6.,
                if self.hot(projects) {
                    t.selected
                } else {
                    t.hover
                },
            );
            c.centered(visual, "Projects", 12., 600, t.strong);
            hit(
                &mut self.hits,
                projects,
                "projects",
                "",
                "Create or switch projects · Ctrl+Shift+P",
            );
        }
        let mut y = 46.;
        let mut x = right - 6.;
        if !self.ws.root.is_empty() {
            for (i, cmd, hint) in [
                (ChevronsDownUp, "collapse", "Collapse or expand folders"),
                (ArrowUpDown, "sort", "Reverse sort"),
                (RefreshCw, "reload", "Reload from disk · F5"),
            ] {
                if cmd == "reload" && self.ws.shared {
                    continue;
                }
                x -= 27.;
                self.button(c, rect(x, y + 3., 27., 28.), i, cmd, hint, false);
            }
        }
        if self.can_create() {
            let hint = if self.ws.shared {
                "New server note · Ctrl+N"
            } else {
                "New note · Ctrl+N"
            };
            let width = x - 54.;
            if width >= 83. {
                self.labeled_button(
                    c,
                    rect(51., y + 3., width.min(96.), 28.),
                    Plus,
                    "new",
                    "New note",
                    hint,
                );
            } else {
                self.button(
                    c,
                    rect(51., y + 3., 28., 28.),
                    FilePlus2,
                    "new",
                    hint,
                    false,
                );
            }
        }
        y += 40.;
        if self.tree.search {
            let r = rect(52., y, w - 16., 30.);
            let focus = self.focus == Focus::Search;
            c.round(r, 6., t.input);
            c.border(r, 6., if focus { t.accent } else { t.line }, 1.);
            hit(&mut self.hits, r, "search", "", "");
            let q = &self.tree.query;
            let area = rect(61., y, w - 54., 30.);
            c.clip(area);
            let pos = 61. - (c.measure(q, 13., 400) - area.w + 2.).max(0.);
            if q.is_empty() {
                c.text(pos, y + 7., "Search notes…", 13., 400, t.dim)
            } else {
                c.text(pos, y + 7., q, 13., 400, t.ink)
            }
            if focus && self.caret_on {
                c.fill(rect(pos + c.measure(q, 13., 400), y + 6., 1., 18.), t.ink)
            }
            c.pop();
            if !q.is_empty() {
                self.button(
                    c,
                    rect(right - 38., y + 2., 26., 26.),
                    X,
                    "clear",
                    "Clear search",
                    false,
                )
            }
            y += 38.;
        }
        let area = rect(44., y, w, h - y - 43.);
        self.layout.tree = area;
        let total = self.tree.rows.len() as f32 * 32.;
        self.tree.scroll = self.tree.scroll.min((total - area.h).max(0.)).max(0.);
        c.clip(area);
        let start = (self.tree.scroll / 32.) as usize;
        let end = (start + 2 + (area.h / 32.) as usize).min(self.tree.rows.len());
        for n in start..end {
            let entry = &self.tree.rows[n];
            let p = &entry.path;
            let top = y + 32. * n as f32 - self.tree.scroll;
            let r = rect(52., top + 1., w - 16., 30.);
            let b = rect(r.x, r.y.max(y), r.w, (r.y + 30.).min(h - 43.) - r.y.max(y));
            let hot = self.hot(b);
            let selected = !entry.folder && p == &self.active;
            let visual = c.button(b, hot);
            if selected || hot {
                c.round(visual, 6., if selected { t.selected } else { t.hover });
            }
            hit(
                &mut self.hits,
                b,
                if entry.folder { "folder" } else { "open" },
                p,
                "",
            );
            let x = (76. + 15. * entry.depth as f32).min(right - 74.);
            if entry.folder {
                icon(
                    c,
                    if self.tree.collapsed.contains(p) {
                        ChevronRight
                    } else {
                        ChevronDown
                    },
                    rect(x - 18., visual.y, 14., visual.h),
                    13.,
                    t.dim,
                )
            }
            let options = hot && b.h >= 29. && !entry.folder && self.local();
            let label = if entry.folder {
                p.rsplit('/').next().unwrap()
            } else if self.tree.search {
                stem(p)
            } else {
                title(p)
            };
            c.left(
                rect(
                    x,
                    if b.h >= 29. { visual.y } else { top + 1. },
                    (if options { right - 39. } else { right - 15. }) - x,
                    if b.h >= 29. { visual.h } else { 30. },
                ),
                label,
                if entry.folder { 13. } else { 14. },
                if selected {
                    600
                } else if entry.folder {
                    500
                } else {
                    400
                },
                if selected {
                    t.strong
                } else if entry.folder {
                    t.sub
                } else {
                    t.ink
                },
            );
            if options {
                let r = rect(right - 36., top + 3., 25., 26.);
                icon(c, Ellipsis, c.button(r, self.hot(r)), 16., t.ink);
                hit(&mut self.hits, r, "options", p, "Note options")
            }
        }
        if self.tree.rows.is_empty() && !self.ws.root.is_empty() {
            c.text(
                61.,
                y + 9.,
                if self.ws.partial {
                    "Indexing notes…"
                } else if self.tree.search {
                    "No matches"
                } else {
                    "No notes yet"
                },
                13.,
                400,
                t.dim,
            )
        }
        if total > area.h && area.h > 0. {
            let size = (area.h * area.h / total).max(24.);
            let thumb = rect(
                right - 7.,
                y + (area.h - size) * self.tree.scroll / (total - area.h),
                5.,
                size,
            );
            c.round(thumb, 3., t.hover);
            self.layout.thumb = thumb;
            hit(&mut self.hits, thumb, "scroll", "", "")
        }
        c.pop();
        let vault = rect(50., h - 37., w - if self.local() { 45. } else { 10. }, 32.);
        let v = c.button(vault, self.hot(vault));
        if self.hot(vault) {
            c.round(v, 6., t.hover);
        }
        let label = if self.ws.root.is_empty() {
            "Open folder"
        } else if self.ws.shared {
            &self.ws.root
        } else {
            self.ws.root.rsplit(['\\', '/']).next().unwrap_or_default()
        };
        let left = v.x + 9.;
        let width = (v.w - 40.).max(0.);
        icon(
            c,
            if self.ws.shared { Users } else { FolderOpen },
            rect(left, v.y, 17., v.h),
            17.,
            t.strong,
        );
        c.left(rect(left + 24., v.y, width, v.h), label, 14., 600, t.strong);
        hit(
            &mut self.hits,
            vault,
            "projects",
            "",
            "Create or switch projects · Ctrl+Shift+P",
        );
        if self.local() {
            self.button(
                c,
                rect(right - 38., h - 36., 30., 30.),
                Trash2,
                "trash",
                "Trash",
                false,
            )
        }
        self.divider(c, right - 1., 0., h, "tree-grip");
    }
    fn divider(&mut self, c: &Canvas, x: f32, y: f32, h: f32, cmd: &'static str) {
        let r = rect(x - 2., y, 5., h);
        let t = self.theme();
        let on = self.hot(r);
        c.fill(
            rect(x, y, if on { 2. } else { 1. }, h),
            if on { t.accent } else { t.line },
        );
        hit(&mut self.hits, r, cmd, "", "")
    }
    fn header(&mut self, c: &Canvas, x: f32, w: f32) {
        let t = self.theme();
        let end = x + w;
        c.fill(rect(x, 0., w, 40.), t.side);
        c.fill(rect(x, 39., w, 1.), t.line);
        let reserve = if self.can_create() { 36. } else { 0. };
        let strip = rect(x + 6., 0., w - 47. - reserve, 40.);
        self.layout.tabs = strip;
        c.clip(strip);
        let total = self.tabs.len() + usize::from(self.mode == Mode::Graph);
        let width = if total == 0 {
            170.
        } else {
            (strip.w / total as f32).clamp(116., 170.)
        };
        self.tab_x = self
            .tab_x
            .clamp(0., (total as f32 * width - strip.w).max(0.));
        if self.show_tab {
            if let Some(i) = self.tabs.iter().position(|p| p == &self.active) {
                self.tab_x = self
                    .tab_x
                    .min(i as f32 * width)
                    .max((i + 1) as f32 * width - strip.w)
            }
            self.show_tab = false;
        }
        let mut left = strip.x - self.tab_x;
        for i in 0..total {
            let graph = i == self.tabs.len();
            let p = if graph { "" } else { &self.tabs[i] };
            let active = if self.mode == Mode::Graph {
                graph
            } else {
                p == self.active
            };
            let r = rect(left, 6., width, 34.);
            let end = left + width;
            if end > strip.x && left < strip.x + strip.w {
                let visible = rect(
                    left.max(strip.x),
                    r.y,
                    end.min(strip.x + strip.w) - left.max(strip.x),
                    r.h,
                );
                let over = self.hot(visible) && !self.hot(rect(end - 26., 12., 22., 22.));
                let anim = c.button(visible, over);
                let lift = anim.y + (anim.h - visible.h) * 0.5 - visible.y;
                if active || over {
                    let tab = if active { visible } else { anim };
                    c.round(tab, 8., if active { t.panel } else { t.hover });
                    c.fill(
                        rect(tab.x, 30., tab.w, 10.),
                        if active { t.panel } else { t.hover },
                    )
                }
                let color = if active { t.strong } else { t.dim };
                icon(
                    c,
                    if graph { Network } else { FileText },
                    rect(left + 6., 6. + lift, 18., 33.),
                    16.,
                    color,
                );
                c.left(
                    rect(left + 29., 6. + lift, width - 58., 34.),
                    if graph { "Graph view" } else { title(p) },
                    13.,
                    if active { 600 } else { 400 },
                    color,
                );
                let a = left.max(strip.x);
                let b = end.min(strip.x + strip.w);
                hit(
                    &mut self.hits,
                    rect(a, 6., b - a, 34.),
                    if graph { "graph" } else { "open" },
                    p,
                    "",
                );
                let cross = rect(end - 26., 12., 22., 22.);
                if cross.x < a || cross.x + cross.w > b {
                    left = end;
                    continue;
                }
                let over_cross = self.hot(cross);
                let cross = c.button(cross, over_cross);
                if over_cross {
                    c.round(cross, 5., t.selected)
                }
                icon(c, X, cross, 14., color);
                hit(
                    &mut self.hits,
                    rect(end - 26., 12., 22., 22.),
                    if graph { "graph" } else { "close-tab" },
                    p,
                    "Close tab",
                );
            }
            left = end;
        }
        c.pop();
        if self.can_create() {
            self.button(
                c,
                rect(left.min(strip.x + strip.w) + 5., 5., 29., 29.),
                Plus,
                "new",
                "New note · Ctrl+N",
                false,
            )
        }
        self.button(
            c,
            rect(end - 38., 5., 30., 30.),
            PanelRight,
            "back",
            "Backlinks · Ctrl+Alt+B",
            self.back,
        );
        if self.mode == Mode::Graph {
            return;
        }
        let end = if self.mode == Mode::Split {
            x + (w * self.ratio).round()
        } else {
            end
        };
        let w = end - x;
        let mut right = end - 10.;
        if !self.active.is_empty() {
            right -= 28.;
            self.button(
                c,
                rect(right, 45., 28., 28.),
                Columns2,
                "split",
                "Toggle graph split · Ctrl+Shift+G",
                false,
            );
            if w >= 192. {
                right -= 28.;
                self.button(
                    c,
                    rect(right, 45., 28., 28.),
                    if self.source { BookOpen } else { CodeXml },
                    "source",
                    "Toggle Markdown source · Ctrl+E",
                    false,
                );
                if self.local() {
                    right -= 28.;
                    self.button(
                        c,
                        rect(right, 45., 28., 28.),
                        PencilLine,
                        "rename-active",
                        "Rename or move · F2",
                        false,
                    )
                }
                let compact = w < 405.;
                if !self.ws.readonly {
                    for (i, cmd, label, hint, width) in [
                        (
                            ImagePlus,
                            "photo",
                            "Photo",
                            "Insert photo · Ctrl+Shift+I",
                            70.,
                        ),
                        (Link2, "link", "Link", "Link another note · Ctrl+K", 62.),
                    ] {
                        if compact {
                            right -= 28.;
                            self.button(c, rect(right, 45., 28., 28.), i, cmd, hint, false);
                        } else {
                            right -= width + 5.;
                            self.labeled_button(
                                c,
                                rect(right, 45., width, 28.),
                                i,
                                cmd,
                                label,
                                hint,
                            );
                        }
                    }
                }
                if (self.local() || self.ws.owner) && compact {
                    right -= 28.;
                    self.button(
                        c,
                        rect(right, 45., 28., 28.),
                        Users,
                        "share-note",
                        "Share this note",
                        false,
                    );
                } else if self.local() || self.ws.owner {
                    right -= 72.;
                    self.labeled_button(
                        c,
                        rect(right, 45., 67., 28.),
                        Users,
                        "share-note",
                        "Share",
                        "Share this note",
                    );
                }
            }
        }
        c.fill(rect(x, 79., w, 1.), t.line);
        let crumb = if self.active.is_empty() {
            "Stratanote".into()
        } else {
            stem(&self.active).replace('/', "   /   ")
        };
        let start = (x + 10. + (right - x - 18. - c.measure(&crumb, 13., 400)) / 2.).max(x + 8.);
        text(
            c,
            rect(start, 40., right - start - 5., 39.),
            &crumb,
            13.,
            400,
            t.sub,
        );
    }
    fn empty(&mut self, c: &Canvas, r: Rect) {
        let t = self.theme();
        let mid = r.x + r.w / 2.;
        let top = r.y + (r.h * 0.43 - 121.).max(8.).min((r.h - 293.).max(0.));
        icons::logo(c, rect(mid - 33., top, 66., 66.));
        c.text(
            mid - c.measure("Stratanote", 26., 700) / 2.,
            top + 80.,
            "Stratanote",
            26.,
            700,
            t.strong,
        );
        let mut y = top + 128.;
        if self.can_create() {
            let b = rect(mid - 89., y, 178., 36.);
            let v = c.button(b, self.hot(b));
            c.round(v, 7., t.fill);
            if self.hot(b) {
                c.border(v, 7., t.accent, 1.5);
            }
            let start =
                mid - (c.measure("New note", 14., 600) + c.measure("Ctrl+N", 12., 400) + 41.) * 0.5;
            icon(c, Plus, rect(start, v.y, 18., v.h), 18., 0xffffff);
            c.centered(
                rect(start + 24., v.y, c.measure("New note", 14., 600) + 2., v.h),
                "New note",
                14.,
                600,
                0xffffff,
            );
            c.centered(
                rect(
                    2. * mid - start - c.measure("Ctrl+N", 12., 400) - 2.,
                    v.y,
                    c.measure("Ctrl+N", 12., 400) + 2.,
                    v.h,
                ),
                "Ctrl+N",
                12.,
                400,
                0xffffff,
            );
            hit(&mut self.hits, b, "new", "", "");
            y += 44.;
        }
        for (i, label, cmd) in [
            (FolderOpen, "Open folder", "pick"),
            (BookOpen, "Open example vault", "example"),
            (Users, "Join shared notes", "sharing"),
            (Search, "Open note", "switch"),
        ] {
            if match cmd {
                "switch" => self.ws.paths.is_empty(),
                _ => !self.ws.root.is_empty(),
            } {
                continue;
            }
            let b = rect(mid - 89., y, 178., 34.);
            let v = c.button(b, self.hot(b));
            if self.hot(b) {
                c.round(v, 6., t.hover)
            }
            let width = c.measure(label, 14., 400) + 2.;
            let start = mid - (width + 24.) * 0.5;
            icon(c, i, rect(start, v.y, 17., v.h), 17., t.dim);
            c.centered(rect(start + 24., v.y, width, v.h), label, 14., 400, t.ink);
            hit(&mut self.hits, b, cmd, "", "");
            y += 40.;
        }
    }
    fn mentions(&mut self, c: &Canvas, x: f32) {
        let t = self.theme();
        let w = self.w - x;
        let area = rect(x, 40., w, self.h - 40.);
        let paths = self.ws.index.backlinks(&self.active);
        self.layout.back = area;
        c.fill(rect(x, 0., w, self.h), t.side);
        c.fill(rect(x, 39., w, 1.), t.line);
        icon(c, Link2, rect(x + 8., 0., 20., 40.), 16., t.sub);
        text(
            c,
            rect(x + 33., 0., w - 91., 40.),
            "Linked mentions",
            13.,
            600,
            t.sub,
        );
        c.text(self.w - 55., 12., &paths.len().to_string(), 13., 400, t.sub);
        self.button(
            c,
            rect(self.w - 38., 5., 28., 28.),
            X,
            "back",
            "Close backlinks",
            false,
        );
        c.clip(area);
        let mut y = 40. - self.back_y;
        for p in paths {
            let top = y;
            let mut runs = Vec::new();
            let mut pos = 0.;
            y += 38.;
            if let Some((a, b, d)) = self.ws.index.mention(&p, &self.active) {
                let body = format!("{a}{b}{d}");
                let mut index = 0;
                for word in body.split_inclusive(char::is_whitespace) {
                    if pos > 0. && pos + c.measure(word.trim_end(), 13., 400) > w - 32. {
                        pos = 0.;
                        y += 19.5
                    }
                    let mut rest = word;
                    while !rest.is_empty() {
                        let mark = index >= a.len() && index < a.len() + b.len();
                        let n = if index < a.len() {
                            a.len() - index
                        } else if mark {
                            a.len() + b.len() - index
                        } else {
                            rest.len()
                        };
                        let (chunk, next) = rest.split_at(n.min(rest.len()));
                        let width = c.measure(chunk, 13., 400);
                        runs.push((pos, y, chunk.to_string(), mark, width));
                        pos += width;
                        index += chunk.len();
                        rest = next;
                    }
                }
            }
            y += 31.;
            if y <= 40. {
                continue;
            }
            if top < self.h {
                let b = rect(
                    x + 2.,
                    top.max(40.) + 1.,
                    w - 4.,
                    y.min(self.h) - top.max(40.) - 2.,
                );
                let visual = c.button(b, self.hot(b));
                let lift = visual.y + (visual.h - b.h) * 0.5 - b.y;
                if self.hot(b) {
                    c.round(visual, 6., t.hover)
                }
                hit(&mut self.hits, b, "open", &p, "");
                text(
                    c,
                    rect(x + 16., top + 10. + lift, w - 32., 22.),
                    title(&p),
                    14.,
                    600,
                    t.strong,
                );
                for (dx, ty, s, mark, width) in runs {
                    let ty = ty + lift;
                    if mark {
                        c.round(rect(x + 16. + dx, ty, width, 16.), 2., t.selected)
                    }
                    c.text(
                        x + 16. + dx,
                        ty,
                        &s,
                        13.,
                        400,
                        if mark { t.accent } else { t.sub },
                    )
                }
                c.fill(rect(x, y - 1., w, 1.), t.line)
            }
        }
        if y == 40. - self.back_y {
            c.text(x + 16., 57., "No linked mentions", 13., 400, t.dim)
        }
        self.back_max = (y + self.back_y - self.h).max(0.);
        c.pop();
        self.divider(c, x, 0., self.h, "back-grip");
    }
    fn status(&self, c: &Canvas, r: Rect) {
        let t = self.theme();
        let mut parts = Vec::new();
        if let Some(n) = self.ws.progress() {
            parts.push(format!("Indexing {n} / {}", self.count()))
        } else if self.ws.partial {
            parts.push("Index incomplete · F5 to retry".into())
        }
        if !self.notice.is_empty() {
            parts.push(self.notice.clone())
        }
        if self.local() {
            parts.push(
                if self.ws.dirty.is_empty() {
                    "Saved locally"
                } else if self.save_due.is_some() {
                    "Saving…"
                } else {
                    "Unsaved draft"
                }
                .into(),
            )
        }
        if self.local() {
            if let Some(last) = self.prefs.backups.get(&self.ws.root) {
                parts.push(last.clone())
            }
        }
        for k in [Service::Sync, Service::Sharing] {
            if k == Service::Sharing && !self.ws.shared {
                continue;
            }
            if let Some(w) = self.workers.get(&k) {
                if !w.status.is_empty() {
                    parts.push(w.status.clone())
                }
            }
        }
        if self.ws.readonly {
            parts.push("Read only".into())
        }
        if self.active.is_empty() || self.mode == Mode::Graph {
            let count = self.count();
            parts.push(format!("{count} note{}", if count == 1 { "" } else { "s" }))
        } else {
            parts.push(format!("{} words", self.words))
        }
        let s = parts.join("     ");
        let right_x = r.x + r.w - 14. - c.measure(&s, 12., 400);
        c.clip(r);
        if self.mode != Mode::Note && !self.ws.partial {
            let left = self.layout.graph.x + 14.;
            let space = right_x - left - 18.;
            if space > 36. {
                self.graph.draw_status(c, t, rect(left, r.y, space, r.h));
            }
        }
        c.text(right_x, r.y + 5., &s, 12., 400, t.dim);
        c.pop()
    }
    pub fn draw(&mut self, c: &Canvas) {
        let t = self.theme();
        c.animations(!self.prefs.reduce_motion);
        self.hits.clear();
        self.layout = Layout::default();
        self.rail(c);
        let side = if self.collapsed {
            0.
        } else if self.side_width == 0. {
            (self.w * 0.165).clamp(180., 260.)
        } else {
            self.side_width.min((self.w * 0.4).min(410.))
        };
        let x = if self.collapsed { 44. } else { 45. + side };
        let back = if !self.back {
            0.
        } else if self.back_width == 0. {
            (self.w * 0.17).clamp(210., 290.)
        } else {
            self.back_width.min(self.w * 0.35)
        };
        // Keep room for the welcome actions and note toolbar when both
        // side panes are expanded on a narrow window.
        let back = back.min((self.w - x - 200.).max(0.));
        let w = self.w - x - back;
        let h = self.h - 105.;
        if side > 0. {
            self.sidebar(c, x)
        }
        self.header(c, x, w);
        let split = if self.mode == Mode::Split {
            (w * self.ratio).round()
        } else if self.mode == Mode::Graph {
            0.
        } else {
            w
        };
        let editor = rect(x, 80., split, h);
        let focused = self.dialog.is_none() && !self.settings && self.focused;
        if editor.w > 0. {
            if let Some(e) = self.editors.get_mut(&self.active) {
                self.layout.editor = editor;
                e.photo_context(
                    if self.ws.shared { "" } else { &self.ws.root },
                    &self.active,
                );
                e.draw(
                    c,
                    editor,
                    t,
                    title(&self.active),
                    self.source,
                    focused && self.focus == Focus::Editor,
                    self.caret_on,
                    self.ws.readonly,
                    &self.ws.paths,
                )
            } else {
                self.empty(c, editor)
            }
        }
        if self.mode != Mode::Note {
            let offset = if self.mode == Mode::Split { 1. } else { 0. };
            let g = rect(x + split + offset, 40., w - split - offset, h + 40.);
            if self.ws.partial {
                c.text(g.x + 20., g.y + 24., "Indexing links…", 14., 400, t.dim);
            } else {
                self.layout.graph = g;
                self.graph.permissions(
                    self.can_create() && !self.ws.readonly,
                    !self.ws.readonly && self.ws.paths.len() > 1,
                );
                let full = self.mode == Mode::Graph;
                let title = full && g.w >= 680.;
                let toggle = full && !self.active.is_empty() && g.w >= 170.;
                self.graph
                    .header(if title { 112. } else { 0. }, if toggle { 48. } else { 0. });
                self.graph
                    .draw(c, g, t, focused && self.focus == Focus::Graph);
                if title {
                    c.centered(rect(g.x, 40., 110., 40.), "Graph view", 13., 600, t.strong);
                    c.fill(rect(g.x + 110., 50., 1., 20.), t.line);
                }
                if toggle {
                    c.fill(rect(g.x + g.w - 48., 50., 1., 20.), t.line);
                    self.button(
                        c,
                        rect(g.x + g.w - 38., 46., 28., 28.),
                        Columns2,
                        "split",
                        "Toggle graph split · Ctrl+Shift+G",
                        false,
                    );
                }
            }
            if offset > 0. {
                self.divider(c, x + split, 40., h + 40., "split-grip")
            }
        }
        self.status(c, rect(x, self.h - 25., w, 25.));
        if self.back && self.ws.partial {
            c.text(
                self.w - back + 12.,
                18.,
                "Indexing mentions…",
                14.,
                400,
                t.dim,
            )
        } else if self.back {
            self.mentions(c, self.w - back)
        }
        if self.settings {
            self.setting_hits = crate::settings::draw(
                c,
                t,
                self.w,
                self.h,
                self.mx,
                self.my,
                self.expanded,
                self.prefs.auto,
                updates::configured(),
                &self.updater.message,
                self.updater.ready.is_some(),
                self.local(),
                !self.prefs.reduce_motion,
            );
        } else if let Some(d) = &mut self.dialog {
            d.draw(
                c,
                t,
                self.w,
                self.h,
                self.mx,
                self.my,
                self.caret_on && self.focused,
            )
        } else if let Some(menu) = &self.menu {
            menu.draw(c, t);
        } else if self.hover.is_none() && self.drag == Drag::None && self.mx >= 0. {
            if let Some(label) = self.hint() {
                let w = c.measure(label, 12., 500) + 18.;
                let x = (self.mx + 14.).min(self.w - w - 4.);
                let y = if self.my + 48. >= self.h {
                    self.my - 34.
                } else {
                    self.my + 18.
                };
                c.round(rect(x, y, w, 26.), 5., t.panel);
                c.border(rect(x, y, w, 26.), 5., t.line, 1.);
                c.text(x + 9., y + 6., label, 12., 500, t.strong)
            }
        }
    }
    fn hint(&self) -> Option<&str> {
        if let Some(b) = self.hit() {
            if !b.hint.is_empty() {
                return Some(b.hint);
            }
            if !b.value.is_empty() {
                return Some(&b.value);
            }
        }
        if self.layout.graph.contains(self.mx, self.my) {
            self.graph.hint(self.mx, self.my)
        } else {
            None
        }
    }
    pub(super) fn hit(&self) -> Option<&Hit> {
        self.hits
            .iter()
            .rev()
            .find(|h| h.rect.contains(self.mx, self.my))
    }
    fn setting(&self) -> Option<&'static str> {
        self.setting_hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains(self.mx, self.my))
            .map(|(_, s)| *s)
    }
    pub fn cursor(&self) -> Cursor {
        let (x, y) = (self.mx, self.my);
        if let Some(menu) = &self.menu {
            return if menu.at(x, y).is_some() {
                Cursor::Hand
            } else {
                Cursor::Arrow
            };
        }
        if let Some(d) = &self.dialog {
            return if d.hand(x, y) {
                Cursor::Hand
            } else {
                Cursor::Arrow
            };
        }
        if self.settings {
            return if self.setting().is_some() {
                Cursor::Hand
            } else {
                Cursor::Arrow
            };
        }
        if matches!(self.drag, Drag::Tree | Drag::Split | Drag::Back) {
            return Cursor::Resize;
        }
        if let Some(h) = self.hit() {
            return if h.cmd.ends_with("-grip") {
                Cursor::Resize
            } else {
                Cursor::Hand
            };
        }
        if self.layout.editor.contains(x, y) {
            return if self
                .editors
                .get(&self.active)
                .is_some_and(|e| e.cursor_hand(x, y))
            {
                Cursor::Hand
            } else {
                Cursor::Text
            };
        }
        if self.layout.graph.contains(x, y) && self.graph.cursor_hand(x, y) {
            return Cursor::Hand;
        }
        Cursor::Arrow
    }
    pub fn down(&mut self, x: f32, y: f32, shift: bool, double: bool, right: bool) {
        self.mx = x;
        self.my = y;
        self.reset_caret();
        self.hover = Some(Instant::now());
        self.cancel_drag();
        if right {
            self.menu = None;
            if self.dialog.is_none() && !self.settings {
                self.context_menu(x, y);
            }
            return;
        }
        if let Some(menu) = self.menu.take() {
            if let Some(i) = menu.at(x, y) {
                self.choose_menu(menu, i);
            }
            return;
        }
        if let Some(d) = &mut self.dialog {
            if let Some(id) = d.down(x, y) {
                self.submit(&id)
            }
            return;
        }
        if self.settings {
            if let Some(cmd) = self.setting() {
                self.action(cmd, "")
            } else {
                self.expanded = false
            }
            return;
        }
        if let Some(b) = self.hit() {
            let cmd = b.cmd;
            let p = b.value.clone();
            match cmd {
                "tree-grip" => self.drag = Drag::Tree,
                "split-grip" => self.drag = Drag::Split,
                "back-grip" => self.drag = Drag::Back,
                "scroll" => {
                    self.drag = Drag::Scroll;
                    self.grip = y - self.layout.thumb.y
                }
                "rename-active" => self.action("rename", &self.active.clone()),
                _ => self.action(cmd, &p),
            }
            return;
        }
        if self.layout.editor.contains(x, y) {
            self.focus = Focus::Editor;
            self.graph.blur();
            self.drag = Drag::Editor;
            if let Some(e) = self.editors.get_mut(&self.active) {
                let action = e.down(x, y, shift, double, self.ws.readonly);
                self.editor_action(action)
            }
        } else if self.layout.graph.contains(x, y) {
            self.focus = Focus::Graph;
            self.drag = Drag::Graph;
            self.graph.press(x, y, double)
        }
    }
    pub fn motion(&mut self, x: f32, y: f32, pressed: bool) -> bool {
        let old = self.hit().map(|b| b.rect);
        let was = self.hover.is_none() && self.hint().is_some();
        self.mx = x;
        self.my = y;
        self.hover = Some(Instant::now());
        if let Some(m) = &mut self.menu {
            m.selected = m.at(x, y);
            return true;
        }
        if let Some(d) = &mut self.dialog {
            if pressed {
                d.drag(x, y)
            }
            return true;
        }
        if self.settings {
            return true;
        }
        if pressed {
            match self.drag {
                Drag::Tree => self.side_width = (x - 44.).clamp(145., 410.),
                Drag::Back => self.back_width = (self.w - x).clamp(200., 420.),
                Drag::Split => {
                    let e = self.layout.editor;
                    self.ratio = ((x - e.x) / (e.w + self.layout.graph.w + 1.)).clamp(0.25, 0.75)
                }
                Drag::Editor => {
                    if let Some(e) = self.editors.get_mut(&self.active) {
                        e.drag(x, y)
                    }
                }
                Drag::Scroll => {
                    let area = self.layout.tree;
                    self.tree.scroll = (y - area.y - self.grip)
                        / (area.h - self.layout.thumb.h).max(1.)
                        * (self.tree.rows.len() as f32 * 32. - area.h)
                }
                _ => (),
            }
        }
        let graph = self.mode != Mode::Note && self.graph.mouse_move(x, y);
        if let Some(e) = self.editors.get_mut(&self.active) {
            e.hover(x, y)
        }
        was || pressed
            || graph
            || old.is_some()
            || self.hit().is_some()
            || self.layout.editor.contains(x, y)
    }
    pub fn cancel_drag(&mut self) {
        if self.drag == Drag::Editor {
            if let Some(e) = self.editors.get_mut(&self.active) {
                e.cancel_drag()
            }
        }
        if self.drag == Drag::Graph {
            self.graph.blur()
        }
        self.drag = Drag::None;
    }
    pub fn up(&mut self, x: f32, y: f32) {
        match self.drag {
            Drag::Editor => {
                if let Some(e) = self.editors.get_mut(&self.active) {
                    let action = e.up(x, y, self.ws.readonly);
                    self.editor_action(action)
                }
            }
            Drag::Graph => {
                if let Some(p) = self.graph.up(x, y) {
                    self.graph_action(p)
                }
            }
            _ => (),
        }
        self.drag = Drag::None
    }
    pub fn wheel(&mut self, x: f32, y: f32, delta: f32) {
        if self.settings {
            return;
        }
        if self.menu.take().is_some() {
            return;
        }
        let dy = -delta * 0.75;
        if let Some(d) = &mut self.dialog {
            d.scroll(dy)
        } else if self.layout.tree.contains(x, y) {
            self.tree.scroll += dy
        } else if self.layout.editor.contains(x, y) {
            if let Some(e) = self.editors.get_mut(&self.active) {
                e.scroll(dy)
            }
        } else if self.layout.graph.contains(x, y) {
            self.graph.wheel(x, y, delta)
        } else if self.layout.tabs.contains(x, y) {
            self.tab_x += dy
        } else if self.layout.back.contains(x, y) {
            self.back_y = (self.back_y + dy).clamp(0., self.back_max)
        }
    }
}
