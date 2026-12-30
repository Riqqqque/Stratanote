//! Rebuildable index for local and shared Markdown workspaces.
//! Source ranges are UTF-8 byte offsets, so renames preserve whitespace,
//! line endings, fragments and display aliases.
use pulldown_cmark::{Event, Parser, Tag};
use regex::Regex;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ops::Range,
    sync::{Arc, LazyLock},
};

fn stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((base, ext)) if ext.eq_ignore_ascii_case("md") => base,
        _ => name,
    }
}

fn target_name(inner: &str) -> &str {
    inner.split(['#', '|']).next().unwrap_or_default().trim()
}

fn relative(name: &str) -> bool {
    ["./", "../", ".\\", "..\\"]
        .iter()
        .any(|&prefix| name.starts_with(prefix))
}

/// Qualified names are vault relative. Only ./ and ../ use the referring folder.
pub fn creation_path(from: &str, target: &str) -> Option<String> {
    let name = target_name(target).replace('\\', "/");
    if matches!(name.rsplit('/').next(), Some("" | "." | "..")) {
        return None;
    }
    let mut parts = Vec::new();
    if relative(&name) {
        if let Some((dir, _)) = from.rsplit_once('/') {
            parts.extend(dir.split('/'));
        }
    }
    for part in name.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                parts.pop()?;
            }
            _ if part.starts_with('.')
                || part.ends_with([' ', '.'])
                || part
                    .chars()
                    .any(|c| c.is_control() || "<>:\"?*[]".contains(c)) =>
            {
                return None
            }
            _ => parts.push(part),
        }
    }
    let mut result = parts.join("/");
    if result.is_empty() {
        return None;
    }
    result.truncate(stem(&result).len());
    result.push_str(".md");
    Some(result)
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
enum Key {
    Path(Box<str>),
    Title(Box<str>),
}

impl Key {
    fn path(path: &str) -> Self {
        Self::Path(stem(path).to_lowercase().into_boxed_str())
    }

    fn title(name: &str) -> Self {
        Self::Title(name.to_lowercase().into_boxed_str())
    }

    fn resolve(from: &str, target: &str) -> Option<Self> {
        let name = target_name(target);
        if name.is_empty() {
            return target
                .trim_start()
                .starts_with('#')
                .then(|| Self::path(from));
        }
        if name.contains(['/', '\\']) {
            return creation_path(from, name).map(|p| Self::path(&p));
        }
        Some(Self::title(stem(name)))
    }
}

fn frontmatter(text: &str) -> &str {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    if first.trim_start_matches('\u{feff}').trim_end() != "---" {
        return "";
    }
    let mut end = first.len();
    for line in lines {
        end += line.len();
        if line.trim_end() == "---" {
            return &text[..end];
        }
    }
    ""
}

fn note_keys(path: &str, header: &str) -> Box<[Key]> {
    let mut keys = vec![
        Key::path(path),
        Key::title(stem(path.rsplit('/').next().unwrap_or_default())),
    ];
    // Parse only the simple scalar and list forms supported by Stratanote.
    let mut add = |alias: &str| {
        let name = alias.trim();
        let name = if name.len() >= 2
            && (name.starts_with('"') && name.ends_with('"')
                || name.starts_with('\'') && name.ends_with('\''))
        {
            name[1..name.len() - 1].trim()
        } else {
            name
        };
        if !name.is_empty() {
            keys.push(Key::title(name));
        }
    };
    let mut in_list = false;
    for line in header.lines() {
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("alias") || key.eq_ignore_ascii_case("aliases") {
                let value = value.trim();
                in_list = value.is_empty();
                if let Some(list) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
                    list.split(',').for_each(&mut add);
                } else {
                    add(value);
                }
                continue;
            }
        }
        if in_list {
            if let Some(value) = line
                .trim_start()
                .strip_prefix('-')
                .filter(|v| v.starts_with(char::is_whitespace))
            {
                add(value);
            } else if !line.trim().is_empty() {
                in_list = false;
            }
        }
    }
    // Usually just a path and title. Keep a compact sorted set for header edits.
    keys.sort_unstable();
    keys.dedup();
    keys.into_boxed_slice()
}

struct Link {
    key: Key,
    name: Range<usize>,
}

struct Entry {
    keys: Box<[Key]>,
    links: Box<[Link]>,
    searchable: Box<str>,
}

