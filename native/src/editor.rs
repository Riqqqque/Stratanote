//! Markdown editor. Positions are always byte offsets in LF-normalized UTF-8.
//! History stores edits, not document snapshots. Only a visible logical line
//! needs shaping, and each note retains its own selection and scroll position.
mod layout;
mod markdown;
mod placement;
use crate::draw::{Canvas, Rect, Theme};
use crate::photos;
use layout::{Layout, ScreenRow};
use markdown::Flow;
use std::{
    ops::Range,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Changed,
    Follow(String),
    Copy(String),
    Cut(String),
    Paste,
    Rename,
}

#[derive(Default, Copy, Clone, PartialEq, Eq, Debug)]
struct Selection {
    anchor: usize,
    cursor: usize,
}
impl Selection {
    fn at(pos: usize) -> Self {
        Self {
            anchor: pos,
            cursor: pos,
        }
    }
    fn range(self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Type,
    Backspace,
    Delete,
    Separate,
}

struct Edit {
    before: Selection,
    after: Selection,
    start: usize,
    removed: String,
    inserted: String,
    kind: Operation,
}
impl Edit {
    fn join(&mut self, next: &Self) -> bool {
        if self.kind != next.kind
            || self.after != next.before
            || self.before.anchor != self.before.cursor
            || next.before.anchor != next.before.cursor
        {
            return false;
        }
        match self.kind {
            Operation::Type if self.start + self.inserted.len() == next.start => {
                self.inserted.push_str(&next.inserted);
            }
            Operation::Backspace if self.start == next.start + next.removed.len() => {
                self.start = next.start;
                self.removed.insert_str(0, &next.removed);
            }
            Operation::Delete if self.start == next.start => self.removed.push_str(&next.removed),
            _ => return false,
        }
        self.after = next.after;
        true
    }
}

#[derive(Default)]
struct Line {
    start: usize,
    flow: Flow,
    layout: Option<Box<Layout>>,
    height: f32,
}

#[derive(Default)]
struct Menu {
    from: usize,
    query: String,
    options: Vec<String>,
    path_count: usize,
    selected: usize,
    first: usize,
    rect: Rect,
}
impl Menu {
    fn clear(&mut self) {
        *self = Self::default()
    }
    fn clicked(&self, x: f32, y: f32) -> Option<usize> {
        if !self.rect.contains(x, y) {
            return None;
        }
        if y < self.rect.y + 4. || y >= self.rect.y + self.rect.h - 4. {
            return None;
        }
        let row = ((y - self.rect.y - 4.) / 27.).floor() as usize;
        let n = self.first + row;
        (n < self.options.len()).then_some(n)
    }
    fn prepare(&mut self, from: usize, query: &str, paths: &[String]) {
        if self.from == from && self.query == query && self.path_count == paths.len() {
            return;
        }
        self.clear();
        self.from = from;
        self.path_count = paths.len();
        self.query = query.to_owned();
        let q = query.trim_start_matches('/').to_lowercase();
        let mut candidates = Vec::new();
        let mut nested = std::collections::HashSet::new();
        for path in paths {
            let stem = without_md(path);
            let name = stem.to_lowercase();
            let base = name.rsplit('/').next().unwrap_or("");
            if stem.contains('/') {
                nested.insert(base.to_owned());
            }
            let rank = if base.starts_with(&q) {
                0
            } else if name.starts_with(&q) {
                1
            } else if base.contains(&q) {
                2
            } else if name.contains(&q) {
                3
            } else {
                continue;
            };
            candidates.push((rank, name, stem));
        }
        candidates.sort_unstable();
        self.options = candidates
            .into_iter()
            .map(|(_, key, s)| {
                if nested.contains(&key) {
                    format!("/{s}")
                } else {
                    s.to_string()
                }
            })
            .collect()
    }
}

fn without_md(path: &str) -> &str {
    path.get(path.len().saturating_sub(3)..)
        .filter(|ext| ext.eq_ignore_ascii_case(".md"))
        .map_or(path, |_| &path[..path.len() - 3])
}
fn normalize(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_owned()
    }
}
fn prev(text: &str, pos: usize) -> usize {
    text[..pos]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(i, _)| i)
}
fn next(text: &str, pos: usize) -> usize {
    pos + text[pos..].graphemes(true).next().map_or(0, str::len)
}
fn word_left(text: &str, pos: usize) -> usize {
    text[..pos]
        .split_word_bound_indices()
        .rev()
        .find(|(_, s)| !s.trim().is_empty())
        .map_or(0, |(i, _)| i)
}
fn word_right(text: &str, pos: usize) -> usize {
    text[pos..]
        .split_word_bound_indices()
        .find(|(_, s)| !s.trim().is_empty())
        .map_or(text.len(), |(i, s)| pos + i + s.len())
}

