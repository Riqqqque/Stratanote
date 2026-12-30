use crate::{
    links::Index,
    storage::{self, Change, Vault},
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{channel, Receiver, Sender, TryRecvError},
        Arc,
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};
type Result<T> = std::result::Result<T, String>;
type Delta = BTreeMap<String, Option<String>>;

pub fn stem(s: &str) -> &str {
    if s.to_ascii_lowercase().ends_with(".md") {
        &s[..s.len() - 3]
    } else {
        s
    }
}
pub fn title(s: &str) -> &str {
    stem(s).rsplit('/').next().unwrap_or(s)
}

/// Avoid ambiguous wiki links even when a title belongs to another folder.
pub(crate) fn untitled_name<'a>(paths: impl IntoIterator<Item = &'a String>) -> String {
    let used: HashSet<_> = paths
        .into_iter()
        .map(|p| title(p).to_ascii_lowercase())
        .collect();
    if !used.contains("untitled") {
        return "Untitled.md".into();
    }
    for n in 2..=used.len() + 1 {
        if !used.contains(&format!("untitled {n}")) {
            return format!("Untitled {n}.md");
        }
    }
    unreachable!()
}

enum Journal {
    Write(Change),
    Barrier(Sender<Result<()>>),
}
// Disk writes stay ordered. Only the newest outstanding state of each note
// needs to reach disk before a commit or workspace switch.
fn journal(root: String) -> Sender<Journal> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut pending = BTreeMap::new();
        while let Ok(first) = rx.recv() {
            let mut barrier = None;
            for msg in std::iter::once(first).chain(rx.try_iter()) {
                match msg {
                    Journal::Write(c) => {
                        pending.insert(c.path.clone(), c);
                    }
                    Journal::Barrier(done) => {
                        barrier = Some(done);
                        break;
                    }
                }
            }
            let mut result = Ok(());
            pending.retain(|p, c| {
                match storage::save_draft(
                    &root,
                    p,
                    c.before.as_deref(),
                    c.after.as_deref().unwrap(),
                ) {
                    Ok(()) => false,
                    Err(e) => {
                        result = Err(e);
                        true
                    }
                }
            });
            if let Some(done) = barrier {
                let _ = done.send(result);
            }
        }
    });
    tx
}
// Large folders can take seconds to read when files are new or cloud-backed.
// Publish a complete index at once so aliases never resolve against partial data.
struct Scan {
    ready: Receiver<Result<Index>>,
    count: Arc<AtomicUsize>,
}
impl Scan {
    fn start(root: String) -> Self {
        let (tx, ready) = channel();
        let count = Arc::new(AtomicUsize::new(0));
        let progress = Arc::clone(&count);
        thread::spawn(move || {
            let mut index = Index::default();
            let result = storage::scan_index(&root, |path, text| {
                if Arc::strong_count(&progress) == 1 {
                    return Err("Scan cancelled.".into());
                }
                if let Some(text) = text {
                    index.set_owned(&path, text)
                }
                progress.fetch_add(1, Ordering::Relaxed);
                Ok(())
            });
            let _ = tx.send(result.map(|()| index));
        });
        Self { ready, count }
    }
}
#[derive(Default)]
pub struct Workspace {
    pub live: Option<crate::watch::Live>,
    pub vault: Vault,
    pub root: String,
    pub index: Index,
    pub paths: Vec<String>,
    // A just-removed local path can still be in flight to a synced server.
    retired_titles: HashSet<String>,
    pub shared: bool,
    pub owner: bool,
    pub readonly: bool,
    pub dirty: Delta,
    writer: Option<Sender<Journal>>,
    scan: Option<Scan>,
    pub partial: bool,
}
impl Workspace {
    pub fn open(mode: &str, last: &BTreeMap<String, String>) -> Result<Option<Self>> {
        let vault = Vault::default();
        let root = if mode == "default" {
            vault.open_fresh(&crate::platform::documents()?)?
        } else {
            let Some(root) = vault.open(mode)? else {
                return Ok(None);
            };
            root
        };
        Self::load(root, vault, last).map(Some)
    }
    pub(crate) fn reopen(root: &str, last: &BTreeMap<String, String>) -> Result<Self> {
        let vault = Vault::pinned(root)?;
        let path = vault.root()?;
        let actual = vault.bind(path, false)?;
        if actual != root {
            return Err("Folder changed. Choose the folder again.".into());
        }
        Self::load(actual, vault, last)
    }
    fn load(root: String, vault: Vault, last: &BTreeMap<String, String>) -> Result<Self> {
        let mut ws = Self {
            live: crate::watch::Live::start(&root).ok(),
            root,
            vault,
            ..Default::default()
        };
        let drafts = storage::load_drafts(&ws.root)?;
        if drafts.is_empty() {
            let paths = ws.vault.catalog()?;
            if paths.len() > 2048 {
                ws.paths = paths;
                let preferred = last
                    .get(&ws.root)
                    .filter(|p| ws.paths.contains(p))
                    .or_else(|| ws.paths.iter().find(|p| *p == "Field notes.md"));
                for p in preferred.into_iter().chain(ws.paths.iter()) {
                    if let Some(text) = ws.vault.read_note(p)? {
                        ws.index.set_owned(p, text);
                        ws.partial = true;
                        ws.scan = Some(Scan::start(ws.root.clone()));
                        return Ok(ws);
                    }
                }
            }
        }
        ws.reload()?;
        for d in drafts {
            let Some(text) = d.after else { continue };
            if ws.index.notes.get(&d.path) == Some(&text) {
                storage::clear_draft(&ws.root, &d.path)?;
                continue;
            }
            ws.index.set_owned(&d.path, text);
            ws.dirty.insert(d.path, d.before);
        }
        if !ws.dirty.is_empty() {
            ws.rebuild()
        }
        Ok(ws)
    }
    pub fn progress(&self) -> Option<usize> {
        self.scan.as_ref().map(|s| s.count.load(Ordering::Relaxed))
    }
    pub fn load_visible(&mut self, p: &str) -> Result<()> {
        if self.partial
            && !self.index.notes.contains_key(p)
            && self.paths.iter().any(|path| path == p)
        {
            let text = self
                .vault
                .read_note(p)?
                .ok_or("Note is missing or is not UTF-8.")?;
            self.index.set_owned(p, text);
        }
        Ok(())
    }
    pub fn finish_scan(&mut self) -> Result<bool> {
        let Some(scan) = &self.scan else {
            return Ok(false);
        };
        let result = match scan.ready.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return Ok(false),
            Err(_) => Err("The index worker stopped. Press F5 to retry.".into()),
        };
        self.scan = None;
        let mut complete = result?;
        for (p, text) in &self.index.notes {
            complete.set(p, text)
        }
        self.index = complete;
        self.rebuild();
        self.partial = false;
        Ok(true)
    }
    pub fn next_untitled(&self) -> Result<String> {
        if !crate::sync::enabled(&self.root) {
            return Ok(untitled_name(&self.paths));
        }
        let previous = crate::sync::previous_paths(&self.root)?;
        Ok(untitled_name(
            self.paths
                .iter()
                .chain(&self.retired_titles)
                .chain(&previous),
        ))
    }

    pub fn external_changes(&mut self, batch: &crate::watch::Batch) -> Result<bool> {
        if self.shared || self.root.is_empty() || self.partial {
            return Ok(false);
        }
        let full = batch.rescan
            || batch.paths.iter().any(|p| {
                if storage::valid_note_name(p) {
                    if self.index.notes.contains_key(p) {
                        return false;
                    }
                    let lower = p.to_lowercase();
                    self.paths.iter().any(|old| old.to_lowercase() == lower)
                } else {
                    let prefix = format!("{p}/");
                    self.paths.iter().any(|old| old.starts_with(&prefix))
                }
            });
        if !full {
            if let Some(changes) = self.vault.external_notes(&batch.paths)? {
                let mut changed = false;
                let mut structural = false;
                for (path, text) in changes {
                    let was = self.index.notes.get(&path);
                    if self.dirty.contains_key(&path) || was == text.as_ref() {
                        continue;
                    }
                    changed = true;
                    structural |= was.is_some() != text.is_some();
                    if let Some(text) = text {
                        self.index.set_owned(&path, text)
                    } else {
                        if title(&path).to_ascii_lowercase().starts_with("untitled") {
                            self.retired_titles.insert(path.clone());
                        }
                        self.index.remove(&path)
                    }
                }
                if structural {
                    self.rebuild()
                }
                return Ok(changed);
            }
        }
        self.reload()?;
        Ok(true)
    }

    pub fn reload(&mut self) -> Result<()> {
        if self.shared || self.root.is_empty() {
            return Ok(());
        }
        self.scan = None;
        let notes = self.vault.snapshot()?;
        self.partial = false;
        let present: HashSet<_> = notes.iter().map(|n| n.path.as_str()).collect();
        for p in &self.paths {
            if !present.contains(p.as_str()) && !self.dirty.contains_key(p) {
                if title(p).to_ascii_lowercase().starts_with("untitled") {
                    self.retired_titles.insert(p.clone());
                }
                self.index.remove(p)
            }
        }
        for n in notes {
            if !self.dirty.contains_key(&n.path) {
                self.index.set_owned(&n.path, n.text)
            }
        }
        self.rebuild();
        Ok(())
    }
    pub fn rebuild(&mut self) {
        self.paths = self.index.notes.keys().cloned().collect();
        self.paths.sort_by_cached_key(|s| s.to_lowercase());
    }
    pub fn edit(&mut self, path: &str, text: String) -> Result<()> {
        if self.readonly || self.shared || path.is_empty() {
            return Err("No local note selected".into());
        }
        let before = self
            .dirty
            .entry(path.into())
            .or_insert_with(|| self.index.notes.get(path).cloned())
            .clone();
        self.index.set(path, &text);
        self.writer
            .get_or_insert_with(|| journal(self.root.clone()))
            .send(Journal::Write(Change {
                path: path.into(),
                before,
                after: Some(text),
            }))
            .map_err(|_| "Draft writer stopped".to_string())
    }
    fn barrier(&self) -> Result<()> {
        if let Some(w) = &self.writer {
            let (tx, rx) = channel();
            w.send(Journal::Barrier(tx))
                .map_err(|_| "Draft writer stopped")?;
            rx.recv().map_err(|_| "Draft writer stopped")??;
        }
        Ok(())
    }
    pub fn flush(&mut self) -> Result<bool> {
        if self.dirty.is_empty() {
            return Ok(false);
        }
        self.barrier()?;
        self.vault.apply(
            self.dirty
                .iter()
                .map(|(p, before)| Change {
                    path: p.clone(),
                    before: before.clone(),
                    after: self.index.notes.get(p).cloned(),
                })
                .collect(),
        )?;
        if let Some(e) = self.retire_drafts() {
            return Err(e);
        }
        Ok(true)
    }
    pub fn change(&mut self, delta: Delta) -> Result<()> {
        if self.partial {
            return Err("Wait for indexing before changing note paths.".into());
        }
        if self.readonly || self.shared {
            return Err("Local folder required".into());
        }
        self.flush()?;
        let changes = delta
            .iter()
            .map(|(p, t)| Change {
                path: p.clone(),
                before: self.index.notes.get(p).cloned(),
                after: t.clone(),
            })
            .collect();
        self.vault.apply(changes)?;
        for (p, t) in delta {
            if let Some(text) = t {
                self.index.set_owned(&p, text)
            } else {
                self.index.remove(&p);
                if title(&p).to_ascii_lowercase().starts_with("untitled") {
                    self.retired_titles.insert(p);
                }
            }
        }
        self.rebuild();
        Ok(())
    }
    fn retire_drafts(&mut self) -> Option<String> {
        let mut warning = None;
        for p in std::mem::take(&mut self.dirty).keys() {
            if let Err(e) = storage::clear_draft(&self.root, p) {
                warning=Some(format!("Saved the Markdown files. An old recovery draft of {p} remains in your Windows profile. {e}"));
            }
        }
        warning
    }
    pub fn recover_copies(&mut self) -> Result<(String, Option<String>)> {
        // Drain outstanding writes before retiring this writer. If draft storage
        // is unavailable we can still create new files from the in-memory text.
        if self.barrier().is_err() {
            self.writer.take();
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let changes: Vec<_> = self
            .dirty
            .keys()
            .map(|p| Change {
                path: format!("{} (recovered {stamp}).md", stem(p)),
                before: None,
                after: self.index.notes.get(p).cloned(),
            })
            .collect();
        let first = changes.first().ok_or("No drafts")?.path.clone();
        self.vault.apply(changes)?;
        let warning = self.retire_drafts();
        self.reload().map_err(|e| {
            format!("Your copies were saved, including {first}. Refresh failed. {e}")
        })?;
        Ok((first, warning))
    }
}
#[derive(Default)]
pub struct Tree {
    pub collapsed: HashSet<String>,
    pub descending: bool,
    pub search: bool,
    pub query: String,
    pub scroll: f32,
    pub rows: Vec<Row>,
}
pub struct Row {
    pub path: String,
    pub folder: bool,
    pub depth: usize,
}
// Compare digit runs as numbers without parsing them into bounded integers.
fn key(s: &str) -> String {
    let mut output = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            let mut digits = String::from(c);
            while chars.peek().is_some_and(char::is_ascii_digit) {
                digits.push(chars.next().unwrap())
            }
            let n = digits.trim_start_matches('0');
            output.push_str(&format!("0{:08}{n}", n.len()));
        } else {
            output.extend(c.to_lowercase())
        }
    }
    output
}
impl Tree {
    pub fn rebuild(&mut self, ws: &Workspace) {
        let mut paths = if self.search && ws.partial {
            let q = self.query.to_lowercase();
            ws.paths
                .iter()
                .filter(|p| p.to_lowercase().contains(&q))
                .cloned()
                .collect()
        } else if self.search {
            ws.index.search(&self.query)
        } else {
            ws.paths.clone()
        };
        let reverse = self.descending;
        paths.sort_by_cached_key(|p| {
            let parts: Vec<_> = p.split('/').collect();
            parts
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let k = key(s);
                    let mut bytes = k.as_bytes().to_vec();
                    bytes.push(0);
                    bytes.extend_from_slice(s.as_bytes());
                    bytes.push(0);
                    if reverse {
                        for b in &mut bytes {
                            *b = !*b
                        }
                    }
                    (i + 1 == parts.len(), bytes)
                })
                .collect::<Vec<_>>()
        });
        self.rows.clear();
        let mut folders = HashSet::new();
        'files: for p in paths {
            let mut depth = 0;
            if !self.search {
                for (i, _) in p.match_indices('/') {
                    let folder = &p[..i];
                    if folders.insert(folder.to_string()) {
                        self.rows.push(Row {
                            path: folder.into(),
                            folder: true,
                            depth,
                        });
                    }
                    if self.collapsed.contains(folder) {
                        continue 'files;
                    }
                    depth += 1;
                }
            }
            self.rows.push(Row {
                path: p,
                folder: false,
                depth,
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn untitled_names_are_unique_even_across_folders_and_letter_case() {
        assert_eq!(untitled_name(&[]), "Untitled.md");
        let mut paths = vec!["uNtItLeD.MD".into(), "Folder/Untitled 3.md".into()];
        assert_eq!(untitled_name(&paths), "Untitled 2.md");
        paths.push("Untitled 2.md".into());
        assert_eq!(untitled_name(&paths), "Untitled 4.md");
    }

    #[test]
    fn index_completion_preserves_active_saved_and_unsaved_edits() {
        let (tx, rx) = channel();
        let mut ws = Workspace::default();
        for (p, body) in [("A.md", "[[B]] saved"), ("C.md", "[[B]] unsaved")] {
            ws.index.set(p, body)
        }
        ws.dirty.insert("C.md".into(), Some("before".into()));
        ws.partial = true;
        ws.scan = Some(Scan {
            ready: rx,
            count: Arc::new(AtomicUsize::new(2)),
        });
        assert!(!ws.finish_scan().unwrap());
        assert!(ws.change(Delta::default()).is_err());
        let mut snapshot = Index::default();
        for p in ["A.md", "B.md", "C.md"] {
            snapshot.set(p, "before")
        }
        tx.send(Ok(snapshot)).unwrap();
        assert!(ws.finish_scan().unwrap());
        assert_eq!(ws.paths, ["A.md", "B.md", "C.md"]);
        assert_eq!(ws.index.notes["A.md"], "[[B]] saved");
        assert_eq!(ws.index.notes["C.md"], "[[B]] unsaved");
        assert_eq!(ws.index.backlinks("B.md"), ["A.md", "C.md"]);
        assert!(ws.dirty.contains_key("C.md"));
        assert!(!ws.partial);
        assert!(ws.progress().is_none());
    }
    #[test]
    fn stopped_writer_does_not_block_safe_recovery() {
        let dir = std::env::temp_dir().join(format!(
            "native-recover-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let root = dir.canonicalize().unwrap().to_str().unwrap().to_owned();
        let mut ws = Workspace {
            vault: Vault::pinned(&root).unwrap(),
            root,
            ..Default::default()
        };
        std::fs::write(dir.join("A.md"), "external").unwrap();
        ws.index.set("A.md", "before");
        let (tx, rx) = channel();
        drop(rx);
        ws.writer = Some(tx);
        assert!(ws.edit("A.md", "new text".into()).is_err());
        assert!(ws.flush().is_err());
        let (path, warning) = ws.recover_copies().unwrap();
        assert_eq!(warning, None);
        assert_eq!(
            std::fs::read_to_string(dir.join("A.md")).unwrap(),
            "external"
        );
        assert_eq!(std::fs::read_to_string(dir.join(path)).unwrap(), "new text");
        assert!(ws.dirty.is_empty());
        drop(ws);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn sorted_tree_filters_and_collapses() {
        let mut ws = Workspace::default();
        for p in ["A/10.md", "A/2.md", "Z.md", "B/Sub/Hello.md"] {
            ws.index.set(p, "body");
        }
        ws.rebuild();
        let mut tree = Tree::default();
        tree.rebuild(&ws);
        assert_eq!(
            tree.rows.iter().map(|r| &*r.path).collect::<Vec<_>>(),
            [
                "A",
                "A/2.md",
                "A/10.md",
                "B",
                "B/Sub",
                "B/Sub/Hello.md",
                "Z.md"
            ]
        );
        tree.collapsed.insert("A".into());
        tree.descending = true;
        tree.rebuild(&ws);
        assert_eq!(tree.rows.len(), 5);
        assert_eq!(tree.rows[0].path, "B");
        tree.search = true;
        tree.query = "10".into();
        tree.rebuild(&ws);
        assert_eq!(tree.rows.len(), 1);
    }
}
