use crate::{panel::Fields, protection, storage::valid_note_name};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(super) type Result<T> = std::result::Result<T, String>;
pub(super) type Drafts = BTreeMap<String, Draft>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Note {
    pub path: String,
    pub text: String,
    pub rev: u64,
    pub born: Option<u64>,
    pub at: u64,
    pub author: String,
    pub author_id: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot {
    pub id: String,
    pub name: String,
    pub role: String,
    pub kind: String,
    #[serde(default)]
    pub allow_agent_edits: bool,
    #[serde(default)]
    pub editors_all: bool,
    #[serde(default)]
    pub agents_all: bool,
    pub notes: Vec<Note>,
    pub cursor: Option<String>,
}

impl Snapshot {
    pub fn validate(&self) -> Result<()> {
        let mut names = HashSet::new();
        if self.id.is_empty()
            || !matches!(self.kind.as_str(), "owner" | "friend")
            || !matches!(self.role.as_str(), "read" | "edit")
            || self.notes.iter().any(|n| {
                n.rev == 0
                    || n.born.is_some_and(|born| born == 0 || born > n.rev)
                    || !valid_note_name(&n.path)
                    || !names.insert(n.path.to_lowercase())
            })
        {
            return Err("Invalid shared workspace. Check the server and try again.".into());
        }
        Ok(())
    }

    pub fn note(&self, path: &str) -> Option<&Note> {
        self.notes.iter().find(|n| n.path == path)
    }

    pub fn can_edit(&self) -> bool {
        self.role == "edit"
    }

    pub fn same_identity(&self, other: &Self) -> bool {
        self.id == other.id && self.kind == other.kind && self.role == other.role
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Draft {
    pub rev: u64, // Zero means manual review is required.
    pub base: String,
    pub text: String,
}

impl Draft {
    pub fn ready(&self, note: &Note) -> bool {
        self.rev == note.rev && self.base == note.text
    }

    fn reconcile(&mut self, n: &Note) {
        if self.rev == n.rev && self.base != n.text {
            // A restored server may have reused the revision number.
            self.rev = 0;
        }
        if self.rev < n.rev && self.rev >= n.born.unwrap_or(1) {
            if let Some(merged) = merge_lines(&self.base, &self.text, &n.text) {
                *self = Draft {
                    rev: n.rev,
                    base: n.text.clone(),
                    text: merged,
                };
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Cache {
    sealed: String,
    pub snapshot: Snapshot,
    pub paused: bool,
    pub first_sync: bool,
}

pub(super) struct Session {
    pub endpoint: String,
    pub token: String,
    pub cache: Cache,
    pub drafts: Drafts,
}

impl Session {
    pub fn new(
        endpoint: String,
        token: String,
        snapshot: Snapshot,
        first_sync: bool,
    ) -> Result<Self> {
        snapshot.validate()?;
        // Bind the destination and expected identity to the protected credential.
        let auth = serde_json::to_string(&(
            &endpoint,
            &token,
            &snapshot.id,
            &snapshot.role,
            &snapshot.kind,
        ))
        .map_err(|e| e.to_string())?;
        let sealed = protection::protect(auth)?;
        Ok(Self {
            endpoint,
            token,
            cache: Cache {
                sealed,
                snapshot,
                paused: false,
                first_sync,
            },
            drafts: Drafts::new(),
        })
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.cache.snapshot
    }

    pub fn visible(&self) -> Fields {
        self.snapshot()
            .notes
            .iter()
            .map(|n| {
                let text = self.drafts.get(&n.path).map_or(&n.text, |d| &d.text);
                (n.path.clone(), text.clone())
            })
            .collect()
    }

    pub fn status(&self) -> &'static str {
        if self
            .drafts
            .keys()
            .any(|p| self.snapshot().note(p).is_none())
        {
            "Removed note · recover draft in sharing"
        } else if self
            .snapshot()
            .notes
            .iter()
            .any(|n| self.drafts.get(&n.path).is_some_and(|d| !d.ready(n)))
        {
            "Conflict · open sharing"
        } else if self.drafts.is_empty() {
            "Synchronized"
        } else {
            "Saved locally · pending sync"
        }
    }

    pub fn edit(&mut self, path: &str, before: String, text: String) -> Result<()> {
        if !self.snapshot().can_edit() || !valid_note_name(path) {
            return Err("No edit access to this note.".into());
        }
        let note = self.snapshot().note(path);
        let previous = self.drafts.get(path);
        let expected = previous.map(|d| &d.text).or_else(|| note.map(|n| &n.text));
        let rev = if expected == Some(&before) {
            previous
                .map(|d| d.rev)
                .or_else(|| note.map(|n| n.rev))
                .unwrap_or(0)
        } else {
            // A keystroke raced a remote update or removal in the UI queue.
            0
        };
        let base = previous.map(|d| d.base.clone()).unwrap_or(before);
        self.drafts.insert(path.into(), Draft { rev, base, text });
        Ok(())
    }

    pub fn reconcile(&mut self, next: Snapshot) {
        self.drafts.retain(|path, draft| {
            let Some(note) = next.note(path) else {
                draft.rev = 0;
                return true;
            };
            if draft.text == note.text {
                return false;
            }
            draft.reconcile(note);
            draft.text != note.text
        });
        self.cache.snapshot = next;
        self.cache.first_sync = false;
    }

    pub fn next_write(&self) -> Option<(String, Draft)> {
        if !self.snapshot().can_edit() {
            return None;
        }
        self.drafts.iter().find_map(|(path, d)| {
            self.snapshot()
                .note(path)
                .filter(|n| d.ready(n))
                .map(|_| (path.clone(), d.clone()))
        })
    }

    pub fn acknowledge(&mut self, path: &str, sent: &Draft, updated: Note) -> Result<()> {
        let current = self
            .cache
            .snapshot
            .notes
            .iter_mut()
            .find(|n| n.path == path)
            .ok_or("Shared note was removed.")?;
        if updated.path != path
            || updated.text != sent.text
            || !sent.ready(current)
            || updated.rev.checked_sub(1) != Some(sent.rev)
            || updated.author_id != self.cache.snapshot.id
        {
            return Err("The server returned an unexpected revision. Refreshing.".into());
        }
        *current = updated;
        if let Some(latest) = self.drafts.get_mut(path) {
            if latest.text == current.text {
                self.drafts.remove(path);
            } else if latest.rev == sent.rev && latest.base == sent.base {
                // Typing continued while this write was in flight.
                latest.rev = current.rev;
                latest.base.clone_from(&current.text);
            }
        }
        Ok(())
    }
}

pub(super) struct Store(pub PathBuf);

fn replace(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().ok_or("Invalid shared storage folder")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = path.with_extension(format!("{}-{stamp}.tmp", std::process::id()));
    let mut file = File::create_new(&temp).map_err(|e| e.to_string())?;
    let result = (|| -> io::Result<()> {
        let mut writer = io::BufWriter::new(&mut file);
        serde_json::to_writer(&mut writer, value)?;
        writer.flush()?;
        drop(writer);
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|e| e.to_string())
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

impl Store {
    pub fn cache_path(&self) -> PathBuf {
        self.0.join("shared.json")
    }
    fn outbox_path(&self) -> PathBuf {
        self.0.join("shared-drafts.json")
    }

    pub fn load(&self) -> Result<Option<Session>> {
        let bytes = match fs::read(self.cache_path()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && !self.outbox_path().exists() => {
                return Ok(None)
            }
            other => other.map_err(|e| e.to_string())?,
        };
        let cache: Cache = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        cache.snapshot.validate()?;
        let decoded = protection::unprotect(cache.sealed.clone())?;
        let (endpoint, token, id, role, kind): (String, String, String, String, String) =
            serde_json::from_str(&decoded).map_err(|_| "Invalid protected account.")?;
        if cache.snapshot.id != id || cache.snapshot.role != role || cache.snapshot.kind != kind {
            return Err("Shared identity changed.".into());
        }
        let drafts = match fs::read(self.outbox_path()) {
            Ok(bytes) => {
                let (server, user, drafts): (String, String, Drafts) =
                    serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                if server != endpoint || user != id || drafts.keys().any(|p| !valid_note_name(p)) {
                    return Err("Offline drafts belong to a different account.".into());
                }
                drafts
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Drafts::new(),
            Err(e) => return Err(e.to_string()),
        };
        Ok(Some(Session {
            cache,
            token,
            endpoint,
            drafts,
        }))
    }

    pub fn save_drafts(&self, s: &Session) -> Result<()> {
        if s.drafts.is_empty() {
            return remove(&self.outbox_path());
        }
        replace(
            &self.outbox_path(),
            &(&s.endpoint, &s.snapshot().id, &s.drafts),
        )
    }

    pub fn commit(&self, s: &Session) -> Result<()> {
        // An acknowledged draft must not disappear before its revision is durable.
        replace(&self.cache_path(), &s.cache)?;
        self.save_drafts(s)
    }

    pub fn clear(&self) -> Result<()> {
        remove(&self.cache_path())?;
        remove(&self.outbox_path())
    }
}

// Replay a single contiguous change from each side. Leave ambiguous repeated
// lines and competing insertions for manual review.
pub(super) fn merge_lines(base: &str, local: &str, remote: &str) -> Option<String> {
    if local == remote || base == remote {
        return Some(local.into());
    }
    if local == base {
        return Some(remote.into());
    }
    let old: Vec<_> = base.split_inclusive('\n').collect();
    let edit = |next: &str| {
        let lines: Vec<_> = next.split_inclusive('\n').collect();
        let (mut start, mut end, mut stop) = (0, old.len(), lines.len());
        while start < end && start < stop && old[start] == lines[start] {
            start += 1;
        }
        while end > start && stop > start && old[end - 1] == lines[stop - 1] {
            end -= 1;
            stop -= 1;
        }
        if start > 0
            && ((start == stop && old[start - 1] == old[end - 1])
                || (start == end && lines[start - 1] == lines[stop - 1]))
        {
            return None;
        }
        Some((start, end, lines[start..stop].concat()))
    };
    let (mut a, mut b) = (edit(local)?, edit(remote)?);
    if a.0 > b.0 {
        std::mem::swap(&mut a, &mut b);
    }
    if a.1 > b.0 || (a.1 == b.0 && (a.0 == a.1 || b.0 == b.1)) {
        return None;
    }
    Some(
        [
            old[..a.0].concat(),
            a.2,
            old[a.1..b.0].concat(),
            b.2,
            old[b.1..].concat(),
        ]
        .concat(),
    )
}