#[derive(Default)]
pub struct Editor {
    doc: String,
    photo_root: String,
    crlf: bool,
    lines: Vec<Line>,
    selection: Selection,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    group: Option<Instant>,
    menu: Menu,
    suggesting: bool,

    scroll: f32,
    extent: f32,
    pane: Rect,
    title: Rect,
    title_text: String,
    title_rows: Vec<Range<usize>>,
    thumb: Rect,
    thumb_drag: Option<f32>,
    dragging: bool,
    photo_drag: Option<placement::PhotoDrag>,
    column_left: f32,
    readonly: bool,
    hover: Option<(f32, f32)>,
    rows: Vec<ScreenRow>,
    frame: Option<layout::Frame>,

    desired_x: Option<f32>,
    reveal: bool,
    source: bool,
    column: f32,
    caret: Rect,
}

impl Editor {
    pub fn selected_for_link(&self) -> &str {
        &self.doc[self.selection.range()]
    }

    pub fn append_link(&mut self, link: &str) -> Action {
        self.ensure_loaded();
        let join = if self.doc.is_empty() || self.doc.ends_with("\n\n") {
            ""
        } else if self.doc.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        let start = self.doc.len();
        let input = format!("{join}{link}");
        self.replace(
            start..start,
            &input,
            Selection::at(start + input.len()),
            Operation::Separate,
        )
    }

    pub fn photo_context(&mut self, root: &str, _note: &str) {
        if self.photo_root != root {
            self.photo_root = root.into();
            self.frame = None;
            for line in &mut self.lines {
                line.layout = None;
                line.height = 0.;
            }
        }
    }

    pub fn insert_photo_file(
        &mut self,
        root: &str,
        note: &str,
        path: &std::path::Path,
    ) -> Result<Action, String> {
        self.insert_photo(root, note, &photos::read_file(path)?)
    }

    pub fn insert_photo(&mut self, root: &str, note: &str, bytes: &[u8]) -> Result<Action, String> {
        self.insert_bitmap(root, note, photos::decode(bytes)?)
    }

    pub fn insert_bitmap(
        &mut self,
        root: &str,
        note: &str,
        image: image::DynamicImage,
    ) -> Result<Action, String> {
        self.ensure_loaded();
        let range = self.selection.range();
        if self.lines[self.index(range.start)].flow != Flow::Prose {
            return Err("Insert photos outside code blocks and note properties.".into());
        }
        let url = photos::markdown(root, note, image)?;
        let prefix = if range.start > 0 && !self.doc[..range.start].ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let mut input = format!("{prefix}{url}");
        let cursor = range.start + input.len() + 1;
        if !self.doc[range.end..].starts_with('\n') {
            input.push('\n');
        }
        Ok(self.replace(range, &input, Selection::at(cursor), Operation::Separate))
    }

    fn photo_range(&self, line: usize) -> Option<Range<usize>> {
        (self.lines[line].flow == Flow::Prose && photos::is_photo(self.line(line), self.source))
            .then(|| self.lines[line].start..self.line_end(line))
    }

    pub fn load(&mut self, text: &str) {
        if !self.lines.is_empty()
            && ((!self.crlf && self.doc == text) || (self.crlf && self.text() == text))
        {
            return;
        }
        let scroll = if self.doc.is_empty() { 0. } else { self.scroll };
        let pos = self.selection.cursor.min(text.len());
        *self = Self {
            doc: normalize(text),
            crlf: text.contains("\r\n"),
            scroll,
            ..Self::default()
        };
        self.selection = Selection::at(self.doc.floor_char_boundary(pos.min(self.doc.len())));
        self.lines.push(Line::default());
        self.lines
            .extend(self.doc.match_indices('\n').map(|(i, _)| Line {
                start: i + 1,
                ..Line::default()
            }));
        self.reflow(0, self.lines.len() - 1);
    }
    pub fn text(&self) -> String {
        if self.crlf {
            self.doc.replace('\n', "\r\n")
        } else {
            self.doc.clone()
        }
    }
    fn index(&self, pos: usize) -> usize {
        self.lines
            .partition_point(|l| l.start <= pos)
            .saturating_sub(1)
    }
    fn line_end(&self, i: usize) -> usize {
        self.lines
            .get(i + 1)
            .map_or(self.doc.len(), |l| l.start - 1)
    }
    fn line(&self, i: usize) -> &str {
        &self.doc[self.lines[i].start..self.line_end(i)]
    }
    fn ensure_loaded(&mut self) {
        if self.lines.is_empty() {
            self.load("")
        }
    }