fn parse(path: &str, text: &str) -> Entry {
    let meta = frontmatter(text);
    let body = &text[meta.len()..];
    let mut searchable = path.to_lowercase();
    searchable.push('\n');
    if text.contains("](data:image/") {
        for line in text.split_inclusive('\n') {
            if let Some((alt, _)) = line
                .strip_prefix("![")
                .and_then(|s| s.split_once("](data:image/"))
            {
                searchable.push_str(&alt.to_lowercase());
                searchable.push('\n');
            } else {
                searchable.push_str(&line.to_lowercase());
            }
        }
    } else {
        searchable.push_str(&text.to_lowercase());
    }
    Entry {
        keys: note_keys(path, meta),
        links: parse_links(path, body, meta.len()).into_boxed_slice(),
        searchable: searchable.into_boxed_str(),
    }
}

fn parse_links(path: &str, body: &str, offset: usize) -> Vec<Link> {
    static WIKI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\[[^\[\]\r\n]+\]\]").unwrap());
    let mut links = Vec::new();
    if !body.contains("[[") {
        return links;
    }

    let mut ignored = Vec::new();
    if body.contains(['~', '<', '`', '\t']) || body.contains("    ") {
        for (event, span) in Parser::new(body).into_offset_iter() {
            if matches!(
                event,
                Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock)
                    | Event::Code(_)
                    | Event::InlineHtml(_)
            ) {
                ignored.push(span);
            }
        }
    }
    let mut ignore = ignored.iter().peekable();
    for hit in WIKI.find_iter(body) {
        while ignore.peek().is_some_and(|span| span.end <= hit.start()) {
            ignore.next();
        }
        if ignore.peek().is_some_and(|span| span.start < hit.end()) {
            continue;
        }
        let escapes = body[..hit.start()]
            .bytes()
            .rev()
            .take_while(|c| *c == b'\\')
            .count();
        if escapes % 2 == 1 {
            continue;
        }
        let inner = &body[hit.start() + 2..hit.end() - 2];
        let name = target_name(inner);
        if name.is_empty() {
            continue;
        }
        if let Some(key) = Key::resolve(path, name) {
            let start = offset + hit.start() + 2 + (inner.len() - inner.trim_start().len());
            links.push(Link {
                key,
                name: start..start + name.len(),
            });
        }
    }
    links
}

/// A graph edit must produce a real edge, never silently append to a code block.
pub(crate) fn can_append_link(source: &str, text: &str, link: &str) -> bool {
    let after = format!("{text}\n\n{link}");
    let start = after.len() - link.len();
    parse_links(source, &after, 0)
        .last()
        .is_some_and(|l| l.name.start >= start)
}

// A unique title, path, or backlink needs just a pointer to the indexed path.
// Keep tree ordering and logarithmic updates for popular links and duplicates.
#[derive(Debug, Eq, PartialEq)]
enum Paths {
    One(Arc<str>),
    Many(BTreeSet<Arc<str>>),
}

impl Paths {
    fn single(&self) -> Option<&str> {
        match self {
            Self::One(path) => Some(path),
            Self::Many(_) => None,
        }
    }

    fn iter(&self) -> impl Iterator<Item = &str> {
        let many = match self {
            Self::One(_) => None,
            Self::Many(paths) => Some(paths),
        };
        self.single()
            .into_iter()
            .chain(many.into_iter().flatten().map(AsRef::as_ref))
    }
}

type Registry = HashMap<Key, Paths>;

fn register(map: &mut Registry, key: &Key, path: &Arc<str>) {
    let Some(bucket) = map.get_mut(key) else {
        map.insert(key.clone(), Paths::One(path.clone()));
        return;
    };
    match bucket {
        Paths::One(first) => {
            if *first != *path {
                *bucket = Paths::Many(BTreeSet::from([first.clone(), path.clone()]));
            }
        }
        Paths::Many(paths) => {
            paths.insert(path.clone());
        }
    }
}

fn unregister(map: &mut Registry, key: &Key, path: &str) {
    let Some(bucket) = map.get_mut(key) else {
        return;
    };
    match bucket {
        Paths::One(first) if &**first == path => {
            map.remove(key);
        }
        Paths::One(_) => {}
        Paths::Many(paths) => {
            if paths.remove(path) && paths.len() == 1 {
                *bucket = Paths::One(paths.pop_first().unwrap());
            }
        }
    }
}

/// Use set and remove for mutations. References point to lookup keys so a new
/// alias or duplicate name changes their resolution without reparsing sources.
#[derive(Default)]
pub struct Index {
    pub notes: BTreeMap<String, String>,
    pub topology: u64,
    entries: BTreeMap<Arc<str>, Entry>,
    targets: Registry,
    sources: Registry,
}

