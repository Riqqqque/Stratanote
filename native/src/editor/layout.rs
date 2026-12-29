//! Layout uses the same shaped clusters for wrapping, painting and hit testing.
use super::{markdown::*, *};

// Theme changes, hover and caret blinks can reuse geometry and skip the
// document walk. Content edits always invalidate this key in Editor::apply.
#[derive(PartialEq)]
pub(super) struct Frame {
    pane: Rect,
    source: bool,
    focused: bool,
    scroll: f32,
    selection: Selection,
}

impl Editor {
    fn arrange(
        &mut self,
        c: &Canvas,
        r: Rect,
        title: &str,
        focused: bool,
        source: bool,
        width: f32,
        x: f32,
    ) -> f32 {
        if self.column != width || self.title_text != title {
            self.title_text.clear();
            self.title_text.push_str(title);
            self.title_rows.clear();
            if c.measure(title, 20., 600) > width {
                let mut m = Markup::default();
                m.heading = 1;
                m.runs.push((0..title.len(), Style::default()));
                let mut glyphs = clusters(c, &m, title, false);
                self.title_rows.extend(
                    wrap(&mut glyphs, title, width)
                        .into_iter()
                        .map(|row| row.bytes),
                );
            } else {
                self.title_rows.push(0..title.len());
            }
        }
        if self.column != width || self.source != source {
            for line in &mut self.lines {
                line.layout = None;
                line.height = 0.
            }
            self.source = source;
            self.column = width;
        }
        let title_visible = !title.is_empty()
            && !self
                .doc
                .strip_prefix('#')
                .is_some_and(|s| s.starts_with(char::is_whitespace));
        let mut y = r.y + 16. - self.scroll;
        self.title = if title_visible {
            Rect::new(x, y, width, 26. * self.title_rows.len() as f32)
        } else {
            Rect::default()
        };
        if title_visible {
            y += self.title.h + 17.
        }
        let span = self.selection.range();
        let selected = self.index(span.start)..=self.index(span.end);
        let cursor = self.index(self.selection.cursor);
        self.rows.clear();
        self.caret = Rect::default();
        for i in 0..self.lines.len() {
            let start = self.lines[i].start;
            let end = self.line_end(i);
            let length = end - start;
            let h = self.lines[i].height;
            let photo = self.photo_range(i).is_some();
            let estimate = if h > 0. {
                h
            } else if photo {
                if source {
                    46.
                } else {
                    280.
                }
            } else if length == 0 && !source {
                10.4
            } else {
                let rows = (length as f32 * 7.0 / width).ceil().max(1.);
                rows * normal_height(source)
            };
            let visible = y + estimate >= r.y - 100. && y < r.y + r.h + 100.;
            if !visible && !(self.reveal && i == cursor) {
                // Retain measured height, release glyph arrays when scrolled away.
                self.lines[i].layout = None;
                y += estimate;
                continue;
            }
            let edit = focused && selected.contains(&i) && !photo;
            if self.lines[i].layout.as_ref().is_none_or(|l| l.edit != edit) {
                let text = &self.doc[start..end];
                let setext_level = if !text.is_empty() && i + 1 < self.lines.len() {
                    setext(self.line(i + 1))
                } else {
                    0
                };
                let underline = i > 0
                    && setext(text) > 0
                    && !self.line(i - 1).is_empty()
                    && self.lines[i - 1].flow == Flow::Prose;
                let shape = if photo {
                    Layout::photo(&self.photo_root, text, width, source)
                } else {
                    Layout::new(
                        c,
                        text,
                        self.lines[i].flow,
                        source,
                        edit,
                        width,
                        setext_level,
                        underline,
                    )
                };
                self.lines[i].height = shape.height();
                self.lines[i].layout = Some(Box::new(shape));
            }
            let layout = self.lines[i].layout.as_ref().unwrap();
            let line_top = y + layout.pad;
            let row_height = layout.row_height;
            let left = x + layout.inset;
            if cursor == i {
                let pos = self.selection.cursor - start;
                let row = layout.row_at(pos);
                let row_y = line_top + row as f32 * row_height;
                let height = (row_height - 2.).clamp(12., 24.);
                self.caret = Rect::new(
                    left + layout.x_at(row, pos),
                    row_y + (row_height - height) * 0.5,
                    1.2,
                    height,
                );
            }
            // Keep an extra row at both edges so Up/Down still work when
            // the visible boundary falls inside a wrapped paragraph.
            let first =
                (((r.y - line_top) / row_height).floor().max(0.) as usize).saturating_sub(1);
            let last = ((((r.y + r.h - line_top) / row_height).ceil().max(0.) as usize) + 1)
                .min(layout.rows.len());
            for row in first..last {
                self.rows.push(ScreenRow {
                    line: i,
                    row,
                    rect: Rect::new(
                        left,
                        line_top + row as f32 * row_height,
                        width - layout.inset,
                        row_height,
                    ),
                })
            }
            y += layout.height();
        }
        // Match the bottom breathing room of the Markdown paper.
        (y + self.scroll - r.y + (r.h + 104.) * 0.35 - r.h).max(0.)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        c: &Canvas,
        r: Rect,
        t: Theme,
        title: &str,
        source: bool,
        focused: bool,
        caret_visible: bool,
        readonly: bool,
        paths: &[String],
    ) {
        self.ensure_loaded();
        self.readonly = readonly;
        if self.pane != r || self.source != source || readonly {
            self.photo_drag = None;
        }
        self.pane = r;
        if r.w < 1. || r.h < 1. {
            return;
        }
        let frame = Frame {
            pane: r,
            focused: focused && !readonly,
            source,
            scroll: self.scroll,
            selection: self.selection,
        };
        if self.reveal || self.title_text != title || self.frame.as_ref() != Some(&frame) {
            let mut gutter = if self.extent > 0. { 8. } else { 0. };
            for _ in 0..4 {
                let width = (r.w - gutter - 60.).clamp(1., 730.);
                let x = r.x + (r.w - gutter - width) * 0.5;
                self.column_left = x;
                self.extent = self.arrange(c, r, title, focused && !readonly, source, width, x);
                let desired_gutter = if self.extent > 0. { 8. } else { 0. };
                if gutter != desired_gutter {
                    gutter = desired_gutter;
                    continue;
                }
                let mut target = self.scroll;
                if self.reveal && self.caret.h > 0. {
                    if self.caret.y < r.y + 2. {
                        target -= r.y + 12. - self.caret.y
                    } else if self.caret.y + self.caret.h > r.y + r.h - 2. {
                        target += self.caret.y + self.caret.h - (r.y + r.h) + 12.
                    }
                }
                target = target.clamp(0., self.extent);
                if (self.scroll - target).abs() < 0.1 {
                    break;
                }
                self.scroll = target;
            }
            self.reveal = false;
            self.frame = Some(Frame {
                scroll: self.scroll,
                ..frame
            });
        }
        c.clip(r);
        if self.title.w > 0. {
            c.clip(self.title);
            for (n, bytes) in self.title_rows.iter().enumerate() {
                c.text(
                    self.title.x,
                    self.title.y + 1. + 26. * n as f32,
                    &title[bytes.clone()],
                    20.,
                    600,
                    t.strong,
                );
            }
            c.pop();
        }
        let selection = self.selection.range();
        for row in &self.rows {
            let line = &self.lines[row.line];
            let sel = selection.start.saturating_sub(line.start)
                ..selection.end.saturating_sub(line.start);
            let shape = line.layout.as_ref().unwrap();
            shape.paint(
                c,
                row.row,
                row.rect,
                self.line(row.line),
                t,
                sel,
                self.hover,
            );
        }
        if self.doc.is_empty() && !readonly {
            c.styled(
                self.caret.x,
                self.caret.y + 1.6,
                "Start writing, or type [[ to link a note…",
                if source { 13. } else { 14. },
                400,
                t.dim,
                false,
                source,
            )
        }
        if focused && caret_visible && !readonly && selection.is_empty() && self.caret.h > 0. {
            c.fill(self.caret, t.strong);
        }
        self.thumb = Rect::default();
        if self.extent > 0. {
            let track = (r.h - 8.).max(1.);
            let h = (track * r.h / (self.extent + r.h)).max(24.).min(track);
            let y = r.y + 4. + (track - h) * self.scroll / self.extent;
            self.thumb = Rect::new(r.x + r.w - 8., y, 8., h);
            c.round(
                Rect::new(self.thumb.x + 1.5, y, 5., h),
                2.,
                blend(t.bg, t.dim, 0.45),
            )
        }
        if self.suggesting && focused && !readonly {
            if self.menu.from == 0 || self.menu.path_count != paths.len() {
                if let Some(from) = self.completion() {
                    self.menu
                        .prepare(from, &self.doc[from..self.selection.cursor], paths);
                } else {
                    self.menu.clear();
                    self.suggesting = false;
                }
            }
        } else {
            self.menu.clear();
            self.suggesting = false;
        }
        if !self.menu.options.is_empty()
            && self.caret.h > 0.
            && self.caret.y >= r.y
            && self.caret.y < r.y + r.h
        {
            self.paint_menu(c, t)
        } else {
            self.menu.rect = Rect::default()
        }
        self.paint_photo_drag(c, t);
        c.pop()
    }
    fn paint_menu(&mut self, c: &Canvas, t: Theme) {
        let menu = &mut self.menu;
        let r = self.pane;
        let count = menu
            .options
            .len()
            .min(8)
            .min(((r.h * 0.5 - 8.) / 27.).max(1.) as usize);
        menu.first = menu
            .first
            .min(menu.selected)
            .max((menu.selected + 1).saturating_sub(count));
        let items = &menu.options[menu.first..menu.first + count];
        let w = items
            .iter()
            .map(|s| c.measure(s, 14., 400) + 30.)
            .fold(160., f32::max)
            .min(420.)
            .min((r.w - 8.).max(1.));
        let h = 8. + 27. * count as f32;
        let x = self.caret.x.min(r.x + r.w - w - 4.).max(r.x + 4.);
        let y = if self.caret.y + self.caret.h + h + 4. < r.y + r.h {
            self.caret.y + self.caret.h + 3.
        } else {
            self.caret.y - h - 3.
        };
        let bounds = Rect::new(x, y, w, h);
        menu.rect = bounds;
        c.round(bounds, 7., t.panel);
        c.border(bounds, 7., t.line, 1.);
        c.clip(bounds);
        for (i, name) in items.iter().enumerate() {
            let r = Rect::new(x + 4., y + 4. + 27. * i as f32, w - 8., 27.);
            let hot = self.hover.is_some_and(|(x, y)| r.contains(x, y));
            let r = c.button(r, hot);
            let selected = menu.selected == menu.first + i;
            if selected {
                c.round(r, 4., t.selected)
            } else if hot {
                c.round(r, 4., t.hover)
            }
            let label_x = r.x + 9.;
            let top = r.y + (r.h - 16.8) * 0.5;
            let query = &menu.query;
            let matched = if query.is_empty() || !query.is_ascii() {
                None
            } else {
                name.to_ascii_lowercase().find(&query.to_ascii_lowercase())
            };
            let color = if selected { t.strong } else { t.ink };
            if let Some(at) = matched {
                let end = at + query.len();
                let dx = label_x + c.measure(&name[..at], 14., 400);
                let after = dx + c.measure(&name[at..end], 14., 600);
                c.text(label_x, top, &name[..at], 14., 400, color);
                c.text(dx, top, &name[at..end], 14., 600, t.accent);
                c.text(after, top, &name[end..], 14., 400, color)
            } else {
                c.text(label_x, top, name, 14., 400, color)
            }
        }
        c.pop()
    }
}