    // The context of a line depends on the preceding fence or front matter.
    // Stop propagation once it agrees with the untouched suffix.
    fn reflow(&mut self, mut from: usize, through: usize) {
        let initial = Flow::initial(&self.doc);
        if self.lines[0].flow != initial {
            from = 0
        }
        let mut flow = if from == 0 {
            initial
        } else {
            self.lines[from - 1]
                .flow
                .next(self.line(from - 1), from == 1)
        };
        for i in from..self.lines.len() {
            if i > through && self.lines[i].flow == flow {
                break;
            }
            self.lines[i].flow = flow;
            self.lines[i].layout = None;
            self.lines[i].height = 0.;
            flow = flow.next(self.line(i), i == 0);
        }
    }
    fn apply(&mut self, range: Range<usize>, input: &str, selection: Selection) {
        self.photo_drag = None;
        let first = self.index(range.start);
        let last = self.index(range.end);
        let after = range.start + input.len();
        if after != range.end {
            for l in &mut self.lines[last + 1..] {
                l.start = l.start - range.end + after
            }
        }
        let mut count = 0;
        let new_lines = input.match_indices('\n').map(|(i, _)| {
            count += 1;
            Line {
                start: range.start + i + 1,
                ..Line::default()
            }
        });
        self.lines.splice(first + 1..last + 1, new_lines);
        self.doc.replace_range(range, input);
        // Setext headings can affect the adjacent line in either direction.
        self.reflow(
            first.saturating_sub(1),
            (first + count + 1).min(self.lines.len() - 1),
        );
        self.selection = selection;
        self.menu.clear();
        self.suggesting = false;
        self.reveal = true;
        self.desired_x = None;
        self.rows.clear();
        self.frame = None;
    }
    fn replace(
        &mut self,
        range: Range<usize>,
        input: &str,
        selection: Selection,
        kind: Operation,
    ) -> Action {
        if self.doc[range.clone()] == *input {
            self.selection = selection;
            self.menu.clear();
            self.suggesting = false;
            self.reveal = true;
            return Action::None;
        }
        let edit = Edit {
            start: range.start,
            removed: self.doc[range.clone()].to_owned(),
            inserted: input.to_owned(),
            before: self.selection,
            after: selection,
            kind,
        };
        self.apply(range, input, selection);
        self.redo.clear();
        let now = Instant::now();
        let consecutive = self
            .group
            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(600));
        if !consecutive || !self.undo.last_mut().is_some_and(|u| u.join(&edit)) {
            self.undo.push(edit)
        }
        self.group = (kind != Operation::Separate).then_some(now);
        Action::Changed
    }
    pub fn insert(&mut self, text: &str) -> Action {
        self.ensure_loaded();
        let mut input = normalize(text);
        let r = self.selection.range();
        let mut pos = r.start + input.len();
        if !input.is_empty() && r.is_empty() {
            if let Some(photo) = self.photo_range(self.index(r.start)) {
                if r.start == photo.start && !input.ends_with('\n') {
                    input.push('\n');
                } else if r.start == photo.end && !input.starts_with('\n') {
                    input.insert(0, '\n');
                    pos += 1;
                }
            }
        }
        let typed = r.is_empty() && !input.contains('\n') && input.chars().count() == 1;
        let action = self.replace(
            r,
            &input,
            Selection::at(pos),
            if typed {
                Operation::Type
            } else {
                Operation::Separate
            },
        );
        self.suggesting = true;
        action
    }
    fn erase(&mut self, back: bool, word: bool) -> Action {
        let mut r = self.selection.range();
        if r.is_empty() {
            let i = self.index(r.start);
            let end = self.line_end(i);
            let start = self.lines[i].start;
            // Never delete just one byte of a hidden image or merge its
            // Markdown into the text in the adjacent paragraph.
            if let Some(photo) = self.photo_range(i) {
                if (back && r.start > start) || (!back && r.end < end) {
                    r = photo;
                } else {
                    self.move_to(
                        if back {
                            start.saturating_sub(1)
                        } else {
                            (end + 1).min(self.doc.len())
                        },
                        false,
                    );
                    return Action::None;
                }
            } else if back && r.start == start && i > 0 && self.photo_range(i - 1).is_some() {
                self.move_to(start - 1, false);
                return Action::None;
            } else if !back
                && r.end == end
                && i + 1 < self.lines.len()
                && self.photo_range(i + 1).is_some()
            {
                self.move_to(end + 1, false);
                return Action::None;
            }
        }
        let kind = if word || !r.is_empty() {
            Operation::Separate
        } else if back {
            Operation::Backspace
        } else {
            Operation::Delete
        };
        if r.is_empty() {
            if back {
                r.start = if word {
                    word_left(&self.doc, r.start)
                } else {
                    prev(&self.doc, r.start)
                }
            } else {
                r.end = if word {
                    word_right(&self.doc, r.end)
                } else {
                    next(&self.doc, r.end)
                }
            }
        }
        let selection = Selection::at(r.start);
        let action = self.replace(r, "", selection, kind);
        self.suggesting = back;
        action
    }
    fn history(&mut self, forward: bool) -> Action {
        let Some(edit) = (if forward {
            self.redo.pop()
        } else {
            self.undo.pop()
        }) else {
            return Action::None;
        };
        self.group = None;
        if forward {
            self.apply(
                edit.start..edit.start + edit.removed.len(),
                &edit.inserted,
                edit.after,
            );
            self.undo.push(edit);
        } else {
            self.apply(
                edit.start..edit.start + edit.inserted.len(),
                &edit.removed,
                edit.before,
            );
            self.redo.push(edit);
        }
        Action::Changed
    }
    fn format(&mut self, delimiter: &str) -> Action {
        let r = self.selection.range();
        if self.photo_range(self.index(r.start)).is_some()
            || self.photo_range(self.index(r.end)).is_some()
        {
            return Action::None;
        }
        let n = delimiter.len();
        let middle = &self.doc[r.clone()];
        let (range, replacement, start) = if self.doc[..r.start].ends_with(delimiter)
            && self.doc[r.end..].starts_with(delimiter)
        {
            (r.start - n..r.end + n, middle.to_owned(), r.start - n)
        } else {
            (
                r.clone(),
                format!("{delimiter}{middle}{delimiter}"),
                r.start + n,
            )
        };
        self.replace(
            range,
            &replacement,
            Selection {
                anchor: start,
                cursor: start + r.len(),
            },
            Operation::Separate,
        )
    }
    fn toggle_task(&mut self, start: usize) -> Action {
        let Some(old) = self.doc.get(start..start + 3) else {
            return Action::None;
        };
        let task = match old {
            "[ ]" => "[x]",
            "[x]" | "[X]" => "[ ]",
            _ => return Action::None,
        };
        let action = self.replace(start..start + 3, task, self.selection, Operation::Separate);
        self.reveal = false;
        action
    }
    fn link(&self) -> Action {
        let pos = self.selection.cursor;
        let i = self.index(pos);
        let s = self.line(i);
        let markup = markdown::parse(s, self.lines[i].flow, true, false);
        markup
            .link_at(pos - self.lines[i].start)
            .map_or(Action::None, |link| {
                Action::Follow(s[link.target.clone()].trim().to_string())
            })
    }

    fn completion(&self) -> Option<usize> {
        let pos = self.selection.cursor;
        if self.selection.anchor != pos {
            return None;
        }
        let i = self.index(pos);
        let start = self.lines[i].start;
        let s = self.line(i);
        let before = &s[..pos - start];
        let at = before.rfind("[[")?;
        if markdown::escaped(s, at)
            || before[at + 2..].contains(['[', ']', '#', '|'])
            || markdown::parse(s, self.lines[i].flow, true, false).excluded(at)
        {
            return None;
        }
        Some(start + at + 2)
    }
    fn accept(&mut self) -> Action {
        let Some(mut name) = self.menu.options.get(self.menu.selected).cloned() else {
            return Action::None;
        };
        let from = self.menu.from;
        let to = self.selection.cursor;
        let Some(suffix) = self.doc.get(to..) else {
            return Action::None;
        };
        if from > to || self.doc.get(from..to) != Some(&self.menu.query) {
            return Action::None;
        }
        if without_md(&name) != name {
            name.push_str(".md")
        }
        if !suffix.starts_with(['#', '|']) {
            name.push_str("]]")
        }
        let close = suffix.bytes().take(2).take_while(|b| *b == b']').count();
        self.replace(
            from..to + close,
            &name,
            Selection::at(from + name.len()),
            Operation::Separate,
        )
    }

    fn selected_lines(&self) -> Range<usize> {
        let r = self.selection.range();
        let first = self.index(r.start);
        let mut last = self.index(r.end);
        if last > first && r.end == self.lines[last].start {
            last -= 1;
        }
        first..last + 1
    }

    fn indent(&mut self, more: bool) -> Action {
        let lines = self.selected_lines();
        let start = self.lines[lines.start].start;
        let end = self.line_end(lines.end - 1);
        let mut out = String::with_capacity(end - start);
        let mut selection = self.selection;
        for (n, i) in lines.enumerate() {
            if n > 0 {
                out.push('\n');
            }
            let body = self.line(i);
            let space = if more {
                out.push_str("  ");
                0
            } else if body.starts_with('\t') {
                1
            } else {
                body.bytes().take(2).take_while(|&b| b == b' ').count()
            };
            let map = |p: usize| {
                let relative = p.saturating_sub(self.lines[i].start + space);
                start + out.len() + relative
            };
            if self.selection.anchor >= self.lines[i].start {
                selection.anchor = map(self.selection.anchor)
            }
            if self.selection.cursor >= self.lines[i].start {
                selection.cursor = map(self.selection.cursor)
            }
            out.push_str(&body[space..]);
        }
        self.replace(start..end, &out, selection, Operation::Separate)
    }

    fn delete_lines(&mut self) -> Action {
        let lines = self.selected_lines();
        let start = self.lines[lines.start].start;
        let r = if lines.end < self.lines.len() {
            start..self.lines[lines.end].start
        } else {
            start.saturating_sub(1)..self.doc.len()
        };
        let pos = Selection::at(r.start);
        self.replace(r, "", pos, Operation::Separate)
    }

    fn toggle_comment(&mut self) -> Action {
        let mut r = self.selection.range();
        let line = r.is_empty();
        if line {
            let i = self.index(r.start);
            r = self.lines[i].start..self.line_end(i)
        }
        if self.doc[..r.start].ends_with("<!-- ") && self.doc[r.end..].starts_with(" -->") {
            r = r.start - 5..r.end + 4
        }
        let s = &self.doc[r.clone()];
        let (replacement, offset) =
            if let Some(inner) = s.strip_prefix("<!--").and_then(|s| s.strip_suffix("-->")) {
                let unwrapped = inner
                    .strip_prefix(' ')
                    .and_then(|t| t.strip_suffix(' '))
                    .unwrap_or(inner);
                (unwrapped.to_owned(), 0)
            } else {
                (format!("<!-- {s} -->"), 5)
            };
        let first = r.start + offset;
        let last = r.start + replacement.len() - if offset == 0 { 0 } else { 4 };
        let selection = if line {
            let pos = self.selection.cursor.saturating_sub(r.start);
            Selection::at(last.min(
                first
                    + if offset == 0 {
                        pos.saturating_sub(5)
                    } else {
                        pos
                    },
            ))
        } else {
            Selection {
                anchor: first,
                cursor: last,
            }
        };
        self.replace(r, &replacement, selection, Operation::Separate)
    }

    fn newline(&mut self) -> Action {
        let range = self.selection.range();
        let i = self.index(range.start);
        let indent = &self.doc[self.lines[i].start..range.start];
        let spaces = indent.len() - indent.trim_start().len();
        let mut prefix = indent[..spaces].to_string();
        let body = &indent[spaces..];
        if self.lines[i].flow == Flow::Prose {
            let digits = body.bytes().take_while(u8::is_ascii_digit).count();
            let mut mark = String::new();
            let mut used = 0;
            if ["- ", "* ", "+ ", "> "]
                .iter()
                .any(|&p| body.starts_with(p))
            {
                mark.push_str(&body[..2]);
                used = 2;
                if body[2..].starts_with("[ ] ")
                    || body[2..].starts_with("[X] ")
                    || body[2..].starts_with("[x] ")
                {
                    mark.push_str("[ ] ");
                    used += 4
                }
            } else if digits > 0
                && (body[digits..].starts_with(". ") || body[digits..].starts_with(") "))
            {
                if let Ok(number) = body[..digits].parse::<u32>() {
                    used = digits + 2;
                    mark = format!("{}{}", number.saturating_add(1), &body[digits..used]);
                }
            }
            if used != 0 && used == body.len() && self.line_end(i) == range.end {
                return self.replace(
                    self.lines[i].start + spaces..range.end,
                    "",
                    Selection::at(self.lines[i].start + spaces),
                    Operation::Separate,
                );
            }
            prefix.push_str(&mark);
        }
        self.insert(&format!("\n{prefix}"))
    }

    fn move_to(&mut self, pos: usize, shift: bool) {
        self.selection.cursor = pos;
        if !shift {
            self.selection.anchor = pos
        }
        self.group = None;
        self.menu.clear();
        self.suggesting = false;
        self.desired_x = None;
        self.reveal = true;
    }
    fn row_number(&self) -> Option<usize> {
        let pos = self.selection.cursor;
        let i = self.index(pos);
        let local = pos - self.lines[i].start;
        let shape = self.lines[i].layout.as_ref()?;
        let line = shape.row_at(local);
        self.rows.iter().position(|r| r.line == i && r.row == line)
    }
    fn row_pos(&self, row: &ScreenRow, x: f32) -> usize {
        let line = &self.lines[row.line];
        line.start
            + line
                .layout
                .as_ref()
                .map_or(0, |l| l.hit(row.row, x - row.rect.x))
    }
    fn vertical(&mut self, forward: bool, shift: bool, page: bool) {
        let pos = self.selection.cursor;
        let i = self.index(pos);
        let count = if page {
            (self.pane.h / 22.75).max(1.) as usize
        } else {
            1
        };
        let mut x = self.desired_x;
        if let Some(j) = self.row_number() {
            let row = &self.rows[j];
            let line = &self.lines[i];
            let local = pos - line.start;
            let screen = x
                .unwrap_or_else(|| row.rect.x + line.layout.as_ref().unwrap().x_at(row.row, local));
            x = Some(screen);
            let dest = if page {
                let y = row.rect.y
                    + if forward {
                        self.pane.h - 23.
                    } else {
                        23. - self.pane.h
                    };
                self.rows
                    .iter()
                    .min_by(|a, b| (a.rect.y - y).abs().total_cmp(&(b.rect.y - y).abs()))
            } else if forward {
                self.rows.get(j + 1)
            } else {
                j.checked_sub(1).and_then(|i| self.rows.get(i))
            };
            if let Some(target) = dest {
                let next = self.row_pos(target, screen);
                if pos != next {
                    self.move_to(next, shift);
                    self.desired_x = x;
                    return;
                }
            }
        }
        let j = if forward {
            (i + count).min(self.lines.len() - 1)
        } else {
            i.saturating_sub(count)
        };
        let target = if j == i {
            if forward {
                self.doc.len()
            } else {
                0
            }
        } else {
            let n = self.doc[self.lines[i].start..pos].graphemes(true).count();
            self.line(j)
                .grapheme_indices(true)
                .nth(n)
                .map_or(self.line_end(j), |(k, _)| self.lines[j].start + k)
        };
        self.move_to(target, shift);
        self.desired_x = x;
    }

    pub fn key(&mut self, vk: u32, ctrl: bool, shift: bool, readonly: bool) -> Action {
        self.photo_drag = None;
        self.ensure_loaded();
        if !self.menu.options.is_empty() && !ctrl && !readonly {
            let count = self.menu.options.len();
            match vk {
                9 | 13 => return self.accept(),
                38 | 40 => {
                    self.menu.selected =
                        (self.menu.selected + if vk == 38 { count - 1 } else { 1 }) % count;
                    return Action::None;
                }
                27 => {
                    self.menu.clear();
                    self.suggesting = false;
                    return Action::None;
                }
                _ => {}
            }
        }
        let r = self.selection.range();
        let pos = self.selection.cursor;
        let i = self.index(pos);
        if ctrl {
            match vk {
                65 => {
                    self.move_to(0, false);
                    self.move_to(self.doc.len(), true);
                    return Action::None;
                }
                67 | 88 => {
                    let selection = if r.is_empty() {
                        self.lines[i].start..(self.line_end(i) + 1).min(self.doc.len())
                    } else {
                        r
                    };
                    let s = self.doc[selection.clone()].replace('\n', "\r\n");
                    if vk == 67 || readonly {
                        return Action::Copy(s);
                    }
                    self.replace(
                        selection.clone(),
                        "",
                        Selection::at(selection.start),
                        Operation::Separate,
                    );
                    return Action::Cut(s);
                }
                86 if !readonly => return Action::Paste,
                90 | 89 if !readonly => return self.history(vk == 89 || shift),
                66 | 73 if !readonly => return self.format(if vk == 66 { "**" } else { "*" }),
                13 => {
                    let action = self.link();
                    if readonly || action != Action::None {
                        return action;
                    }
                    let end = self.line_end(i);
                    let line = self.line(i);
                    let spaces = line.len() - line.trim_start().len();
                    let blank = format!("\n{}", &line[..spaces]);
                    return self.replace(
                        end..end,
                        &blank,
                        Selection::at(end + blank.len()),
                        Operation::Separate,
                    );
                }
                219 | 221 if !readonly => return self.indent(vk == 221),
                75 if shift && !readonly => return self.delete_lines(),
                191 if !readonly => return self.toggle_comment(),
                32 if !readonly => {
                    self.suggesting = true;
                    return Action::None;
                }
                _ => {}
            }
        }
        match vk {
            8 | 46 if !readonly => return self.erase(vk == 8, ctrl),
            13 if !readonly => return self.newline(),
            9 if !readonly && !ctrl && (shift || !r.is_empty()) => return self.indent(!shift),
            9 if !readonly && !ctrl => return self.insert("\t"),
            27 => self.move_to(pos, false),
            37 | 39 => {
                let right = vk == 39;
                let photo = self.photo_range(i);
                let dest = if !shift && !r.is_empty() {
                    if right {
                        r.end
                    } else {
                        r.start
                    }
                } else if let Some(block) = photo.filter(|block| {
                    if right {
                        pos < block.end
                    } else {
                        pos > block.start
                    }
                }) {
                    if right {
                        block.end
                    } else {
                        block.start
                    }
                } else if ctrl {
                    if right {
                        word_right(&self.doc, pos)
                    } else {
                        word_left(&self.doc, pos)
                    }
                } else if right {
                    next(&self.doc, pos)
                } else {
                    prev(&self.doc, pos)
                };
                self.move_to(dest, shift)
            }
            36 | 35 => {
                let end = vk == 35;
                let target = if ctrl {
                    if end {
                        self.doc.len()
                    } else {
                        0
                    }
                } else if let Some(j) = self.row_number() {
                    let row = &self.rows[j];
                    self.row_pos(row, if end { f32::MAX } else { f32::MIN })
                } else if end {
                    self.line_end(i)
                } else {
                    self.lines[i].start
                };
                self.move_to(target, shift)
            }
            33 | 34 | 38 | 40 => self.vertical(vk == 34 || vk == 40, shift, vk <= 34),
            _ => {}
        }
        Action::None
    }
    pub fn scroll(&mut self, dy: f32) {
        self.scroll = (self.scroll + dy).clamp(0., self.extent);
        self.reveal = false;
    }
    fn nearest(&self, y: f32) -> Option<&ScreenRow> {
        if self.rows.is_empty() {
            return None;
        }
        let i = self
            .rows
            .partition_point(|row| row.rect.y + row.rect.h <= y);
        self.rows.get(i.min(self.rows.len() - 1))
    }
    fn action_at(&self, x: f32, y: f32) -> Action {
        let Some(row) = self.nearest(y) else {
            return Action::None;
        };
        if !row.rect.contains(x, y) {
            return Action::None;
        }
        let line = &self.lines[row.line];
        let Some(shape) = line.layout.as_ref() else {
            return Action::None;
        };
        if let Some(link) = shape.link_hit(row.row, x - row.rect.x) {
            return Action::Follow(self.line(row.line)[link.target.clone()].trim().to_string());
        }
        Action::None
    }
    fn task_at(&self, x: f32, y: f32) -> Option<usize> {
        let row = self.nearest(y)?;
        if !row.rect.contains(x, y) {
            return None;
        }
        let line = &self.lines[row.line];
        line.layout
            .as_ref()?
            .task_hit(row.row, x - row.rect.x)
            .map(|at| line.start + at)
    }
    pub fn cursor_hand(&self, x: f32, y: f32) -> bool {
        self.menu.rect.contains(x, y)
            || (!self.readonly && (self.photo_drag.is_some() || self.photo_at(x, y).is_some()))
            || self.task_at(x, y).is_some()
            || matches!(self.action_at(x, y), Action::Follow(_))
    }
    // Right-click never follows a link, toggles a task or starts a drag.
    pub fn context_at(&mut self, x: f32, y: f32) {
        self.menu.clear();
        self.suggesting = false;
        if let Some(row) = self.nearest(y) {
            if row.rect.contains(x, y) {
                if let Some(range) = self.photo_range(row.line) {
                    self.move_to(range.start, false);
                    self.move_to(range.end, true);
                    return;
                }
            }
            let pos = if y >= row.rect.y + row.rect.h {
                self.doc.len()
            } else if y < row.rect.y {
                self.lines[row.line].start
            } else {
                self.row_pos(row, x)
            };
            let range = self.selection.range();
            if range.is_empty() || pos < range.start || pos > range.end {
                self.move_to(pos, false);
            }
        }
    }
    pub fn down(&mut self, x: f32, y: f32, shift: bool, double: bool, readonly: bool) -> Action {
        self.cancel_drag();
        if !readonly {
            if let Some(i) = self.menu.clicked(x, y) {
                self.menu.selected = i;
                return self.accept();
            }
        }
        self.menu.clear();
        self.suggesting = false;
        if self.extent > 0. && x >= self.pane.x + self.pane.w - 8. {
            if self.thumb.contains(x, y) {
                self.thumb_drag = Some(y - self.thumb.y);
            } else {
                self.scroll(if y > self.thumb.y {
                    self.pane.h
                } else {
                    -self.pane.h
                })
            }
            return Action::None;
        }
        if double && self.title.contains(x, y) && !readonly {
            return Action::Rename;
        }
        if !shift {
            let action = self.action_at(x, y);
            if !matches!(action, Action::None) {
                return action;
            }
            if !readonly {
                if let Some(pos) = self.task_at(x, y) {
                    return self.toggle_task(pos);
                }
            }
        }
        if !shift && !readonly {
            if let Some(drag) = self.photo_at(x, y) {
                self.photo_drag = Some(drag);
                self.reveal = false;
                return Action::None;
            }
        }
        if let Some(row) = self.nearest(y) {
            if !shift && row.rect.contains(x, y) {
                if let Some(range) = self.photo_range(row.line) {
                    self.move_to(range.start, false);
                    self.move_to(range.end, true);
                    return Action::None;
                }
            }
            let pos = if y >= row.rect.y + row.rect.h {
                self.doc.len()
            } else if y < row.rect.y {
                self.lines[row.line].start
            } else {
                self.row_pos(row, x)
            };
            self.move_to(pos, shift);
            self.dragging = true;
            if double && pos < self.doc.len() {
                let i = self.index(pos);
                let offset = self.lines[i].start;
                if let Some((start, s)) = self
                    .line(i)
                    .split_word_bound_indices()
                    .find(|(from, part)| offset + from + part.len() > pos)
                {
                    self.selection = Selection {
                        anchor: offset + start,
                        cursor: offset + start + s.len(),
                    };
                }
            }
        }
        Action::None
    }
    pub fn drag(&mut self, x: f32, y: f32) {
        if let Some(photo) = self.photo_drag.as_mut() {
            photo.motion(x, y);
            return;
        }
        if let Some(offset) = self.thumb_drag {
            let travel = (self.pane.h - 8. - self.thumb.h).max(1.);
            self.scroll = ((y - self.pane.y - 4. - offset) / travel).clamp(0., 1.) * self.extent;
            self.reveal = false;
        } else if self.dragging {
            if let Some(row) = self.nearest(y) {
                let pos = self.row_pos(row, x);
                if self.selection.cursor != pos {
                    self.move_to(pos, true)
                }
            }
            if y < self.pane.y {
                self.scroll((y - self.pane.y).min(-12.))
            }
            if y > self.pane.y + self.pane.h {
                self.scroll((y - self.pane.y - self.pane.h).max(12.))
            }
        }
    }
    pub fn cancel_drag(&mut self) {
        self.photo_drag = None;
        self.dragging = false;
        self.thumb_drag = None
    }
    pub fn hover(&mut self, x: f32, y: f32) {
        self.hover = Some((x, y))
    }
    pub fn caret_rect(&self) -> Rect {
        self.caret
    }
}

#[cfg(test)]
mod tests;