impl Index {
    pub(crate) fn wiki_link(
        &self,
        source: &str,
        target: &str,
        label: &str,
    ) -> Result<String, String> {
        if source == target || !self.notes.contains_key(source) || !self.notes.contains_key(target)
        {
            return Err("Choose two different notes in this notebook.".into());
        }
        if target.contains(['[', ']', '#', '|', '\n', '\r']) {
            return Err("Rename the destination to remove special link characters.".into());
        }
        if label.contains(['[', ']', '|', '\n', '\r']) {
            return Err(
                "Select plain text on one line or place the cursor where the link should go."
                    .into(),
            );
        }
        let name = stem(target);
        // An alias or duplicate title can shadow a root-level file.
        let mut key = if stem(name) != name {
            target.into()
        } else {
            name.to_owned()
        };
        if self.resolve(source, &key) != [target] {
            key = format!("/{target}");
        }
        if self.resolve(source, &key) != [target] {
            return Err("This path is ambiguous. Rename the destination first.".into());
        }
        Ok(if label.is_empty() {
            format!("[[{key}]]")
        } else {
            format!("[[{key}|{label}]]")
        })
    }

    pub fn set(&mut self, path: &str, text: &str) {
        self.set_text(path, Cow::Borrowed(text))
    }

    pub fn set_owned(&mut self, path: &str, text: String) {
        self.set_text(path, Cow::Owned(text))
    }

    fn set_text(&mut self, path: &str, text: Cow<'_, str>) {
        if self
            .notes
            .get(path)
            .is_some_and(|previous| previous == &*text)
        {
            return;
        }
        let entry = parse(path, &text);
        let (shared, previous) = match self.entries.get_key_value(path) {
            Some((key, entry)) => (key.clone(), Some(entry)),
            None => (Arc::from(path), None),
        };
        // Ordinary prose edits update the search text and byte ranges only.
        // The graph also shows original unresolved names, including their case.
        if !previous.is_some_and(|old| {
            old.keys == entry.keys
                && old.links.len() == entry.links.len()
                && old.links.iter().zip(&entry.links).all(|(a, b)| {
                    a.key == b.key && self.notes[path][a.name.clone()] == text[b.name.clone()]
                })
        }) {
            self.topology = self.topology.wrapping_add(1);
        }
        if let Some(previous) = previous {
            for key in &previous.keys {
                if entry.keys.binary_search(key).is_err() {
                    unregister(&mut self.targets, key, path);
                }
            }
        }
        for key in &entry.keys {
            if !previous.is_some_and(|old| old.keys.binary_search(key).is_ok()) {
                register(&mut self.targets, key, &shared);
            }
        }
        // Most prose edits only move the source ranges, leaving references intact.
        if !previous.is_some_and(|old| {
            old.links
                .iter()
                .map(|l| &l.key)
                .eq(entry.links.iter().map(|l| &l.key))
        }) {
            if let Some(old) = previous {
                for link in &old.links {
                    unregister(&mut self.sources, &link.key, path);
                }
            }
            for link in &entry.links {
                register(&mut self.sources, &link.key, &shared);
            }
        }
        self.entries.insert(shared, entry);
        self.notes.insert(path.to_owned(), text.into_owned());
    }

    pub fn remove(&mut self, path: &str) {
        if let Some(entry) = self.entries.remove(path) {
            self.topology = self.topology.wrapping_add(1);
            for key in &entry.keys {
                unregister(&mut self.targets, key, path);
            }
            for link in &entry.links {
                unregister(&mut self.sources, &link.key, path);
            }
        }
        self.notes.remove(path);
    }