pub(super) struct ScreenRow {
    pub line: usize,
    pub row: usize,
    pub rect: Rect,
}

#[derive(Clone, Copy)]
struct Font {
    size: f32,
    weight: u16,
    mono: bool,
    italic: bool,
}
struct Cluster {
    bytes: Range<usize>,
    x: f32,
    width: f32,
    style: Style,
    break_after: bool,
}
struct Row {
    clusters: Range<usize>,
    bytes: Range<usize>,
    width: f32,
}

pub(super) struct Layout {
    pub(super) photo: Option<std::sync::Arc<photos::Preview>>,
    photo_line: bool,
    markup: Markup,
    source: bool,
    edit: bool,
    inset: f32,
    pad: f32,
    row_height: f32,
    clusters: Vec<Cluster>,
    rows: Vec<Row>,
}

fn blend(a: u32, b: u32, t: f32) -> u32 {
    let channel = |i: u32| {
        let x = ((a >> i) & 255) as f32;
        let y = ((b >> i) & 255) as f32;
        (((1. - t) * x + t * y).round() as u32) << i
    };
    channel(16) | channel(8) | channel(0)
}
fn font(m: &Markup, s: Style, source: bool) -> Font {
    if source {
        return Font {
            size: 13.,
            weight: 400,
            mono: true,
            italic: false,
        };
    }
    let mono = m.block || s.has(INLINE_CODE);
    let size = match m.heading {
        1 => 20.,
        2 => 18.,
        3 => 16.,
        _ => 14.,
    };
    let weight = if s.has(STRONG) {
        700
    } else if m.heading > 0 {
        600
    } else {
        400
    };
    Font {
        size: if mono { size * 0.92 } else { size },
        weight,
        mono,
        italic: s.has(ITALIC),
    }
}
fn normal_height(source: bool) -> f32 {
    if source {
        13. * 1.625
    } else {
        14. * 1.625
    }
}

