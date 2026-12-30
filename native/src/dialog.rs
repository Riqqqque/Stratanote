//! Native modal forms shared by the switcher, file actions and optional panels.
//! All indices into text are UTF-8 byte offsets. Secrets never go to DirectWrite.
use crate::{
    draw::{Canvas, Rect, Theme},
    panel::{Fields, Item, Page},
    platform::{clipboard, copy},
};
use qrcode::{Color, QrCode};
use std::{collections::BTreeMap, ops::Range};
use unicode_segmentation::UnicodeSegmentation;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

const LINE: f32 = 20.;
const COPY: f32 = 58.;
const GAP: f32 = 10.;

#[derive(Default)]
struct Hit {
    rect: Rect,
    lines: Vec<TextLine>,
    first: usize,
    max_first: usize,
}

struct TextLine {
    range: Range<usize>,
    x: f32,
    y: f32,
    advances: Vec<(usize, f32)>,
}

impl TextLine {
    fn nearest(&self, x: f32) -> usize {
        let (mut prev, mut offset) = (self.x, self.range.start);
        for &(i, advance) in &self.advances {
            if x < (prev + self.x + advance) * 0.5 {
                break;
            }
            offset = self.range.start + i;
            prev = self.x + advance;
        }
        offset
    }

    fn pos(&self, offset: usize) -> f32 {
        let end = self
            .advances
            .partition_point(|(idx, _)| self.range.start + idx <= offset);
        self.x + self.advances[..end].last().map_or(0., |&(_, w)| w)
    }
}

impl Hit {
    fn nearest(&self, x: f32, y: f32) -> Option<usize> {
        let last = self.lines.len().checked_sub(1)?;
        let idx = ((y - self.lines[0].y) / LINE) as usize;
        Some(self.lines[idx.min(last)].nearest(x))
    }
    fn copy_rect(&self) -> Rect {
        Rect::new(self.rect.x + self.rect.w - COPY, self.rect.y, COPY, 36.)
    }
}

#[derive(Default)]
pub struct Dialog {
    pub fields: Fields,
    pub page: Page,
    pub error: String,
    pub busy: bool,
    menu: Option<(usize, usize)>,
    popup: Rect,
    focus: Option<usize>,
    caret: usize,
    anchor: usize,
    keyboard: bool,
    reveal: bool,
    // The result cursor never steals focus or typed text from the query field.
    results: Option<usize>,
    hits: Vec<Hit>,
    codes: BTreeMap<usize, QrCode>,
    clip: Rect,
    close: Rect,
    card: Rect,
    offset: f32,
    max_offset: f32,
    thumb: Rect,
    drag_thumb: Option<f32>,
    selecting: bool,
    hover: Option<usize>,
    first_line: BTreeMap<usize, usize>,
}

fn can_focus(item: &Item) -> bool {
    !matches!(item, Item::Text(_) | Item::Label(_) | Item::Qr(_))
}

fn step(s: &str, pos: usize, right: bool, word: bool) -> usize {
    match (right, word) {
        (true, true) => s[pos..]
            .unicode_word_indices()
            .find(|(i, _)| *i > 0)
            .map_or(s.len(), |(i, _)| pos + i),
        (false, true) => s[..pos]
            .unicode_word_indices()
            .next_back()
            .map_or(0, |(i, _)| i),
        (true, false) => pos + s[pos..].graphemes(true).next().map_or(0, str::len),
        (false, false) => pos - s[..pos].graphemes(true).next_back().map_or(0, str::len),
    }
}

impl Dialog {
    pub fn new(mut page: Page) -> Self {
        let mut fields = Fields::new();
        let mut codes = BTreeMap::new();
        for (i, item) in page.items.iter_mut().enumerate() {
            match item {
                Item::Input(id, _, value, _) | Item::Area(id, _, value) => {
                    fields.insert(id.clone(), std::mem::take(value));
                }
                Item::Check(id, _, on) => {
                    fields.insert(id.clone(), if *on { "1" } else { "0" }.into());
                }
                Item::Qr(link) => {
                    if let Ok(code) = QrCode::new(link.as_bytes()) {
                        codes.insert(i, code);
                    }
                }
                _ => {}
            }
        }
        let mut dialog = Self {
            page,
            fields,
            codes,
            ..Self::default()
        };
        if let Some(i) = dialog
            .page
            .items
            .iter()
            .position(|v| matches!(v, Item::Input(..) | Item::Area(..)))
        {
            dialog.focus_on(i, false);
        }
        dialog
    }
    pub fn set_results(&mut self, rows: Vec<(String, String)>) {
        let Some(i) = self
            .page
            .items
            .iter()
            .position(|v| matches!(v, Item::Input(..)))
        else {
            return;
        };
        let start = i + 1;
        if self.results.is_some()
            && rows.len() + start == self.page.items.len()
            && rows
                .iter()
                .zip(&self.page.items[start..])
                .all(|((id, label), item)| matches!(item, Item::Button(a,b) if a==id && b==label))
        {
            return;
        }
        self.page.items.truncate(start);
        self.page
            .items
            .extend(rows.into_iter().map(|(id, label)| Item::Button(id, label)));
        if self.focus != Some(i) {
            self.focus_on(i, false);
        }
        self.results = Some(start);
        self.offset = 0.;
        self.hits.truncate(start);
        self.reveal = true;
    }

