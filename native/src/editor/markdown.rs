//! Inline marks keep source-byte offsets throughout preview, selection and editing.
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::ops::Range;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Flow {
    #[default]
    Prose,
    Header,
    Fence(u8, usize),
    HtmlBlock,
    Html(&'static str),
}

impl Flow {
    pub(super) fn initial(doc: &str) -> Self {
        let mut lines = doc.split('\n');
        if lines
            .next()
            .is_some_and(|s| s.trim_start_matches('\u{feff}').trim_end() == "---")
            && lines.any(|s| s.trim_end() == "---")
        {
            Self::Header
        } else {
            Self::Prose
        }
    }

    pub(super) fn next(self, s: &str, first: bool) -> Self {
        let rest = s.trim_start_matches(' ');
        let indented = s.len() - rest.len() >= 4;
        match self {
            Self::Header if !first && s.trim_end() == "---" => Self::Prose,
            Self::Fence(byte, width) if !indented => {
                let close = rest.trim_end().as_bytes();
                if close.len() >= width && close.iter().all(|&b| b == byte) {
                    Self::Prose
                } else {
                    self
                }
            }
            Self::HtmlBlock if s.trim().is_empty() => Self::Prose,
            Self::Html(end) if s.to_ascii_lowercase().contains(end) => Self::Prose,
            Self::Prose if !indented => {
                if let Some(byte @ (b'`' | b'~')) = rest.as_bytes().first().copied() {
                    let width = rest.bytes().take_while(|&b| b == byte).count();
                    if width >= 3 && (byte != b'`' || !rest[width..].contains('`')) {
                        return Self::Fence(byte, width);
                    }
                }
                if let Some(at) = s.rfind("<!--") {
                    if !s[at..].contains("-->")
                        && !escaped(s, at)
                        && !Parser::new(s)
                            .into_offset_iter()
                            .any(|(ev, r)| matches!(ev, Event::Code(_)) && r.contains(&at))
                    {
                        return Self::Html("-->");
                    }
                }
                if rest.starts_with('<')
                    && matches!(Parser::new(s).next(), Some(Event::Start(Tag::HtmlBlock)))
                {
                    let lower = rest.to_ascii_lowercase();
                    for (tag, end) in [
                        ("<pre", "</pre>"),
                        ("<script", "</script>"),
                        ("<style", "</style>"),
                        ("<textarea", "</textarea>"),
                    ] {
                        if lower.strip_prefix(tag).is_some_and(|tail| {
                            tail.is_empty()
                                || tail.starts_with('>')
                                || tail.starts_with(char::is_whitespace)
                        }) {
                            return if lower.contains(end) {
                                Self::Prose
                            } else {
                                Self::Html(end)
                            };
                        }
                    }
                    for (tag, end) in [
                        ("<!--", "-->"),
                        ("<?", "?>"),
                        ("<![CDATA[", "]]>"),
                        ("<!", ">"),
                    ] {
                        if rest.starts_with(tag) {
                            return if rest.contains(end) {
                                Self::Prose
                            } else {
                                Self::Html(end)
                            };
                        }
                    }
                    // Block-level HTML remains opaque up to the next blank line.
                    return Self::HtmlBlock;
                }
                self
            }
            _ => self,
        }
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Debug)]
pub(super) struct Style(pub u16);
pub(super) const HIDDEN: u16 = 1;
pub(super) const SYNTAX: u16 = 2;
pub(super) const STRONG: u16 = 4;
pub(super) const ITALIC: u16 = 8;
pub(super) const STRIKE: u16 = 16;
pub(super) const INLINE_CODE: u16 = 32;
pub(super) const WIKI: u16 = 64;
pub(super) const BULLET: u16 = 128;
pub(super) const TASK: u16 = 256;
pub(super) const URL: u16 = 512;
impl Style {
    pub(super) fn has(self, mask: u16) -> bool {
        self.0 & mask != 0
    }
}
#[derive(Debug)]
pub(super) struct Wiki {
    pub whole: Range<usize>,
    pub target: Range<usize>,
}
#[derive(Debug, Default)]
pub(super) struct Markup {
    pub heading: u8,
    pub quote: bool,
    pub block: bool,
    pub rule: bool,
    pub wiki: Vec<Wiki>,
    pub runs: Vec<(Range<usize>, Style)>,
    ignored: Vec<Range<usize>>,
}
impl Markup {
    pub(super) fn link_at(&self, at: usize) -> Option<&Wiki> {
        self.wiki
            .iter()
            .find(|l| l.whole.contains(&at))
            .or_else(|| self.wiki.iter().find(|l| l.whole.end == at))
    }
    pub(super) fn excluded(&self, pos: usize) -> bool {
        self.block || self.ignored.iter().any(|r| r.contains(&pos))
    }
}

#[derive(Default)]
struct Marks(Vec<(usize, u16, bool)>);
impl Marks {
    fn add(&mut self, r: Range<usize>, flag: u16) {
        if !r.is_empty() {
            self.0.push((r.start, flag, true));
            self.0.push((r.end, flag, false));
        }
    }
    fn finish(mut self, out: &mut Markup, end: usize) {
        self.0.sort_unstable();
        let mut start = 0;
        let mut mask = 0;
        // Multiple delimiters can apply the same flag in nested Markdown.
        let mut counts = [0usize; 16];
        for (at, flag, on) in self.0 {
            if at > start && mask & HIDDEN == 0 {
                out.runs.push((start..at, Style(mask)))
            }
            let count = &mut counts[flag.trailing_zeros() as usize];
            if on {
                *count += 1;
                mask |= flag
            } else {
                *count -= 1;
                if *count == 0 {
                    mask &= !flag
                }
            }
            start = at;
        }
        if end > start && mask & HIDDEN == 0 {
            out.runs.push((start..end, Style(mask)))
        }
    }
}

pub(super) fn escaped(line: &str, offset: usize) -> bool {
    line[..offset]
        .bytes()
        .rev()
        .take_while(|&c| c == b'\\')
        .count()
        % 2
        != 0
}

fn links(s: &str, out: &mut Markup, marks: &mut Marks, syntax: u16) {
    let mut offset = 0;
    let mut blocked = 0;
    while let Some(i) = s[offset..].find("[[") {
        let start = offset + i;
        offset = start + 2;
        let Some(n) = s[offset..].find(['[', ']']) else {
            break;
        };
        let close = offset + n;
        if !s[close..].starts_with("]]") {
            continue;
        }
        offset = close + 2;
        while blocked < out.ignored.len() && out.ignored[blocked].end <= start {
            blocked += 1
        }
        if escaped(s, start) || out.ignored.get(blocked).is_some_and(|r| r.start < offset) {
            continue;
        }
        let inside = &s[start + 2..close];
        let (name, label) = inside.split_once('|').unwrap_or((inside, ""));
        if name.trim().is_empty() {
            continue;
        }
        let target = start + 2..start + 2 + name.len();
        let display = if label.is_empty() {
            target.clone()
        } else {
            close - label.len()..close
        };
        marks.add(start..display.start, syntax);
        marks.add(display.end..offset, syntax);
        marks.add(display, WIKI);
        out.wiki.push(Wiki {
            whole: start..offset,
            target,
        });
    }
}

pub(super) fn setext(s: &str) -> u8 {
    let s = s.trim();
    if s.is_empty() {
        0
    } else if s.bytes().all(|b| b == b'=') {
        1
    } else if s.bytes().all(|b| b == b'-') {
        2
    } else {
        0
    }
}

/// Called only when a logical line needs a new layout or an explicit keyboard action.
pub(super) fn parse(s: &str, flow: Flow, editing: bool, source: bool) -> Markup {
    let mut out = Markup::default();
    let mut marks = Marks::default();
    let raw = source || editing;
    let syntax = if raw { SYNTAX } else { HIDDEN };
    out.block = flow != Flow::Prose;
    if !out.block && !s.is_empty() {
        let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
        for (ev, r) in Parser::new_ext(s, options).into_offset_iter() {
            match ev {
                Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock) => {
                    out.block = true;
                    break;
                }
                Event::Html(_) | Event::InlineHtml(_) => out.ignored.push(r),
                Event::Code(_) => {
                    out.ignored.push(r.clone());
                    if !source {
                        let n = s[r.clone()].bytes().take_while(|&b| b == b'`').count();
                        if n > 0 && r.len() >= n * 2 {
                            marks.add(r.start..r.start + n, syntax);
                            marks.add(r.end - n..r.end, syntax);
                        }
                        marks.add(r, INLINE_CODE);
                    }
                }
                _ if source => {}
                Event::Start(Tag::Heading { level, .. }) => {
                    out.heading = level as u8;
                    let n = s[r.clone()].bytes().take_while(|&b| b == b'#').count();
                    if n > 0 {
                        let end = r.start + n;
                        let space = usize::from(!raw && s[end..].starts_with(' '));
                        marks.add(r.start..end + space, syntax);
                        let tail = s[..r.end].trim_end();
                        let trim = tail.trim_end_matches('#');
                        if trim.len() >= end && trim.ends_with(char::is_whitespace) {
                            marks.add(trim.len()..tail.len(), syntax)
                        }
                    }
                }
                Event::Start(Tag::BlockQuote(_)) => {
                    out.quote = true;
                    if s[r.clone()].starts_with('>') {
                        let end = r.start + 1;
                        marks.add(
                            r.start..end + usize::from(!raw && s[end..].starts_with(' ')),
                            syntax,
                        );
                    }
                }
                Event::Start(tag @ (Tag::Strong | Tag::Emphasis | Tag::Strikethrough)) => {
                    let (kind, amount) = match tag {
                        Tag::Strong => (STRONG, 2),
                        Tag::Emphasis => (ITALIC, 1),
                        _ => (STRIKE, if s[r.clone()].starts_with("~~") { 2 } else { 1 }),
                    };
                    if r.len() >= 2 * amount
                        && s.is_char_boundary(r.start + amount)
                        && s.is_char_boundary(r.end - amount)
                    {
                        marks.add(r.start..r.start + amount, syntax);
                        marks.add(r.end - amount..r.end, syntax);
                        marks.add(r, kind);
                    }
                }
                Event::Start(Tag::Item) => {
                    let rest = &s[r.start..];
                    if rest.starts_with(['-', '+', '*']) {
                        let after = rest[1..].trim_start();
                        let task = after.starts_with("[ ]")
                            || after.starts_with("[x]")
                            || after.starts_with("[X]");
                        let kind = if raw {
                            SYNTAX
                        } else if task {
                            HIDDEN
                        } else {
                            BULLET
                        };
                        marks.add(r.start..r.start + 1, kind);
                    }
                }
                Event::TaskListMarker(_) if !raw && r.len() == 3 => marks.add(r, TASK),
                Event::Rule if !raw => out.rule = true,
                Event::Start(Tag::Link { dest_url, .. }) if !dest_url.is_empty() => {
                    if let Some(from) = s[r.clone()].rfind(dest_url.as_ref()) {
                        marks.add(r.start + from..r.start + from + dest_url.len(), URL);
                    }
                }
                _ => {}
            }
        }
    }
    if out.block {
        if !s.is_empty() {
            out.runs.push((0..s.len(), Style(0)))
        }
    } else {
        if s.contains("[[") {
            links(s, &mut out, &mut marks, syntax)
        }
        marks.finish(&mut out, s.len())
    }
    out
}