/// Render geometry and caret hit testing use the same DirectWrite clusters.
fn clusters(c: &Canvas, m: &Markup, s: &str, source: bool) -> Vec<Cluster> {
    let mut result = Vec::new();
    for (range, style) in &m.runs {
        let part = &s[range.clone()];
        let f = font(m, *style, source);
        let mut push = |start: usize, end: usize, width: f32| {
            let ch = part[start..end].chars().last().unwrap_or(' ');
            let break_after = ch.is_whitespace()
                || matches!(ch,'-'|'/'|'\u{2010}'|'\u{200b}'|'\u{2e80}'..='\u{9fff}'|'\u{ac00}'..='\u{d7af}');
            result.push(Cluster {
                bytes: range.start + start..range.start + end,
                x: 0.,
                width,
                style: *style,
                break_after,
            });
        };
        if style.has(TASK | BULLET) {
            push(0, part.len(), if style.has(TASK) { 15.96 } else { 15.4 });
            continue;
        }
        let advances = c.advances(part, f.size, f.weight, f.italic, f.mono);
        if advances.is_empty() {
            for (i, g) in part.grapheme_indices(true) {
                push(
                    i,
                    i + g.len(),
                    c.width(g, f.size, f.weight, f.italic, f.mono).max(1.),
                )
            }
        } else {
            // Split ligature width at legal grapheme boundaries only.
            let mut groups = part
                .grapheme_indices(true)
                .map(|(i, g)| i + g.len())
                .peekable();
            let mut start = 0;
            let mut last_x = 0.;
            let mut previous = 0;
            let mut x = 0.;
            for (at, advance) in advances {
                if at <= previous || at > part.len() {
                    continue;
                }
                while let Some(&stop) = groups.peek() {
                    if stop > at {
                        break;
                    }
                    groups.next();
                    let fraction = (stop - previous) as f32 / (at - previous) as f32;
                    let edge = x + (advance - x) * fraction;
                    if stop > start {
                        push(start, stop, (edge - last_x).max(0.));
                        start = stop;
                        last_x = edge
                    }
                }
                previous = at;
                x = advance;
            }
            if start < part.len() {
                push(start, part.len(), (x - last_x).max(1.))
            }
        }
    }
    result
}