    fn text(&self, i: usize) -> Option<&str> {
        match self.page.items.get(i)? {
            Item::Input(id, ..) | Item::Area(id, ..) => self.fields.get(id).map(String::as_str),
            Item::Code(text) => Some(text),
            _ => None,
        }
    }
    fn focus_on(&mut self, i: usize, keyboard: bool) {
        self.focus = Some(i);
        self.keyboard = keyboard;
        self.reveal = true;
        self.caret = if matches!(self.page.items[i], Item::Input(..)) {
            self.text(i).unwrap_or_default().len()
        } else {
            0
        };
        self.anchor = 0;
    }
    fn select(&mut self, pos: usize, extend: bool) {
        self.caret = pos;
        if !extend {
            self.anchor = pos;
        }
        self.reveal = true;
    }
    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn replace(&mut self, text: &str) {
        let Some(i) = self.focus else { return };
        let Some(Item::Input(id, ..) | Item::Area(id, ..)) = self.page.items.get(i) else {
            return;
        };
        let range = self.selection();
        let Some(value) = self.fields.get_mut(id) else {
            return;
        };
        if value.get(range.clone()).is_none() {
            return;
        }
        let end = range.start + text.len();
        value.replace_range(range, text);
        self.select(end, false);
    }
    pub fn insert(&mut self, s: &str) {
        if self.busy || self.menu.is_some() || s.is_empty() {
            return;
        }
        let Some(i) = self.focus else {
            return;
        };
        let multiline = matches!(self.page.items.get(i), Some(Item::Area(..)));
        let text: String = s
            .chars()
            .filter(|c| !c.is_control() || (multiline && matches!(c, '\n' | '\t')))
            .collect();
        if !text.is_empty() {
            self.replace(&text);
        }
    }
    fn act(&mut self, i: usize) -> Option<String> {
        match self.page.items.get(i)? {
            Item::Select(_, current, options) if !options.is_empty() => {
                self.menu = Some((i, *current));
                None
            }
            Item::Picker(id, ..)
            | Item::Button(id, _)
            | Item::Primary(id, _)
            | Item::Danger(id, _) => Some(id.clone()),
            Item::Check(id, ..) => {
                let value = self.fields.entry(id.clone()).or_default();
                *value = if value == "1" { "0" } else { "1" }.into();
                None
            }
            _ => None,
        }
    }
    fn change_focus(&mut self, reverse: bool) {
        let count = self.page.items.len();
        let from = self
            .focus
            .unwrap_or(if reverse { 0 } else { count.saturating_sub(1) });
        for n in 1..=count {
            let i = if reverse {
                (from + count - n) % count
            } else {
                (from + n) % count
            };
            if can_focus(&self.page.items[i]) {
                self.focus_on(i, true);
                break;
            }
        }
    }
    pub fn key(&mut self, vk: u32, ctrl: bool, shift: bool) -> Option<String> {
        let key = vk as u16;
        if let Some((i, idx)) = self.menu {
            let Item::Select(_, current, options) = &self.page.items[i] else {
                return None;
            };
            let n = options.len();
            match key {
                VK_DOWN => self.menu = Some((i, (idx + 1) % n)),
                VK_UP => self.menu = Some((i, (idx + n - 1) % n)),
                VK_HOME => self.menu = Some((i, 0)),
                VK_END => self.menu = Some((i, n - 1)),
                VK_RETURN | VK_SPACE => {
                    self.menu = None;
                    if *current != idx {
                        return Some(options[idx].0.clone());
                    }
                }
                VK_ESCAPE | VK_TAB => self.menu = None,
                _ => {}
            }
            return None;
        }
        if key == VK_ESCAPE {
            return Some("__close".into());
        }
        if self.busy {
            return None;
        }
        if key == VK_TAB {
            self.change_focus(shift);
            return None;
        }
        let item = self.focus.and_then(|i| self.page.items.get(i));
        if matches!(item, Some(Item::Input(..))) {
            if let Some(current) = self.results {
                let i = self.focus? + 1;
                let n = self.page.items.len();
                if n <= i && matches!(key, VK_RETURN | VK_UP | VK_DOWN) {
                    return None;
                }
                let result = match key {
                    VK_UP => Some(if current <= i { n - 1 } else { current - 1 }),
                    VK_DOWN => Some(if current + 1 >= n { i } else { current + 1 }),
                    VK_RETURN => return self.act(current),
                    _ => None,
                };
                if let Some(idx) = result {
                    self.results = Some(idx);
                    self.reveal = true;
                    return None;
                }
            }
        }
        if key == VK_RETURN && (!matches!(item, Some(Item::Area(..))) || ctrl) {
            if matches!(
                item,
                Some(
                    Item::Select(..)
                        | Item::Picker(..)
                        | Item::Button(..)
                        | Item::Danger(..)
                        | Item::Primary(..)
                        | Item::Check(..)
                )
            ) {
                return self.act(self.focus?);
            }
            return self.page.items.iter().find_map(|v| {
                if let Item::Primary(id, _) = v {
                    Some(id.clone())
                } else {
                    None
                }
            });
        }
        let Some((i, s)) = self.focus.and_then(|i| self.text(i).map(|s| (i, s))) else {
            match key {
                VK_SPACE => return self.act(self.focus?),
                VK_UP | VK_DOWN => self.change_focus(key == VK_UP),
                VK_PRIOR | VK_NEXT => self.scroll(if key == VK_PRIOR {
                    -self.clip.h
                } else {
                    self.clip.h
                }),
                _ => {}
            }
            return None;
        };
        let selection = self.selection();
        if s.get(selection.clone()).is_none() {
            self.select(0, false);
            return None;
        }
        match key {
            VK_A if ctrl => {
                let end = s.len();
                self.anchor = 0;
                self.select(end, true);
            }
            VK_C | VK_X if ctrl => {
                if !matches!(item, Some(Item::Input(_, _, _, true))) {
                    if selection.is_empty() && matches!(item, Some(Item::Code(_))) {
                        copy(s);
                    } else if !selection.is_empty() {
                        copy(&s[selection]);
                        if key == VK_X {
                            self.replace("");
                        }
                    }
                }
            }
            VK_V if ctrl && !matches!(item, Some(Item::Code(_))) => self.insert(&clipboard()),
            VK_LEFT | VK_RIGHT => {
                let right = key == VK_RIGHT;
                let pos = if !shift && !selection.is_empty() {
                    if right {
                        selection.end
                    } else {
                        selection.start
                    }
                } else {
                    step(s, self.caret, right, ctrl)
                };
                self.select(pos, shift);
            }
            VK_DELETE | VK_BACK => {
                if matches!(item, Some(Item::Code(_))) {
                    return None;
                }
                if selection.is_empty() {
                    self.anchor = step(s, self.caret, key == VK_DELETE, ctrl);
                }
                self.replace("");
            }
            VK_HOME | VK_END => {
                let pos = if key == VK_HOME {
                    if ctrl {
                        0
                    } else {
                        s[..self.caret].rfind('\n').map_or(0, |i| i + 1)
                    }
                } else if ctrl {
                    s.len()
                } else {
                    s[self.caret..]
                        .find('\n')
                        .map_or(s.len(), |i| self.caret + i)
                };
                self.select(pos, shift);
            }
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                if let Some(hit) = self.hits.get(i) {
                    if let Some(n) = hit
                        .lines
                        .iter()
                        .rposition(|l| l.range.start <= self.caret && l.range.end >= self.caret)
                    {
                        let distance = if matches!(key, VK_PRIOR | VK_NEXT) {
                            hit.lines.len().saturating_sub(1).max(1)
                        } else {
                            1
                        };
                        let target = if matches!(key, VK_UP | VK_PRIOR) {
                            n.saturating_sub(distance)
                        } else {
                            (n + distance).min(hit.lines.len() - 1)
                        };
                        if n != target {
                            let pos = hit.lines[target].nearest(hit.lines[n].pos(self.caret));
                            if s.is_char_boundary(pos) {
                                self.select(pos, shift);
                            }
                            return None;
                        }
                    }
                }
                let start = s[..self.caret].rfind('\n').map_or(0, |p| p + 1);
                let column = s[start..self.caret].chars().count();
                let next = if matches!(key, VK_UP | VK_PRIOR) {
                    if start == 0 {
                        return None;
                    }
                    s[..start - 1].rfind('\n').map_or(0, |p| p + 1)
                } else {
                    self.caret + s[self.caret..].find('\n')? + 1
                };
                let line = s[next..].split('\n').next().unwrap_or_default();
                self.select(
                    next + line
                        .char_indices()
                        .nth(column)
                        .map_or(line.len(), |(i, _)| i),
                    shift,
                );
            }
            VK_RETURN if matches!(item, Some(Item::Area(..))) => self.insert("\n"),
            _ => {}
        }
        None
    }

    fn hovered(&self, x: f32, y: f32) -> Option<usize> {
        self.hits
            .iter()
            .enumerate()
            .find(|(i, h)| {
                h.rect.contains(x, y)
                    && (self.clip.contains(x, y)
                        || (self.results.is_some()
                            && matches!(self.page.items[*i], Item::Input(..))))
            })
            .map(|(i, _)| i)
    }
    pub fn hand(&self, x: f32, y: f32) -> bool {
        if self.close.contains(x, y) {
            return true;
        }
        if self.busy {
            return false;
        }
        if self.menu.is_some() {
            return self.popup.contains(x, y);
        }
        self.hovered(x, y)
            .is_some_and(|i| match self.page.items[i] {
                Item::Select(..)
                | Item::Picker(..)
                | Item::Button(..)
                | Item::Check(..)
                | Item::Primary(..)
                | Item::Danger(..) => true,
                Item::Code(..) => self.hits[i].copy_rect().contains(x, y),
                _ => false,
            })
    }
    pub fn down(&mut self, x: f32, y: f32) -> Option<String> {
        self.drag_thumb = None;
        self.selecting = false;
        if self.close.contains(x, y) || !self.card.contains(x, y) {
            return Some("__close".into());
        }
        if self.busy {
            return None;
        }
        if let Some((i, _)) = self.menu.take() {
            if self.popup.contains(x, y) {
                let idx = ((y - self.popup.y) / 34.) as usize;
                if let Item::Select(_, current, options) = &self.page.items[i] {
                    if *current != idx {
                        return options.get(idx).map(|o| o.0.clone());
                    }
                }
            }
            return None;
        }
        if self.thumb.contains(x, y) {
            self.drag_thumb = Some(y - self.thumb.y);
            return None;
        }
        let i = self.hovered(x, y)?;
        if !can_focus(&self.page.items[i]) {
            return None;
        }
        if let Item::Code(text) = &self.page.items[i] {
            if self.hits[i].copy_rect().contains(x, y) {
                copy(text);
                return None;
            }
        }
        self.focus_on(i, false);
        if let Some(pos) = self.hits[i].nearest(x, y) {
            if self.text(i).is_some_and(|s| s.is_char_boundary(pos)) {
                self.select(pos, false);
                self.selecting = true;
            }
        }
        self.act(i)
    }
    pub fn drag(&mut self, x: f32, y: f32) {
        if self.busy {
            return;
        }
        if let Some(offset) = self.drag_thumb {
            let travel = (self.clip.h - self.thumb.h).max(1.);
            self.offset = self.max_offset * ((y - self.clip.y - offset) / travel).clamp(0., 1.);
        } else if self.selecting {
            if let Some(i) = self.focus {
                if let Some(pos) = self.hits.get(i).and_then(|h| h.nearest(x, y)) {
                    if self.text(i).is_some_and(|s| s.is_char_boundary(pos)) {
                        self.select(pos, true);
                    }
                }
            }
        }
    }
    pub fn scroll(&mut self, dy: f32) {
        self.menu = None;
        if let Some(i) = self.hover {
            if let Some(h) = self.hits.get(i) {
                if h.max_first > 0 {
                    let next = (h.first as f32 + (dy / LINE).round()).clamp(0., h.max_first as f32)
                        as usize;
                    if next != h.first {
                        self.first_line.insert(i, next);
                        return;
                    }
                }
            }
        }
        self.offset = (self.offset + dy).clamp(0., self.max_offset);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        c: &Canvas,
        t: Theme,
        w: f32,
        h: f32,
        mx: f32,
        my: f32,
        caret_visible: bool,
    ) {
        let title = &self.page.title;
        let archive = title == "Backups and export";
        let (width, pad) = if title.starts_with("Backup")
            || title.ends_with(" backup")
            || title == "Version history"
        {
            (500f32, 25.)
        } else if title == "Vault sync" {
            (480f32, 21.)
        } else {
            (470f32, 21.)
        };
        let width = width.min(w * 0.94);
        let cw = (width - 2. * pad).max(1.);
        let mut heading = wrap(c, title, cw - 42., 18., 600, false);
        heading.truncate(3);
        let top = pad + (heading.len() as f32 * 24.).max(32.) + 16.;
        let message = if self.busy { "Working…" } else { &self.error };
        let alerts = if message.is_empty() {
            Vec::new()
        } else {
            wrap(c, message, cw, 13., 400, false)
        };
        let footer = pad
            + if alerts.is_empty() {
                0.
            } else {
                12. + LINE * alerts.len().min(3) as f32
            };
        let mut rows = Vec::with_capacity(self.page.items.len());
        let (mut height, mut pinned) = (0f32, 0f32);
        for (i, item) in self.page.items.iter().enumerate() {
            let mut lines = Vec::new();
            let (row_height, lead) = match item {
                Item::Select(..) => (60., 25.),
                Item::Picker(..) => (99., 25.),
                Item::Input(_, label, ..) | Item::Area(_, label, ..) => {
                    let lead = if label.is_empty() { 0. } else { 25. };
                    let area = matches!(item, Item::Area(..));
                    if area {
                        lines = wrap(
                            c,
                            self.text(i).unwrap_or_default(),
                            cw - 20.,
                            13.,
                            400,
                            true,
                        );
                    }
                    (lead + if area { 176. } else { 38. }, lead)
                }
                Item::Code(s) => {
                    lines = wrap(c, s, cw - 20. - COPY, 13., 400, true);
                    (16. + LINE * lines.len().min(8) as f32, 0.)
                }
                Item::Qr(_) => (cw.min(220.), 0.),
                Item::Text(s) | Item::Label(s) | Item::Check(_, s, _) => {
                    let check = matches!(item, Item::Check(..));
                    let weight = if matches!(item, Item::Label(_)) {
                        600
                    } else {
                        400
                    };
                    lines = wrap(c, s, if check { cw - 28. } else { cw }, 14., weight, false);
                    (LINE * lines.len() as f32 + if check { 4. } else { 0. }, 0.)
                }
                Item::Button(_, s) | Item::Danger(_, s) | Item::Primary(_, s) => {
                    if self.results.is_none() && self.page.items.len() < 100 {
                        lines = wrap(c, s, cw - 24., 14., 400, false);
                    }
                    (LINE * lines.len().max(1) as f32 + 16., 0.)
                }
            };
            if archive
                && i > 0
                && cw >= 280.
                && matches!(item,Item::Button(id,_) if id=="history")
                && matches!(&self.page.items[i - 1], Item::Primary(..))
            {
                height -= row_height + GAP;
            }
            rows.push((height, row_height, lead, lines));
            height += row_height + GAP;
            if self.results.is_some() && matches!(item, Item::Input(..)) {
                pinned = height;
            }
        }
        let height = (height - GAP).max(0.);
        pinned = pinned.min(height);
        let limit = if self.results.is_some() {
            h * 0.50 + pinned
        } else {
            h * 0.65
        };
        let body = height.min(limit).min((h * 0.90 - top - footer).max(pinned));
        let card_h = top + body + footer;
        let x = ((w - width) * 0.5).round();
        let y = ((h - card_h) * 0.5).round();
        let left = x + pad;
        self.card = Rect::new(x, y, width, card_h);
        self.close = Rect::new(left + cw - 32., y + pad, 32., 32.);
        self.clip = Rect::new(
            left - 2.,
            y + top + pinned,
            cw + 4.,
            (body - pinned).max(0.),
        );
        self.max_offset = (height - body).max(0.);
        if self.reveal {
            let target = if self
                .focus
                .is_some_and(|i| matches!(self.page.items[i], Item::Input(..)))
            {
                self.results.or(self.focus)
            } else {
                self.focus
            };
            if let Some((row, row_h, ..)) = target.and_then(|i| rows.get(i)) {
                if *row < pinned + self.offset {
                    self.offset = *row - pinned;
                } else if row + row_h > self.offset + body {
                    self.offset = (row + row_h - body).min(*row - pinned);
                }
            }
        }
        self.offset = self.offset.clamp(0., self.max_offset);
        c.overlay(Rect::new(0., 0., w, h), 0, 0.52);
        c.round(self.card, 12., t.panel);
        c.border(self.card, 12., t.line, 1.);
        for (n, line) in heading.into_iter().enumerate() {
            c.text(
                left,
                y + pad + 4. + n as f32 * 24.,
                &title[line],
                18.,
                600,
                t.ink,
            );
        }
        let over_close = self.menu.is_none() && self.close.contains(mx, my);
        let close = c.button(self.close, over_close);
        if over_close {
            c.round(close, 6., t.hover);
        }
        let (cx, cy) = (close.x + close.w * 0.5, close.y + close.h * 0.5);
        let close_color = if over_close { t.strong } else { t.sub };
        c.line(cx - 4., cy - 4., cx + 4., cy + 4., close_color, 1.5);
        c.line(cx + 4., cy - 4., cx - 4., cy + 4., close_color, 1.5);
        for (n, line) in alerts.into_iter().take(3).enumerate() {
            let color = if self.busy {
                t.sub
            } else if t.id == 2 {
                0x97302e
            } else {
                0xffccaa
            };
            c.text(
                left,
                y + top + body + 12. + n as f32 * LINE,
                &message[line],
                13.,
                400,
                color,
            );
        }
        self.hits.clear();
        self.hits.resize_with(rows.len(), Hit::default);
        let mut clipped = false;
        for (i, (row, row_h, lead, lines)) in rows.into_iter().enumerate() {
            let fixed = row < pinned;
            if !fixed {
                if row + row_h < self.offset + pinned {
                    continue;
                }
                if row > self.offset + body {
                    break;
                }
                if !clipped {
                    // Keep the first and last buttons' animated edges inside
                    // the paint area without enlarging the scroll hit region.
                    let mut paint = self.clip;
                    if self.offset <= 0. {
                        paint.y -= 3.;
                        paint.h += 3.;
                    }
                    if self.offset >= self.max_offset {
                        paint.h += 3.;
                    }
                    c.clip(paint);
                    clipped = true;
                }
            }
            let row_y = y + top + row - if fixed { 0. } else { self.offset };
            let mut r = Rect::new(left, row_y + lead, cw, row_h - lead);
            if archive && cw >= 280. {
                match &self.page.items[i] {
                    Item::Primary(id, _) if id == "backup" => r.w = 113.,
                    Item::Button(id, _) if id == "history" => {
                        if i > 0 && matches!(self.page.items[i - 1], Item::Primary(..)) {
                            r.x += 123.;
                        }
                        r.w = 133.;
                    }
                    _ => {}
                }
            }
            self.hits[i].rect = r;
            let hot = !self.busy
                && self.menu.is_none()
                && r.contains(mx, my)
                && (fixed || self.clip.contains(mx, my));
            let focused = self.focus == Some(i);
            let item = &self.page.items[i];
            let r = match item {
                Item::Button(..)
                | Item::Primary(..)
                | Item::Danger(..)
                | Item::Select(..)
                | Item::Check(..) => c.button(r, hot),
                _ => r,
            };
            let left = r.x;
            let cw = r.w;
            match item {
                Item::Input(_, label, ..) | Item::Area(_, label, ..) | Item::Code(label) => {
                    if lead > 0. {
                        c.clip(Rect::new(left, row_y, cw, lead));
                        c.text(left, row_y, label, 13., 500, t.ink);
                        c.pop();
                    }
                    self.draw_field(
                        c,
                        t,
                        i,
                        lines,
                        mx,
                        my,
                        focused && caret_visible && !self.busy,
                    );
                }
                Item::Select(label, idx, options) => {
                    c.text(left, row_y, label, 13., 500, t.ink);
                    c.round(r, 6., t.input);
                    c.border(r, 6., if hot { t.accent } else { t.line }, 1.);
                    if let Some((_, choice)) = options.get(*idx) {
                        c.centered(r.inset(23., 0.), choice, 13., 400, t.ink);
                    }
                    let x = left + cw - 13.;
                    let cy = r.y + r.h * 0.5;
                    c.line(x - 4., cy - 2., x, cy + 2., t.ink, 1.4);
                    c.line(x, cy + 2., x + 4., cy - 2., t.ink, 1.4);
                }
                Item::Picker(_, label, path) => {
                    c.text(left, row_y, label, 13., 500, t.ink);
                    let box_r = Rect::new(left, r.y, cw, 34.);
                    c.round(box_r, 6., t.input);
                    c.border(box_r, 6., if hot { t.accent } else { t.line }, 1.);
                    let caption = path.as_deref().unwrap_or("Choose a folder…");
                    c.clip(Rect::new(left + 10., r.y, cw - 20., 34.));
                    c.text(
                        left + 10. - (c.measure(caption, 13., 400) - cw + 20.).max(0.),
                        r.y + 8.,
                        caption,
                        13.,
                        400,
                        if path.is_some() { t.ink } else { t.dim },
                    );
                    c.pop();
                    let choose = c.button(Rect::new(left, r.y + 41., 126., 33.), hot);
                    c.round(choose, 6., if hot { t.selected } else { t.hover });
                    c.centered(choose, "Choose folder", 14., 400, t.ink);
                }
                Item::Qr(_) => {
                    if let Some(code) = self.codes.get(&i) {
                        paint_qr(c, r, code);
                    } else {
                        c.text(
                            left,
                            row_y,
                            "This link is too long for a QR code.",
                            14.,
                            400,
                            t.sub,
                        );
                    }
                }
                Item::Check(id, text, _) => {
                    let row_y = r.y + (r.h - row_h) * 0.5;
                    let checked = self.fields.get(id).is_some_and(|v| v == "1");
                    let box_r = Rect::new(left + 1., row_y + 4., 16., 16.);
                    c.round(box_r, 4., if checked { t.fill } else { t.input });
                    c.border(box_r, 4., if hot { t.accent } else { t.sub }, 1.);
                    if checked {
                        c.line(
                            left + 5.,
                            row_y + 12.,
                            left + 8.,
                            row_y + 15.,
                            0xffffff,
                            1.8,
                        );
                        c.line(
                            left + 8.,
                            row_y + 15.,
                            left + 14.,
                            row_y + 9.,
                            0xffffff,
                            1.8,
                        );
                    }
                    for (n, line) in lines.into_iter().enumerate() {
                        c.text(
                            left + 25.,
                            row_y + 2. + n as f32 * LINE,
                            &text[line],
                            14.,
                            400,
                            t.ink,
                        );
                    }
                }
                Item::Label(s) | Item::Text(s) => {
                    let label = matches!(item, Item::Label(_));
                    for (n, line) in lines.into_iter().enumerate() {
                        c.text(
                            left,
                            row_y + n as f32 * LINE,
                            &s[line],
                            14.,
                            if label { 600 } else { 400 },
                            if label { t.ink } else { t.sub },
                        );
                    }
                }
                Item::Button(_, s) | Item::Primary(_, s) | Item::Danger(_, s) => {
                    let primary = matches!(item, Item::Primary(..));
                    let (bg, fg) = match item {
                        Item::Primary(..) => (t.fill, 0xffffff),
                        Item::Danger(..) if t.id == 2 => (0xfde3e3, 0x982423),
                        Item::Danger(..) => (0x3e2b2c, 0xffb6b6),
                        _ if self.results.is_some() => (
                            if self.results == Some(i) {
                                t.selected
                            } else if hot {
                                t.hover
                            } else {
                                t.panel
                            },
                            t.ink,
                        ),
                        _ => (if hot { t.selected } else { t.hover }, t.ink),
                    };
                    c.round(r, 6., bg);
                    if hot && (primary || matches!(item, Item::Danger(..))) {
                        c.border(r, 6., t.accent, 1.);
                    }
                    let label = r.inset(8., 0.);
                    let align = if self.results.is_some()
                        || lines.len() > 1
                        || matches!(item,Item::Button(id,_) if id.parse::<usize>().is_ok())
                    {
                        Canvas::left
                    } else {
                        Canvas::centered
                    };
                    if lines.is_empty() {
                        align(c, label, s, 14., 400, fg);
                    }
                    let y = label.y + (label.h - LINE * lines.len() as f32) * 0.5;
                    for (n, line) in lines.into_iter().enumerate() {
                        let bounds = Rect::new(label.x, y + n as f32 * LINE, label.w, LINE);
                        align(c, bounds, s[line].trim_end(), 14., 400, fg);
                    }
                }
            }
            if self.keyboard && focused {
                c.border(r, 6., t.accent, 1.5);
            }
        }
        if clipped {
            c.pop();
        }
        self.thumb = Rect::default();
        if self.max_offset > 0. {
            let size = (self.clip.h * self.clip.h / (self.clip.h + self.max_offset))
                .max(22.)
                .min(self.clip.h);
            let sy = self.clip.y + (self.clip.h - size) * self.offset / self.max_offset;
            self.thumb = Rect::new(left + cw + 4., sy, 12., size);
            c.round(
                Rect::new(left + cw + 8., sy, 5., size),
                2.5,
                if self.thumb.contains(mx, my) {
                    t.sub
                } else {
                    t.dim
                },
            );
        }
        if self.busy {
            c.overlay(
                Rect::new(left - 1., y + top - 1., cw + 2., body + 2.),
                t.panel,
                0.33,
            );
        }
        if let Some((i, selected)) = self.menu {
            if let Item::Select(_, _, options) = &self.page.items[i] {
                let field = self.hits[i].rect;
                let height = 34. * options.len() as f32;
                let y = (field.y + field.h + 7.).min(self.card.y + self.card.h - height - 12.);
                self.popup = Rect::new(field.x, y, field.w, height);
                let panel = Rect::new(field.x, y - 4., field.w, height + 8.);
                c.round(panel, 7., t.input);
                c.border(panel, 7., t.accent, 1.);
                c.clip(panel);
                for (n, (_, name)) in options.iter().enumerate() {
                    let row = Rect::new(field.x + 4., y + n as f32 * 34., field.w - 8., 34.);
                    let hot = row.contains(mx, my);
                    let row = c.button(row, hot);
                    if n == selected || hot {
                        c.round(row, 4., if hot { t.hover } else { t.selected });
                    }
                    c.centered(
                        row.inset(8., 0.),
                        name,
                        13.,
                        400,
                        if n == selected { t.accent } else { t.ink },
                    );
                }
                c.pop();
            }
        }
        self.hover = self.hovered(mx, my);
        self.reveal = false;
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_field(
        &mut self,
        c: &Canvas,
        t: Theme,
        i: usize,
        mut lines: Vec<Range<usize>>,
        mx: f32,
        my: f32,
        caret_visible: bool,
    ) {
        let item = &self.page.items[i];
        let secret = matches!(item, Item::Input(_, _, _, true));
        let mono = matches!(item, Item::Area(..) | Item::Code(_));
        let code = matches!(item, Item::Code(_));
        let focused = self.focus == Some(i);
        let source = self.text(i).unwrap_or_default();
        let r = self.hits[i].rect;
        c.round(r, 6., t.input);
        c.border(
            r,
            6.,
            if focused && !self.busy {
                t.accent
            } else {
                t.line
            },
            1.,
        );
        let size = if mono { 13. } else { 14. };
        let inner = Rect::new(
            r.x + 9.,
            r.y + 8.,
            r.w - 18. - if code { COPY } else { 0. },
            r.h - 16.,
        );
        let mask = if secret {
            "•".repeat(source.graphemes(true).count())
        } else {
            String::new()
        };
        if lines.is_empty() {
            lines.push(0..source.len());
        }
        let visible = ((inner.h / LINE) as usize).max(1);
        let limit = lines.len().saturating_sub(visible);
        let current = lines
            .partition_point(|r| r.start <= self.caret)
            .saturating_sub(1);
        let mut first = self
            .first_line
            .get(&i)
            .copied()
            .unwrap_or_default()
            .min(limit);
        if focused && self.reveal {
            first = first
                .max((current + 1).saturating_sub(visible))
                .min(current);
        }
        let last = (first + visible).min(lines.len());
        let mut hit = Hit {
            rect: r,
            first,
            max_first: limit,
            ..Hit::default()
        };
        c.clip(inner);
        if let Item::Input(id, _, _, _) = item {
            let hint = match id.as_str() {
                "link" => "Paste your link here",
                "endpoint" => "https://notes.example.org",
                "key" => "Server owner key",
                "passphrase" => "At least 12 characters",
                _ => "",
            };
            if source.is_empty() && !hint.is_empty() {
                c.text(inner.x + 1., inner.y + 1., hint, 14., 400, t.dim);
            }
        }
        let selection = self.selection();
        // Include a line just outside either edge for arrow keys and drag selection.
        for n in first.saturating_sub(1)..(last + 1).min(lines.len()) {
            let range = lines[n].clone();
            let value = if secret {
                mask.as_str()
            } else {
                &source[range.clone()]
            };
            let mut advances = c.advances(value, size, 400, false, mono);
            if secret {
                for ((offset, _), (index, glyph)) in
                    advances.iter_mut().zip(source.grapheme_indices(true))
                {
                    *offset = index + glyph.len();
                }
            }
            let mut line = TextLine {
                range,
                x: inner.x + 1.,
                y: inner.y + 1. + (n as f32 - first as f32) * LINE,
                advances,
            };
            if focused && !mono {
                line.x -= (line.pos(self.caret) - inner.x - inner.w + 2.).max(0.);
            }
            if n >= first && n < last {
                if focused
                    && !selection.is_empty()
                    && selection.start <= line.range.end
                    && selection.end > line.range.start
                {
                    let a = line.pos(selection.start);
                    let b = line.pos(selection.end);
                    c.fill(Rect::new(a, line.y - 1., (b - a).max(2.), LINE), t.fill);
                }
                c.styled(line.x, line.y, value, size, 400, t.ink, false, mono);
                if caret_visible && !code && current == n {
                    let x = line.pos(self.caret);
                    c.line(x, line.y, x, line.y + 18., t.ink, 1.);
                }
            }
            hit.lines.push(line);
        }
        c.pop();
        if limit > 0 {
            let size = (inner.h * visible as f32 / lines.len() as f32).max(12.);
            let sy = inner.y + (inner.h - size) * first as f32 / limit as f32;
            c.round(Rect::new(r.x + r.w - 6., sy, 3., size), 1.5, t.dim);
        }
        if code {
            let copy = hit.copy_rect();
            let hot = !self.busy && self.menu.is_none() && copy.contains(mx, my);
            let visual = c.button(Rect::new(copy.x + 1., copy.y + 5., COPY - 10., 26.), hot);
            if hot {
                c.round(visual, 5., t.hover);
            }
            c.centered(visual, "Copy", 13., 500, t.accent);
        }
        self.first_line.insert(i, first);
        self.hits[i] = hit;
    }
}