    pub fn resolve(&self, from: &str, target: &str) -> Vec<String> {
        Key::resolve(from, target)
            .and_then(|key| self.targets.get(&key))
            .map(|hits| hits.iter().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn unique(&self, key: &Key) -> Option<&str> {
        self.targets.get(key)?.single()
    }

    pub fn backlinks(&self, path: &str) -> Vec<String> {
        let mut result: BTreeSet<&str> = BTreeSet::new();
        if let Some(entry) = self.entries.get(path) {
            for key in &entry.keys {
                if self.unique(key) == Some(path) {
                    if let Some(sources) = self.sources.get(key) {
                        result.extend(sources.iter());
                    }
                }
            }
        }
        result.into_iter().map(str::to_owned).collect()
    }

    /// Return a short source excerpt as prefix, highlighted target and suffix.
    pub fn mention(&self, source: &str, path: &str) -> Option<(String, String, String)> {
        let hit = self
            .entries
            .get(source)?
            .links
            .iter()
            .find(|link| self.unique(&link.key) == Some(path))?;
        let text = self.notes.get(source)?;
        let before = text[..hit.name.start].rsplit('\n').next()?;
        let after = text[hit.name.end..].split(['\n', '\r']).next()?;
        let start = before.char_indices().rev().nth(77).map_or(0, |(i, _)| i);
        let stop = after.char_indices().nth(78).map_or(after.len(), |(i, _)| i);
        let prefix = if start > 0 { "…" } else { "" };
        let suffix = if stop < after.len() { "…" } else { "" };
        Some((
            format!("{prefix}{}", &before[start..]),
            text[hit.name.clone()].to_owned(),
            format!("{}{suffix}", &after[..stop]),
        ))
    }

    pub fn search(&self, query: &str) -> Vec<String> {
        let folded = query.to_lowercase();
        // Prepare the literal search once per term, rather than once per note.
        // Bound the precompiled portion even if a document is pasted as a query.
        let mut words = folded.split_whitespace();
        let terms: Vec<_> = words
            .by_ref()
            .take(32)
            .map(memchr::memmem::Finder::new)
            .collect();
        self.entries
            .iter()
            .filter(|(_, entry)| {
                terms
                    .iter()
                    .all(|term| term.find(entry.searchable.as_bytes()).is_some())
                    && words.clone().all(|term| entry.searchable.contains(term))
            })
            .map(|(path, _)| path.to_string())
            .collect()
    }

    /// Emit each distinct destination in first-mention order. Only unresolved
    /// names need new strings, resolved paths come straight from the index.
    pub fn visit_edges(&self, mut visit: impl FnMut(&str, &str)) {
        for (source, entry) in &self.entries {
            if entry.links.is_empty() {
                continue;
            }
            let mut seen = HashSet::new();
            for link in &entry.links {
                let target: Cow<'_, str> = match self.targets.get(&link.key) {
                    Some(Paths::Many(_)) => continue,
                    Some(Paths::One(path)) => Cow::Borrowed(path),
                    None => {
                        let name = &self.notes[source.as_ref()][link.name.clone()];
                        // Graph clicks can originate from any open note.
                        if relative(name) {
                            let Some(path) = creation_path(source, name) else {
                                continue;
                            };
                            Cow::Owned(format!("?/{}", stem(&path)))
                        } else {
                            Cow::Owned(format!("?{name}"))
                        }
                    }
                };
                if seen.insert(target.clone()) {
                    visit(source, &target);
                }
            }
        }
    }

    #[cfg(test)]
    fn edges(&self) -> Vec<(String, String)> {
        let mut result = Vec::new();
        self.visit_edges(|source, target| result.push((source.to_owned(), target.to_owned())));
        result
    }

    /// Plan a single atomic storage change. Re-resolve existing references
    /// against the proposed name, including links inside the moving note.
    pub fn rename(&self, from: &str, to: &str) -> Result<BTreeMap<String, Option<String>>, String> {
        let original = self.notes.get(from).ok_or("Note no longer exists")?;
        if from == to {
            return Ok(BTreeMap::new());
        }
        if self.targets.contains_key(&Key::path(to)) {
            return Err("A note with this path already exists".into());
        }
        if to.contains(['#', '|', '[', ']'])
            || creation_path("", &format!("/{to}")).as_deref() != Some(to)
        {
            return Err("Invalid note path".into());
        }
        let old_keys = &self.entries[from].keys;
        let new_keys = note_keys(to, frontmatter(original));
        let still_unique = |key: &Key, wanted: &str| {
            let mut candidates = self
                .targets
                .get(key)
                .into_iter()
                .flat_map(Paths::iter)
                .filter(|&p| p != from)
                .chain(new_keys.binary_search(key).is_ok().then_some(to));
            candidates.next() == Some(wanted) && candidates.next().is_none()
        };
        let mut affected = BTreeSet::from([from]);
        for key in old_keys.iter().chain(new_keys.iter()) {
            if let Some(sources) = self.sources.get(key) {
                affected.extend(sources.iter());
            }
        }
        let mut changes = BTreeMap::from([(from.to_owned(), None)]);
        for source in affected {
            let moved = if source == from { to } else { source };
            let text = &self.notes[source];
            let mut result = String::new();
            let mut last = 0;
            for link in &self.entries[source].links {
                let Some(old) = self.unique(&link.key) else {
                    continue;
                };
                let dest = if old == from { to } else { old };
                let name = &text[link.name.clone()];
                if Key::resolve(moved, name).is_some_and(|key| still_unique(&key, dest)) {
                    continue;
                }
                result.push_str(&text[last..link.name.start]);
                let replacement = stem(dest);
                if !dest.contains('/') && !still_unique(&Key::title(replacement), dest) {
                    result.push('/');
                }
                result.push_str(replacement);
                if stem(name) != name || stem(replacement) != replacement {
                    result.push_str(".md");
                }
                last = link.name.end;
            }
            if last > 0 || source == from {
                result.push_str(&text[last..]);
                changes.insert(moved.to_owned(), Some(result));
            }
        }
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_photos_leave_alt_text_searchable_and_link_offsets_intact() {
        let mut index = Index::default();
        index.set(
            "A.md",
            "![Sunset](data:image/png;base64,U29tZXRoaW5n)\r\n[[C]]",
        );
        index.set("C.md", "");
        assert_eq!(index.search("SunSet"), ["A.md"]);
        assert!(index.search("U29tZ").is_empty());
        assert_eq!(index.backlinks("C.md"), ["A.md"]);
        assert!(index.rename("C.md", "B.md").unwrap()["A.md"]
            .as_ref()
            .unwrap()
            .ends_with("[[B]]"));
    }

    #[test]
    fn prepared_queries_equal_literal_and_search_including_long_pastes() {
        let mut index = Index::default();
        for (p, body) in [
            ("??/??.md", "Caf? Stra?e. ??"),
            ("plain.md", "hello i\u{307} ?stanbul"),
            ("0/Empty.md", ""),
            ("N.md", "HELLO hello?"),
        ] {
            index.set(p, body);
        }
        for q in [
            "",
            "  ",
            "0",
            "??",
            " CAF? ?? ",
            "STra?e",
            "?",
            "hello?",
            "md\nhello",
            "hello  i",
            &"hello ".repeat(32),
            &format!("{}missing", "hello ".repeat(32)),
            &"md ".repeat(200),
        ] {
            let expected: Vec<_> = index
                .notes
                .iter()
                .filter(|(path, body)| {
                    let text = format!("{}\n{}", path.to_lowercase(), body.to_lowercase());
                    q.to_lowercase()
                        .split_whitespace()
                        .all(|word| text.contains(word))
                })
                .map(|(p, _)| p.clone())
                .collect();
            assert_eq!(index.search(q), expected, "{q:?}");
        }
    }

    fn vault(notes: &[(&str, &str)]) -> Index {
        let mut index = Index::default();
        for &(path, text) in notes {
            index.set(path, text);
        }
        index
    }

    fn apply(index: &mut Index, changes: BTreeMap<String, Option<String>>) {
        for (path, content) in changes {
            if let Some(text) = content {
                index.set(&path, &text);
            } else {
                index.remove(&path);
            }
        }
    }

    #[test]
    fn compact_buckets_match_ordered_sets_after_repeated_adds_and_removals() {
        let key = Key::title("Lake");
        let paths: [Arc<str>; 3] = ["C.md", "A.md", "湖.md"].map(Arc::from);
        // Every sequence of five operations covers duplicate insertion, removal
        // of absent sources and multiple promotions and collapses.
        for mut sequence in 0..6_usize.pow(5) {
            let mut map = Registry::new();
            let mut reference = BTreeSet::new();
            for _ in 0..5 {
                let op = sequence % 6;
                sequence /= 6;
                let path = &paths[op / 2];
                if op % 2 == 0 {
                    register(&mut map, &key, path);
                    reference.insert(path.as_ref());
                } else {
                    unregister(&mut map, &key, path);
                    reference.remove(path.as_ref());
                }
                let actual = map.get(&key);
                assert_eq!(actual.is_none(), reference.is_empty());
                assert!(actual
                    .into_iter()
                    .flat_map(Paths::iter)
                    .eq(reference.iter().copied()));
                assert_eq!(
                    actual.and_then(Paths::single),
                    if reference.len() == 1 {
                        reference.first().copied()
                    } else {
                        None
                    }
                );
            }
        }
    }

    #[test]
    fn unique_keys_and_backlinks_reuse_the_indexed_path_and_owned_text() {
        let mut index = Index::default();
        let body = "---\naliases: [Flora, FLORA]\n---\n[[Lake]] [[Lake]]".to_owned();
        let bytes = body.as_ptr();
        index.set_owned("Garden/Flowers.md", body);
        let (path, entry) = index.entries.get_key_value("Garden/Flowers.md").unwrap();
        assert_eq!(index.notes[path.as_ref()].as_ptr(), bytes);
        assert_eq!(entry.keys.len(), 3);
        for bucket in index.targets.values().chain(index.sources.values()) {
            let Paths::One(hit) = bucket else {
                panic!("expected a singleton")
            };
            assert!(Arc::ptr_eq(path, hit));
        }
        let revision = index.topology;
        index.set(
            "Garden/Flowers.md",
            "---\nalias: flora\n---\n[[Lake]] [[Lake]]",
        );
        assert_eq!(revision, index.topology);
        assert_eq!(index.resolve("", "FLORA"), ["Garden/Flowers.md"]);
    }

    #[test]
    fn popular_links_collapse_back_to_a_single_match_after_removals() {
        let mut index = vault(&[("Hub.md", "")]);
        for i in (0..1024).rev() {
            index.set_owned(&format!("{i:04}/Lake.md"), "[[Hub]] [[Hub]]".into());
        }
        let hits = index.resolve("", "Lake");
        assert_eq!(hits.len(), 1024);
        assert!(hits.is_sorted());
        assert_eq!(index.backlinks("Hub.md"), hits);
        for path in hits.iter().skip(1) {
            index.remove(path);
        }
        assert_eq!(index.resolve("", "Lake"), ["0000/Lake.md"]);
        assert_eq!(index.backlinks("Hub.md"), ["0000/Lake.md"]);
        index.remove("0000/Lake.md");
        assert!(index.sources.is_empty());
    }

    #[test]
    fn edge_stream_borrows_resolved_paths_and_preserves_mention_order() {
        let idx = vault(&[
            ("X/Map.md", "---\nalias: Route\n---"),
            ("Lake.md", ""),
            ("Folder/Lake.md", ""),
            (
                "X/Source.md",
                "[[Route]] [[Lake]] [[Missing]] [[./Map]] [[./Side]] [[Missing]]",
            ),
        ]);
        let mut targets = Vec::new();
        idx.visit_edges(|source, target| {
            assert_eq!(source, "X/Source.md");
            if target == "X/Map.md" {
                assert!(std::ptr::eq(
                    target,
                    idx.entries.get_key_value(target).unwrap().0.as_ref()
                ));
            }
            targets.push(target.to_owned());
        });
        assert_eq!(targets, ["X/Map.md", "?Missing", "?/X/Side"]);
    }

    #[test]
    fn duplicate_titles_need_a_path() {
        let idx = vault(&[("Lake.md", ""), ("World/Lake.md", ""), ("Area/Here.md", "")]);
        let resolve = |name: &str| idx.resolve("Area/Here.md", name);
        assert_eq!(resolve("LAKE"), ["Lake.md", "World/Lake.md"]);
        assert_eq!(resolve("/Lake#North|Home"), ["Lake.md"]);
        assert_eq!(resolve("../World/Lake.md"), ["World/Lake.md"]);
        assert_eq!(resolve("World\\LAKE.md|a lake"), ["World/Lake.md"]);
        assert_eq!(resolve("./Here"), ["Area/Here.md"]);
        assert_eq!(resolve("#Today"), ["Area/Here.md"]);
        assert!(resolve("../../Lake").is_empty());
    }

    #[test]
    fn creation_stays_within_vault() {
        assert_eq!(
            creation_path("Trip/Today.md", " ./Friday #Travel|Plans").as_deref(),
            Some("Trip/Friday.md")
        );
        assert_eq!(
            creation_path("A/B.md", "../Trip/Hello.md").as_deref(),
            Some("Trip/Hello.md")
        );
        assert_eq!(
            creation_path("A/B.md", "/Hello").as_deref(),
            Some("Hello.md")
        );
        for invalid in [
            "../../Oops",
            "#Here",
            "C:\\file",
            "dir/",
            ".hidden/B",
            "..",
            "X?",
            "bad\0name",
        ] {
            assert_eq!(creation_path("A/B.md", invalid), None, "{invalid}");
        }
    }

    #[test]
    fn backlinks_change_with_ambiguity_and_removal() {
        let mut idx = vault(&[("One.md", "[[Lake|the lake]] [[Lake]] [[Lake#North]]")]);
        assert_eq!(idx.edges(), [("One.md".into(), "?Lake".into())]);
        idx.set("Lake.md", "");
        assert_eq!(idx.edges(), [("One.md".into(), "Lake.md".into())]);
        assert_eq!(idx.backlinks("Lake.md"), ["One.md"]);
        idx.set("World/Lake.md", "");
        assert!(idx.edges().is_empty());
        assert!(idx.backlinks("Lake.md").is_empty());
        idx.remove("Lake.md");
        assert_eq!(idx.edges(), [("One.md".into(), "World/Lake.md".into())]);
        idx.set("One.md", "No links");
        assert!(idx.backlinks("World/Lake.md").is_empty());
        assert!(idx.edges().is_empty());
    }

    #[test]
    fn conflicting_aliases_and_header_edits() {
        let mut idx = vault(&[
            ("Source.md", "[[Iris]] [[Water Lily]]"),
            (
                "Flowers.md",
                "\u{feff}---\r\naliases: [Iris, \"Water Lily\"]\r\n---\r\n",
            ),
            ("Other.md", "---\naliases:\n  - 'Iris'\n---\n"),
        ]);
        assert_eq!(idx.resolve("Source.md", "iris"), ["Flowers.md", "Other.md"]);
        assert_eq!(idx.backlinks("Flowers.md"), ["Source.md"]);
        idx.set("Flowers.md", "---\nalias: Blossom\n---");
        assert_eq!(idx.resolve("Source.md", "Iris"), ["Other.md"]);
        assert!(idx.resolve("Source.md", "Water Lily").is_empty());
        assert_eq!(idx.resolve("Source.md", "blossom"), ["Flowers.md"]);
    }

    #[test]
    fn relative_graph_targets_stay_distinct_and_stable() {
        let mut idx = vault(&[("X/A.md", "[[./Target]]"), ("Y/B.md", "[[.\\Target]]")]);
        let edges = [
            ("X/A.md".into(), "?/X/Target".into()),
            ("Y/B.md".into(), "?/Y/Target".into()),
        ];
        assert_eq!(idx.edges(), edges);
        idx.set("X/A.md", "New text [[./Target]]");
        assert_eq!(idx.edges(), edges);
    }

    #[test]
    fn rename_skips_frontmatter_escapes_comments_and_code() {
        let untouched = [
            "---",
            "sample: \"[[Old]]\"",
            "---",
            "\\[[Old]] and \x60[[Old]]\x60",
            "",
            "<!-- [[Old]] -->",
            "",
            "~~~md",
            "[[Old]]",
            "~~~",
            "",
            "    [[Old]]",
            "",
        ]
        .join("\r\n");
        let text = format!("{untouched}\r\n[[ Old #North|Morning ]]");
        let idx = vault(&[("Old.md", ""), ("Page.md", &text)]);
        let changes = idx.rename("Old.md", "New.md").unwrap();
        assert_eq!(
            changes["Page.md"],
            Some(format!("{untouched}\r\n[[ New #North|Morning ]]"))
        );
        assert_eq!(changes["Old.md"], None);
        assert_eq!(changes["New.md"].as_deref(), Some(""));
        assert!(idx.notes.contains_key("Old.md"));
        assert!(!idx.notes.contains_key("New.md"));
    }

    #[test]
    fn moving_a_note_preserves_relative_links_self_links_and_new_ambiguity() {
        let mut idx = vault(&[
            ("A/Old.md", "[[./Map|map]] [[Old]] [[Home]]"),
            ("A/Map.md", ""),
            ("B/Map.md", ""),
            ("Home.md", ""),
            (
                "Hub.md",
                "[[A/Old.md#Route|route]] [[Home]] [[Map]] [[Unknown]]",
            ),
        ]);
        let changes = idx.rename("A/Old.md", "B/Home.md").unwrap();
        assert_eq!(
            changes["B/Home.md"].as_deref(),
            Some("[[A/Map|map]] [[B/Home]] [[/Home]]")
        );
        assert_eq!(
            changes["Hub.md"].as_deref(),
            Some("[[B/Home.md#Route|route]] [[/Home]] [[Map]] [[Unknown]]")
        );
        apply(&mut idx, changes);
        assert_eq!(idx.backlinks("B/Home.md"), ["B/Home.md", "Hub.md"]);
        assert_eq!(idx.backlinks("A/Map.md"), ["B/Home.md"]);
        assert_eq!(idx.backlinks("Home.md"), ["B/Home.md", "Hub.md"]);
        assert!(idx.backlinks("B/Map.md").is_empty());
    }

    #[test]
    fn rename_refuses_collisions_and_invalid_paths() {
        let idx = vault(&[("A.md", "first"), ("B.md", "second")]);
        for (from, to) in [
            ("A.md", "b.md"),
            ("C.md", "B.md"),
            ("A.md", "Hash#Tag.md"),
            ("A.md", "X/../Y.md"),
        ] {
            assert!(idx.rename(from, to).is_err());
        }
        assert!(idx.rename("A.md", "A.md").unwrap().is_empty());
        assert_eq!(idx.notes["B.md"], "second");
    }

    #[test]
    fn search_matches_all_terms_after_rapid_edits() {
        let mut idx = vault(&[("Trip/One.md", "Paris"), ("Two.md", "Paris")]);
        for i in 0..100 {
            idx.set("Trip/One.md", &format!("CAFÉ {i}"));
        }
        assert_eq!(idx.search(" trip  café 99 "), ["Trip/One.md"]);
        assert_eq!(idx.search("Paris"), ["Two.md"]);
        idx.remove("Two.md");
        assert!(idx.search("Paris").is_empty());
        assert_eq!(idx.search(""), ["Trip/One.md"]);
    }

    #[test]
    fn prose_updates_keep_graph_stable_and_label_changes_invalidate_it() {
        let mut index = vault(&[("A.md", "a [[Missing|x]]"), ("B.md", "")]);
        let rev = index.topology;
        for i in 0..100 {
            index.set(
                "A.md",
                &format!("Updated text {i} [[Missing|new]] more text"),
            );
            assert_eq!(rev, index.topology);
        }
        for text in [
            "[[missing]]",
            "[[B]]",
            "[[A]]",
            "---\naliases: [X]\n---\n[[A]]",
            "",
        ] {
            let rev = index.topology;
            index.set("A.md", text);
            assert_ne!(rev, index.topology);
        }
    }

    #[test]
    fn every_changed_edge_invalidates_the_graph_in_small_vaults() {
        let variants = [
            "",
            "text",
            "[[A]]",
            "[[a|label]]",
            "more [[A]]",
            "[[B]] [[A]]",
            "[[B]]",
            "[[./A]]",
            "[[Missing]]",
            "[[missing]]",
            "---\naliases: [Missing]\n---\n",
            "~~~\n[[A]]\n~~~",
        ];
        for sibling in variants {
            for before in variants {
                let mut idx = vault(&[("Folder/A.md", sibling), ("B.md", before)]);
                for after in variants {
                    let edges = idx.edges();
                    let version = idx.topology;
                    idx.set("B.md", after);
                    assert!(idx.topology != version || idx.edges() == edges);
                    idx.set("B.md", before);
                }
            }
        }
    }

    #[test]
    fn each_incremental_update_matches_a_full_rebuild() {
        let mut idx = Index::default();
        let paths = ["A.md", "B.md", "Area/A.md", "Area/C.md", "D.md"];
        let bodies = [
            "[[A]]",
            "[[B|bee]] [[./A]]",
            "[[Area/C]] [[D]]",
            "---\naliases: [A]\n---\n[[/A]]",
        ];
        for i in 0..80 {
            let path = paths[i * 3 % paths.len()];
            if i % 7 == 0 {
                idx.remove(path);
            } else {
                idx.set(path, bodies[i % bodies.len()]);
            }
            let mut rebuilt = Index::default();
            for (p, t) in &idx.notes {
                rebuilt.set(p, t);
            }
            assert_eq!(idx.edges(), rebuilt.edges());
            assert_eq!(idx.targets, rebuilt.targets);
            assert_eq!(idx.sources, rebuilt.sources);
            for name in paths {
                assert_eq!(idx.backlinks(name), rebuilt.backlinks(name));
            }
        }
    }

    #[test]
    fn alias_excerpt_centers_on_the_actual_unicode_match() {
        let text = format!(
            "[[Other]]\n\x60[[Road]]\x60\n{} [[Trail|path]] {}",
            "音".repeat(200),
            "🌲".repeat(200)
        );
        let mut idx = vault(&[
            ("Road.md", "---\naliases: [Trail]\n---\n"),
            ("Source.md", &text),
        ]);
        let (before, link, after) = idx.mention("Source.md", "Road.md").unwrap();
        assert_eq!(link, "Trail");
        assert!(before.starts_with('…'));
        assert!(after.ends_with('…'));
        assert!(after.contains("|path]]"));
        assert_eq!(before.chars().count(), 79);
        assert_eq!(after.chars().count(), 79);
        idx.set("Trail.md", "Ambiguous");
        assert!(idx.mention("Source.md", "Road.md").is_none());
    }

    #[test]
    fn unicode_byte_offsets_and_multiple_edits_preserve_surrounding_markdown() {
        let mut idx = vault(&[
            ("湖.md", "---\nalias: Pond\n---\n"),
            (
                "Walk.md",
                "🌲 [[ 湖#北|morning ]] and [[Pond]] and [[/湖.md]]",
            ),
        ]);
        let changes = idx.rename("湖.md", "山/鏡.md").unwrap();
        assert_eq!(
            changes["Walk.md"].as_deref(),
            Some("🌲 [[ 山/鏡#北|morning ]] and [[Pond]] and [[山/鏡.md]]")
        );
        apply(&mut idx, changes);
        assert_eq!(idx.backlinks("山/鏡.md"), ["Walk.md"]);
        assert_eq!(idx.edges().len(), 1);
    }
}