fn wrap(cells: &mut [Cluster], s: &str, width: f32) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut from = 0;
    let mut byte = 0;
    while from < cells.len() {
        let mut to = from;
        let mut line_width = 0.;
        let mut last_break = from;
        while to < cells.len() {
            let cell = &cells[to];
            let whitespace = s[cell.bytes.clone()].chars().all(char::is_whitespace);
            if to > from && !whitespace && line_width + cell.width > width + 0.01 {
                if last_break > from {
                    to = last_break
                }
                break;
            }
            line_width += cell.width;
            to += 1;
            if cell.break_after {
                last_break = to
            }
        }
        let mut x = 0.;
        for g in &mut cells[from..to] {
            g.x = x;
            x += g.width
        }
        let end = if to == cells.len() {
            s.len()
        } else {
            cells[to].bytes.start
        };
        rows.push(Row {
            clusters: from..to,
            bytes: byte..end,
            width: x,
        });
        byte = end;
        from = to;
    }
    if rows.is_empty() {
        rows.push(Row {
            clusters: 0..0,
            bytes: 0..s.len(),
            width: 0.,
        })
    }
    rows
}

impl Layout {
    fn photo(root: &str, text: &str, width: f32, source: bool) -> Self {
        let photo = if source {
            None
        } else {
            photos::Preview::load(root, text).map(std::sync::Arc::new)
        };
        let (w, h) = photo
            .as_ref()
            .map_or((width.min(if source { 390. } else { 205. }), 30.), |img| {
                img.fit(width)
            });
        Self {
            photo,
            photo_line: true,
            markup: Markup::default(),
            edit: false,
            source,
            inset: if source {
                0.
            } else {
                (width - w).max(0.) * photos::offset(text)
            },
            pad: 0.,
            row_height: h.max(26.) + 16.,
            clusters: vec![Cluster {
                bytes: 0..text.len(),
                x: 0.,
                width: w,
                style: Style::default(),
                break_after: true,
            }],
            rows: vec![Row {
                clusters: 0..1,
                bytes: 0..text.len(),
                width: w,
            }],
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        c: &Canvas,
        text: &str,
        flow: Flow,
        source: bool,
        edit: bool,
        width: f32,
        setext_level: u8,
        underline: bool,
    ) -> Self {
        let mut markup = parse(text, flow, edit, source);
        if !source && !markup.block {
            if setext_level > 0 {
                markup.heading = setext_level
            }
            if underline && !edit {
                markup.runs.clear();
                markup.rule = false
            }
        }
        let size = font(&markup, Style::default(), source).size;
        let pad = if markup.heading > 0 { 7.2 } else { 0. };
        let inset = if source {
            0.
        } else if markup.block {
            size * 0.7
        } else if markup.quote {
            16.
        } else {
            0.
        };
        let row_height = if source {
            normal_height(true)
        } else if !edit && (text.is_empty() || underline) {
            10.4
        } else if markup.heading > 0 {
            size * 1.3
        } else {
            size * 1.625
        };
        let mut glyphs = clusters(c, &markup, text, source);
        let rows = wrap(
            &mut glyphs,
            text,
            (width - inset - if markup.block { inset } else { 0. }).max(1.),
        );
        Self {
            photo: None,
            photo_line: false,
            markup,
            source,
            edit,
            inset,
            pad,
            row_height,
            clusters: glyphs,
            rows,
        }
    }
    fn height(&self) -> f32 {
        self.pad + self.rows.len() as f32 * self.row_height
    }
    pub(super) fn row_at(&self, local: usize) -> usize {
        self.rows
            .partition_point(|r| r.bytes.end <= local)
            .min(self.rows.len() - 1)
    }
    fn cells(&self, row: usize) -> &[Cluster] {
        &self.clusters[self.rows[row].clusters.clone()]
    }
    fn cell(&self, row: usize, x: f32) -> Option<&Cluster> {
        if x < 0. {
            return None;
        }
        let cells = self.cells(row);
        cells.get(cells.partition_point(|g| g.x + g.width <= x))
    }
    pub(super) fn hit(&self, row: usize, x: f32) -> usize {
        let info = &self.rows[row];
        let cells = self.cells(row);
        if x <= 0. {
            return info.bytes.start;
        }
        if let Some(g) = self.cell(row, x) {
            if x - g.x < g.width * 0.5 {
                g.bytes.start
            } else {
                g.bytes.end
            }
        } else if row + 1 < self.rows.len() {
            cells.last().map_or(info.bytes.start, |g| g.bytes.start)
        } else {
            info.bytes.end
        }
    }
    pub(super) fn x_at(&self, row: usize, pos: usize) -> f32 {
        let cells = self.cells(row);
        cells
            .get(cells.partition_point(|c| c.bytes.end <= pos))
            .map_or(self.rows[row].width, |g| g.x)
    }
    pub(super) fn task_hit(&self, row: usize, x: f32) -> Option<usize> {
        let g = self.cell(row, x)?;
        g.style.has(TASK).then_some(g.bytes.start)
    }
    pub(super) fn link_hit(&self, row: usize, x: f32) -> Option<&Wiki> {
        let g = self.cell(row, x)?;
        if !g.style.has(WIKI) {
            return None;
        }
        self.markup.link_at(g.bytes.start)
    }
}

fn checkbox(c: &Canvas, x: f32, mid: f32, on: bool, hover: bool, t: Theme) {
    let r = Rect::new(x, mid - 7., 14., 14.);
    if hover {
        c.border(
            Rect::new(x - 2., mid - 9., 18., 18.),
            3.,
            blend(t.bg, t.accent, 0.4),
            1.5,
        )
    }
    if on {
        c.round(r, 2., t.fill);
        c.line(x + 2.6, mid, x + 5.8, mid + 3.2, 0xffffff, 1.9);
        c.line(x + 5.6, mid + 3.4, x + 11.4, mid - 4., 0xffffff, 1.9);
    } else {
        c.round(r, 2., if t.id == 2 { 0xffffff } else { 0x3b3b3b });
        c.border(
            Rect::new(x + 0.45, mid - 6.55, 13.1, 13.1),
            2.,
            0x858585,
            0.9,
        );
    }
}

impl Layout {
    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        c: &Canvas,
        row: usize,
        rect: Rect,
        text: &str,
        t: Theme,
        selection: Range<usize>,
        pointer: Option<(f32, f32)>,
    ) {
        let mid = rect.y + rect.h * 0.5;
        let info = &self.rows[row];
        let m = &self.markup;
        if self.photo_line {
            let bounds = Rect::new(rect.x, rect.y + 6., info.width, rect.h - 12.);
            let selected = !selection.is_empty() && selection.start < text.len();
            if selected {
                c.round(
                    Rect::new(bounds.x - 3., bounds.y - 2., bounds.w + 6., bounds.h + 4.),
                    4.,
                    t.selected,
                );
            }
            let painted = self.photo.as_ref().is_some_and(|image| {
                let (w, h) = image.fit(rect.w + self.inset);
                image.paint(c, Rect::new(rect.x, mid - h * 0.5, w, h))
            });
            if !painted {
                c.round(bounds, 4., t.panel);
                c.clip(bounds);
                if self.source {
                    c.styled(
                        rect.x + 8.,
                        mid - 7.5,
                        &photos::source_label(text),
                        13.,
                        400,
                        t.sub,
                        false,
                        true,
                    );
                } else {
                    c.text(
                        rect.x + 10.,
                        mid - 7.5,
                        "Photo unavailable",
                        13.,
                        500,
                        t.sub,
                    );
                }
                c.pop();
            }
            if selected || pointer.is_some_and(|(x, y)| bounds.contains(x, y)) {
                c.border(bounds, 2., if selected { t.accent } else { t.dim }, 1.);
            }
            return;
        }
        if m.block && !self.source {
            c.fill(
                Rect::new(rect.x - self.inset, rect.y, rect.w + self.inset, rect.h),
                t.panel,
            )
        }
        if m.quote {
            c.fill(Rect::new(rect.x - self.inset, rect.y, 2., rect.h), t.accent)
        }
        if m.rule {
            c.line(rect.x, mid, rect.x + rect.w, mid, t.line, 1.);
            return;
        }
        let cells = self.cells(row);
        if !selection.is_empty()
            && selection.end > info.bytes.start
            && selection.start <= info.bytes.end
        {
            let start = self.x_at(row, selection.start);
            let end = if selection.end > info.bytes.end {
                info.width + 5.
            } else {
                self.x_at(row, selection.end)
            };
            if end > start {
                c.fill(
                    Rect::new(rect.x + start, rect.y, end - start, rect.h),
                    t.selected,
                )
            }
        }
        let mut i = 0;
        while i < cells.len() {
            let first = &cells[i];
            let style = first.style;
            let mut j = i + 1;
            if !style.has(TASK | BULLET) {
                while j < cells.len()
                    && cells[j].style == style
                    && cells[j].bytes.start == cells[j - 1].bytes.end
                {
                    j += 1
                }
            }
            let last = &cells[j - 1];
            let part = &text[first.bytes.start..last.bytes.end];
            let x = rect.x + first.x;
            let end = rect.x + last.x + last.width;
            let hover = pointer.is_some_and(|(px, py)| {
                x <= px && px < end && rect.y <= py && py < rect.y + rect.h
            });
            if style.has(TASK) {
                checkbox(c, x, mid, part != "[ ]", hover, t)
            } else if style.has(BULLET) {
                c.circle(x + first.width * 0.5, mid, 2.1, t.dim)
            } else {
                let f = font(m, style, self.source);
                let color = if style.has(WIKI | URL) {
                    t.accent
                } else if style.has(SYNTAX) {
                    t.dim
                } else if style.has(STRONG) || m.heading > 0 {
                    t.strong
                } else if m.quote || style.has(STRIKE) {
                    t.sub
                } else {
                    t.ink
                };
                let y = mid - f.size * 0.60;
                if style.has(INLINE_CODE) && selection.is_empty() {
                    c.round(
                        Rect::new(x - 1., y - 1., end - x + 2., f.size * 1.2 + 2.),
                        3.,
                        t.panel,
                    );
                } else if style.has(WIKI) && hover {
                    c.round(
                        Rect::new(x, y, end - x, f.size * 1.2),
                        3.,
                        blend(t.bg, t.accent, 0.12),
                    )
                }
                c.styled(x, y, part, f.size, f.weight, color, f.italic, f.mono);
                if style.has(WIKI) {
                    let bottom = mid + f.size * 0.49;
                    c.line(x, bottom, end, bottom, color, if hover { 1.6 } else { 0.9 })
                }
                if style.has(STRIKE) {
                    c.line(x, mid, end, mid, t.sub, 1.)
                }
            }
            i = j;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_embeds_use_one_selectable_cluster_even_at_max_size() {
        let text = format!(
            "![Photo](data:image/jpeg;base64,{})",
            "A".repeat((512usize * 1024).div_ceil(3) * 4)
        );
        let layout = Layout::photo("", &text, 400., true);
        assert!(layout.photo.is_none());
        assert!(layout.photo_line);
        assert_eq!(layout.rows.len(), 1);
        assert_eq!(layout.clusters.len(), 1);
        assert_eq!(layout.hit(0, 0.), 0);
        assert_eq!(layout.hit(0, 390.), text.len());
        assert!(photos::source_label(&text).len() < 70);
    }

    #[test]
    fn wrapping_covers_every_grapheme_exactly_once() {
        for s in [
            "",
            "a    b",
            "one two words",
            "longlinewithoutabreak",
            "👩‍💻e\u{301} 人😀",
        ] {
            let mut glyphs: Vec<_> = s
                .grapheme_indices(true)
                .map(|(i, g)| Cluster {
                    bytes: i..i + g.len(),
                    x: 0.,
                    width: 2.,
                    style: Style::default(),
                    break_after: g == " ",
                })
                .collect();
            for width in 1..48 {
                let mut offset = 0;
                let mut next = 0;
                let rows = wrap(&mut glyphs, s, width as f32);
                assert!(!rows.is_empty());
                for row in rows {
                    assert_eq!(row.bytes.start, offset);
                    assert_eq!(row.clusters.start, next);
                    assert!(s.is_empty() || !row.clusters.is_empty());
                    let mut x = 0.;
                    for glyph in &glyphs[row.clusters.clone()] {
                        assert_eq!(glyph.x, x);
                        assert_eq!(glyph.bytes.start, offset);
                        offset = glyph.bytes.end;
                        x += glyph.width;
                        next += 1;
                    }
                    assert_eq!(x, row.width);
                    assert_eq!(offset, row.bytes.end);
                }
                assert_eq!(offset, s.len());
                assert_eq!(next, glyphs.len());
            }
        }
    }
}