// Keep line boundaries in the original text so selection and clipboard contents
// never include soft wraps. Use the same shaped clusters as the painted text.
fn wrap(c: &Canvas, s: &str, width: f32, size: f32, weight: u16, mono: bool) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut base = 0;
    for paragraph in s.split('\n') {
        let mut start = 0;
        if c.width(paragraph, size, weight, false, mono) > width {
            let (mut indent, mut prev, mut prev_w) = (0., 0, 0.);
            let mut space = None;
            for (end, advance) in c.advances(paragraph, size, weight, false, mono) {
                if advance - indent > width && prev > start {
                    let (at, x) = space.take().unwrap_or((prev, prev_w));
                    out.push(base + start..base + at);
                    start = at;
                    indent = x;
                    if advance - indent > width && prev > start {
                        out.push(base + start..base + prev);
                        start = prev;
                        indent = prev_w;
                    }
                }
                if !mono && paragraph[prev..end].ends_with(char::is_whitespace) {
                    space = Some((end, advance));
                }
                (prev, prev_w) = (end, advance);
            }
        }
        out.push(base + start..base + paragraph.len());
        base += paragraph.len() + 1;
    }
    out
}

fn paint_qr(c: &Canvas, r: Rect, code: &QrCode) {
    let n = code.width();
    let scale = (r.w.min(r.h) / (n + 8) as f32).floor().max(1.);
    let size = scale * (n + 8) as f32;
    let x = (r.x + (r.w - size) * 0.5).round();
    let y = (r.y + (r.h - size) * 0.5).round();
    c.fill(Rect::new(x, y, size, size), 0xffffff);
    for row in 0..n {
        let mut left = 0;
        for col in 0..=n {
            if col == n || code[(col, row)] == Color::Light {
                if col > left {
                    c.fill(
                        Rect::new(
                            x + (left + 4) as f32 * scale,
                            y + (row + 4) as f32 * scale,
                            (col - left) as f32 * scale,
                            scale,
                        ),
                        0,
                    );
                }
                left = col + 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Item::*;
    fn dialog(items: Vec<Item>) -> Dialog {
        Dialog::new(Page::new("Test", items))
    }
    fn input(id: &str, s: &str) -> Item {
        Input(id.into(), String::new(), s.into(), false)
    }
    #[test]
    fn dropdown_preserves_form_on_cancel_and_commits_only_a_changed_choice() {
        let mut d = dialog(vec![
            Select(
                "Destination".into(),
                0,
                vec![
                    ("folder".into(), "Folder".into()),
                    ("drive".into(), "Drive".into()),
                ],
            ),
            input("folderId", "ABC"),
        ]);
        d.key(VK_TAB.into(), false, true);
        assert!(d.key(VK_RETURN.into(), false, false).is_none());
        d.key(VK_DOWN.into(), false, false);
        assert!(d.key(VK_ESCAPE.into(), false, false).is_none());
        assert_eq!(d.fields["folderId"], "ABC");
        d.key(VK_SPACE.into(), false, false);
        d.key(VK_UP.into(), false, false);
        assert_eq!(
            d.key(VK_RETURN.into(), false, false).as_deref(),
            Some("drive")
        );
    }

    #[test]
    fn switcher_preserves_focus_and_selection_on_refresh() {
        let mut d = dialog(vec![input("query", "")]);
        let rows = vec![("a".into(), "A".into()), ("b".into(), "B".into())];
        d.set_results(rows.clone());
        d.insert("λ");
        d.key(VK_DOWN.into(), false, false);
        d.set_results(rows);
        assert_eq!(d.fields["query"], "λ");
        assert_eq!(d.key(VK_RETURN.into(), false, false).as_deref(), Some("b"));
        d.set_results(Vec::new());
        assert_eq!(d.key(VK_RETURN.into(), false, false), None);
    }
    #[test]
    fn graphemes_and_readonly_content() {
        let mut d = dialog(vec![input("name", "existing"), Code("read only".into())]);
        d.insert("a👩‍💻e\u{301}");
        d.key(VK_BACK.into(), false, false);
        assert_eq!(d.fields["name"], "a👩‍💻");
        d.key(VK_LEFT.into(), false, true);
        d.insert("é");
        assert_eq!(d.fields["name"], "aé");
        d.key(VK_TAB.into(), false, false);
        d.key(VK_A.into(), true, false);
        d.insert("overwrite");
        assert_eq!(d.text(1), Some("read only"));
    }
    #[test]
    fn confirmation_and_busy_state() {
        let mut d = dialog(vec![
            input("path", ""),
            Check("consent".into(), "Consent".into(), false),
            Danger("delete".into(), "Delete".into()),
            Primary("save".into(), "Save".into()),
        ]);
        assert_eq!(
            d.key(VK_RETURN.into(), false, false).as_deref(),
            Some("save")
        );
        d.key(VK_TAB.into(), false, false);
        d.key(VK_SPACE.into(), false, false);
        assert_eq!(d.fields["consent"], "1");
        d.busy = true;
        assert_eq!(d.key(VK_RETURN.into(), false, false), None);
        d.key(VK_SPACE.into(), false, false);
        assert_eq!(d.fields["consent"], "1");
        assert_eq!(
            d.key(VK_ESCAPE.into(), false, false).as_deref(),
            Some("__close")
        );
    }
    #[test]
    fn multiline_input_and_default_submit() {
        let mut d = dialog(vec![
            Area("body".into(), "Body".into(), String::new()),
            Primary("save".into(), "Save".into()),
        ]);
        d.insert("a\r\nb");
        d.key(VK_RETURN.into(), false, false);
        d.insert("c");
        assert_eq!(d.fields["body"], "a\nb\nc");
        assert_eq!(
            d.key(VK_RETURN.into(), true, false).as_deref(),
            Some("save")
        );
    }
}
