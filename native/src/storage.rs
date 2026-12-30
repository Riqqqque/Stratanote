use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    env, fs,
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, String>;

#[derive(Default)]
pub struct Vault(Mutex<Option<PathBuf>>);

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct Note {
    pub path: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct Change {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct Removed {
    pub id: String,
    pub path: String,
}

// Stable FNV-1a file key. Each recovery record also carries the full path.
fn file_key(value: &str) -> String {
    let key = value
        .to_lowercase()
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
    format!("{key:016x}")
}

fn unique() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn error(e: io::Error) -> String {
    e.to_string()
}

pub fn config_dir() -> Result<PathBuf> {
    if cfg!(test) || env::var_os("STRATANOTE_TEST_VAULT").is_some() {
        return Ok(env::temp_dir().join("StratanoteTestConfig"));
    }
    Ok(
        PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("Missing local app data folder")?)
            .join("Stratanote"),
    )
}

pub(crate) fn reparse(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    m.is_symlink()
}

fn hidden(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 2 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = m;
        false
    }
}

fn inspect(path: &Path, directory: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if !reparse(&m) && (if directory { m.is_dir() } else { m.is_file() }) => Ok(true),
        Ok(_) => Err(format!(
            "Unsupported file or linked folder: {}",
            path.display()
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(error(e)),
    }
}

pub(crate) fn valid_part(part: &str) -> bool {
    let base = part
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !part.is_empty()
        && !part.starts_with('.')
        && !part.ends_with([' ', '.'])
        && !part
            .chars()
            .any(|c| c.is_control() || "<>:\"\\|?*/".contains(c))
        && !matches!(
            base.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|p| {
            base.strip_prefix(p)
                .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
        })
}

pub(crate) fn valid_note_name(relative: &str) -> bool {
    relative.to_ascii_lowercase().ends_with(".md") && relative.split('/').all(valid_part)
}

// A collection is a boundary, never a notebook. Opening a higher folder
// must not include these projects in its graph, backup, or sync snapshot.
pub(crate) const COLLECTION: &str = "Stratanote Projects";
const COLLECTION_MARK: &str = ".stratanote-projects";
pub(crate) fn collection(path: &Path) -> Result<bool> {
    inspect(&path.join(COLLECTION_MARK), false)
}

pub(crate) fn new_project(documents: &Path, name: &str) -> Result<PathBuf> {
    if !valid_part(name) || name.trim() != name {
        return Err("Enter a project name without slashes or reserved Windows characters.".into());
    }
    let group = documents.join(COLLECTION);
    match fs::create_dir(&group) {
        Ok(()) => create(
            &group.join(COLLECTION_MARK),
            "Stratanote project collection\n",
        )?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            if !inspect(&group, true)? || !collection(&group)? {
                return Err(
                    "Stratanote Projects is already in use. Open a separate empty folder instead."
                        .into(),
                );
            }
        }
        Err(e) => return Err(error(e)),
    }
    if fs::canonicalize(&group).map_err(error)? != group {
        return Err("Project location changed.".into());
    }
    let project = group.join(name);
    fs::create_dir(&project).map_err(|e| {
        if e.kind() == ErrorKind::AlreadyExists {
            "A project with that name already exists. Choose another name or open it from Projects."
                .to_owned()
        } else {
            error(e)
        }
    })?;
    Ok(project)
}

fn note_path(root: &Path, relative: &str, create: bool) -> Result<PathBuf> {
    if collection(root)? {
        return Err("Open an individual project first.".into());
    }
    if !valid_note_name(relative) {
        return Err(format!("Invalid note path: {relative}"));
    }
    let mut path = root.to_path_buf();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_some() {
            if !inspect(&path, true)? && create {
                fs::create_dir(&path).map_err(error)?;
            }
            if collection(&path)? {
                return Err("Choose a path inside this notebook.".into());
            }
        } else {
            inspect(&path, false)?;
        }
    }
    Ok(path)
}

fn walk_markdown(root: &Path, mut visit: impl FnMut(String, PathBuf) -> Result<()>) -> Result<()> {
    if collection(root)? {
        return Err("Open an individual project first.".into());
    }
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).map_err(error)? {
            let entry = entry.map_err(error)?;
            let path = entry.path();
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !valid_part(name) {
                continue;
            }
            let m = entry.metadata().map_err(error)?;
            if hidden(&m) || reparse(&m) {
                continue;
            }
            if m.is_dir() {
                if !collection(&path)? {
                    dirs.push(path);
                }
            } else if m.is_file() && name.to_ascii_lowercase().ends_with(".md") {
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                visit(relative, path)?;
            }
        }
    }
    Ok(())
}

fn read_utf8(relative: &str, path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::NotFound) => Ok(None),
        Err(e) => Err(format!("Cannot read {relative}: {e}")),
    }
}

fn collect(root: &Path) -> Result<Vec<Note>> {
    let mut notes = vec![];
    walk_markdown(root, |relative, path| {
        if let Some(text) = read_utf8(&relative, &path)? {
            notes.push(Note {
                path: relative,
                text,
            })
        }
        Ok(())
    })?;
    notes.sort_by_cached_key(|n| n.path.to_lowercase());
    Ok(notes)
}

// A first note must never implicitly open or scan a pre-existing folder.
fn fresh_folder(documents: &Path) -> Result<PathBuf> {
    for n in 1u64.. {
        let path = documents.join(if n == 1 {
            "Stratanote".into()
        } else {
            format!("Stratanote {n}")
        });
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Could not create a notes folder in Documents. Use Open folder to choose a location. {e}")),
        }
    }
    unreachable!()
}

impl Vault {
    pub(crate) fn folders(&self) -> Result<Vec<String>> {
        self.run(|root| {
            if collection(root)? {
                return Err("Choose one project.".into());
            }
            let mut stack = vec![root.to_path_buf()];
            let mut names = vec![];
            while let Some(dir) = stack.pop() {
                for item in fs::read_dir(dir).map_err(error)? {
                    let item = item.map_err(error)?;
                    let m = item.metadata().map_err(error)?;
                    if !m.is_dir()
                        || hidden(&m)
                        || reparse(&m)
                        || !item.file_name().to_str().is_some_and(valid_part)
                    {
                        continue;
                    }
                    let path = item.path();
                    if collection(&path)? {
                        continue;
                    }
                    names.push(
                        path.strip_prefix(root)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                    stack.push(path)
                }
            }
            names.sort();
            Ok(names)
        })
    }

    pub(crate) fn folder(&self, relative: &str, create: bool) -> Result<()> {
        self.run(|root| {
            if !relative.split('/').all(valid_part) {
                return Err("Invalid folder path.".into());
            }
            let dir = note_path(root, &format!("{relative}/check.md"), create)?;
            if !create {
                fs::remove_dir(dir.parent().unwrap()).map_err(error)?;
            }
            Ok(())
        })
    }

    // Read a batch under the same journal lock used by the editor and MCP.
    // A renamed directory or a case-only rename needs a fresh catalog.
    pub(crate) fn external_notes(
        &self,
        paths: &std::collections::BTreeSet<String>,
    ) -> Result<Option<Vec<(String, Option<String>)>>> {
        self.run(|root| {
            let journal = Journal::acquire(root)?;
            journal.ensure_clean()?;
            let mut result = Vec::new();
            for name in paths {
                let mut current = root.to_path_buf();
                let mut visible = true;
                for part in name.split('/') {
                    if !valid_part(part) || collection(&current)? {
                        visible = false;
                        break;
                    }
                    current.push(part);
                    match fs::symlink_metadata(&current) {
                        Ok(m) if reparse(&m) || hidden(&m) => {
                            visible = false;
                            break;
                        }
                        Ok(m) if m.is_dir() && current == root.join(name) => return Ok(None),
                        Ok(_) => (),
                        Err(e) if e.kind() == ErrorKind::NotFound => {
                            visible = false;
                            break;
                        }
                        Err(e) => return Err(error(e)),
                    }
                }
                if !valid_note_name(name) {
                    continue;
                }
                let text = if visible {
                    read_utf8(name, &current)?
                } else {
                    None
                };
                result.push((name.clone(), text));
            }
            Ok(Some(result))
        })
    }

    pub fn catalog(&self) -> Result<Vec<String>> {
        self.run(|root| {
            let mut paths = vec![];
            walk_markdown(root, |p, _| {
                paths.push(p);
                Ok(())
            })?;
            paths.sort_by_cached_key(|p| p.to_lowercase());
            Ok(paths)
        })
    }
    pub fn read_note(&self, relative: &str) -> Result<Option<String>> {
        self.run(|root| {
            let path = note_path(root, relative, false)?;
            read_utf8(relative, &path)
        })
    }
}

// Read-only background scan. Never hold a transaction lock across indexing.
// The UI overlays every note opened during the scan before publishing it.
pub fn scan_index(
    root: &str,
    mut accept: impl FnMut(String, Option<String>) -> Result<()>,
) -> Result<()> {
    let root = Path::new(root);
    if !inspect(root, true)? {
        return Err("The folder is no longer available.".into());
    }
    walk_markdown(root, |p, path| {
        let text = read_utf8(&p, &path)?;
        accept(p, text)
    })
}

fn staged(path: &Path, text: &str) -> Result<PathBuf> {
    let tmp = path.with_file_name(format!(".stratanote-{}.tmp", unique()));
    let mut file = fs::File::create_new(&tmp).map_err(error)?;
    if let Err(e) = file
        .write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(error(e));
    }
    Ok(tmp)
}

// A create must never replace a file that appeared after preflight.
#[cfg(windows)]
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileW(from: *const u16, to: *const u16) -> i32;
    }
    let (a, b) = (wide(from), wide(to));
    if unsafe { MoveFileW(a.as_ptr(), b.as_ptr()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

// Windows retains the actual file displaced at the instant of the replacement.
// Verify that copy too, since another editor can rename between read and replace.
#[cfg(windows)]
fn replace(path: &Path, tmp: &Path, backup: &Path) -> io::Result<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ReplaceFileW(
            path: *const u16,
            replacement: *const u16,
            backup: *const u16,
            flags: u32,
            exclude: *mut (),
            reserved: *mut (),
        ) -> i32;
    }
    let (a, b, c) = (wide(path), wide(tmp), wide(backup));
    if unsafe {
        ReplaceFileW(
            a.as_ptr(),
            b.as_ptr(),
            c.as_ptr(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

#[cfg(not(windows))]
fn replace(path: &Path, tmp: &Path, backup: &Path) -> io::Result<()> {
    fs::hard_link(path, backup)?;
    fs::rename(tmp, path)
}

fn create(path: &Path, text: &str) -> Result<()> {
    let tmp = staged(path, text)?;
    let result = move_new(&tmp, path).map_err(error);
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn bin(root: &Path, make: bool) -> Result<Option<PathBuf>> {
    let mut dir = root.to_path_buf();
    for part in [".stratanote", "trash"] {
        dir.push(part);
        if !inspect(&dir, true)? {
            if !make {
                return Ok(None);
            }
            fs::create_dir(&dir).map_err(error)?;
        }
    }
    Ok(Some(dir))
}

fn read_note(path: &Path, name: &str) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Cannot read {name}: {e}")),
    }
}

fn check(path: &Path, c: &Change) -> Result<()> {
    if read_note(path, &c.path)? != c.before {
        return Err(format!(
            "Conflict: {} changed on disk. Reload before saving.",
            c.path
        ));
    }
    Ok(())
}

struct Backup {
    body: PathBuf,
    label: PathBuf,
}

impl Backup {
    fn remove(&self) {
        if fs::remove_file(&self.body).is_ok() || !self.body.exists() {
            let _ = fs::remove_file(&self.label);
        }
    }
}

fn write_one(root: &Path, c: &Change) -> Result<Option<Backup>> {
    let path = note_path(root, &c.path, true)?;
    check(&path, c)?;
    let Some(before) = &c.before else {
        if let Some(after) = &c.after {
            create(&path, after)?;
        }
        return Ok(None);
    };
    let dir = bin(root, true)?.unwrap();
    let id = unique();
    let saved = Backup {
        body: dir.join(format!("{id}.md")),
        label: dir.join(format!("{id}.txt")),
    };
    create(&saved.label, &c.path)?;
    let result = if let Some(after) = &c.after {
        staged(&path, after).and_then(|tmp| {
            let result =
                check(&path, c).and_then(|_| replace(&path, &tmp, &saved.body).map_err(error));
            if result.is_err() {
                let _ = fs::remove_file(tmp);
            }
            result
        })
    } else {
        move_new(&path, &saved.body).map_err(error)
    };
    if let Err(e) = result {
        if !saved.body.exists() {
            let _ = fs::remove_file(&saved.label);
        }
        return Err(format!("Cannot update {}: {e}", c.path));
    }
    if fs::read_to_string(&saved.body).as_ref().ok() != Some(before) {
        return Err(format!(
            "Conflict: {} changed during the save. The displaced version is in Trash.",
            c.path
        ));
    }
    Ok(Some(saved))
}

fn validate_paths<'a>(root: &Path, paths: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut names = HashSet::new();
    for path in paths {
        note_path(root, path, false)?;
        if !names.insert(path.to_lowercase()) {
            return Err(format!("Duplicate path or case-only rename: {path}"));
        }
    }
    for path in &names {
        if path
            .match_indices('/')
            .any(|(i, _)| names.contains(&path[..i]))
        {
            return Err(format!("A note cannot also be a folder: {path}"));
        }
    }
    Ok(())
}

// A downloaded folder must never be able to supply a replay plan. Only the
// local profile holds transaction records. A per-folder OS lock is released
// automatically if the writer dies, including during recovery.
struct Journal {
    pending: PathBuf,
    _lock: fs::File,
}

impl Journal {
    fn acquire(root: &Path) -> Result<Self> {
        let dir = if cfg!(test) {
            root.join(".test-profile")
        } else {
            config_dir()?.join("transactions")
        };
        fs::create_dir_all(&dir).map_err(error)?;
        if !inspect(&dir, true)? {
            return Err("Recovery folder unavailable".into());
        }
        let key = file_key(&root.to_string_lossy());
        let pending = dir.join(format!("{key}.json"));
        let lock_path = pending.with_extension("lock");
        inspect(&lock_path, false)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(error)?;
        lock.try_lock()
            .map_err(|_| "Another instance is writing this folder. Try again.")?;
        Ok(Self {
            pending,
            _lock: lock,
        })
    }

    fn ensure_clean(&self) -> Result<()> {
        if inspect(&self.pending, false)? {
            return Err("An interrupted edit needs recovery. Reopen this folder first.".into());
        }
        Ok(())
    }

    fn begin(&self, root: &Path, changes: &[Change]) -> Result<()> {
        self.ensure_clean()?;
        if changes.len() > 1 {
            let data = serde_json::to_string(&(root, changes)).map_err(|e| e.to_string())?;
            create(&self.pending, &data)?;
        }
        Ok(())
    }

    fn finish(&self) -> Result<()> {
        fs::remove_file(&self.pending).map_err(error)
    }
}

fn recover_interrupted(root: &Path) -> Result<()> {
    let journal = Journal::acquire(root)?;
    if !inspect(&journal.pending, false)? {
        return Ok(());
    }
    let data = fs::read(&journal.pending).map_err(error)?;
    let (recorded, changes): (PathBuf, Vec<Change>) = serde_json::from_slice(&data)
        .map_err(|_| "Unreadable recovery journal. No files changed.")?;
    if recorded != root {
        return Err("Recovery journal belongs to a different folder. No files changed.".into());
    }
    validate_paths(root, changes.iter().map(|c| c.path.as_str()))?;
    let mut undo = vec![];
    let mut conflicts = vec![];
    for c in &changes {
        let current = read_note(&note_path(root, &c.path, false)?, &c.path)?;
        if current == c.after {
            undo.push(c);
        } else if current != c.before {
            conflicts.push(c.path.as_str());
        }
    }
    // A crash just before journal removal may have left a complete batch.
    // For a partial batch restore only unchanged outputs. write_one compares
    // again at write time and keeps the displaced versions in Trash.
    if undo.len() < changes.len() {
        for c in undo.into_iter().rev() {
            write_one(
                root,
                &Change {
                    path: c.path.clone(),
                    before: c.after.clone(),
                    after: c.before.clone(),
                },
            )?;
        }
    }
    if !conflicts.is_empty() {
        let evidence = journal
            .pending
            .with_extension(format!("conflict-{}.json", unique()));
        move_new(&journal.pending, &evidence).map_err(error)?;
        return Err(format!(
            "Kept external changes to {} during recovery. Reopen the folder and review Trash. Recovery record: {}",
            conflicts.join(", "), evidence.display()
        ));
    }
    journal.finish()
}

fn commit(root: &Path, mut changes: Vec<Change>) -> Result<()> {
    let journal = Journal::acquire(root)?;
    validate_paths(root, changes.iter().map(|c| c.path.as_str()))?;
    for c in &changes {
        check(&note_path(root, &c.path, false)?, c)?;
    }
    // A rename always creates its destination before removing the source.
    // Keep all displaced versions recoverable until the whole batch succeeds.
    changes.retain(|c| c.before != c.after);
    changes.sort_by_key(|c| (c.after.is_none(), c.before.is_some()));
    journal.begin(root, &changes)?;
    let mut done: Vec<(&Change, Option<Backup>)> = vec![];
    for c in &changes {
        match write_one(root, c) {
            Ok(saved) => done.push((c, saved)),
            Err(e) => {
                let mut partial = false;
                for (old, saved) in done.into_iter().rev() {
                    let undo = Change {
                        path: old.path.clone(),
                        before: old.after.clone(),
                        after: old.before.clone(),
                    };
                    match write_one(root, &undo) {
                        Ok(temporary) => {
                            if let Some(file) = temporary {
                                file.remove();
                            }
                            if let Some(file) = saved {
                                file.remove();
                            }
                        }
                        Err(_) => partial = true,
                    }
                }
                if !partial && changes.len() > 1 {
                    journal.finish()?;
                }
                return Err(if partial {
                    format!("{e} Incomplete rollback. Check Trash and reload.")
                } else {
                    e
                });
            }
        }
    }
    if changes.len() > 1 {
        journal.finish()?;
    }
    for (c, saved) in done {
        if c.after.is_some() {
            if let Some(file) = saved {
                file.remove();
            }
        }
    }
    Ok(())
}

fn removed(root: &Path) -> Result<Vec<Removed>> {
    let Some(dir) = bin(root, false)? else {
        return Ok(vec![]);
    };
    let mut items = vec![];
    for item in fs::read_dir(&dir).map_err(error)? {
        let label = item.map_err(error)?.path();
        if label.extension().is_none_or(|e| e != "txt") || !inspect(&label, false)? {
            continue;
        }
        let Some(id) = label.file_stem().and_then(|v| v.to_str()) else {
            continue;
        };
        if !id.chars().all(|v| v.is_ascii_digit() || v == '-')
            || !inspect(&label.with_extension("md"), false)?
        {
            continue;
        }
        let path = fs::read_to_string(&label).map_err(error)?;
        items.push(Removed {
            id: id.to_string(),
            path,
        });
    }
    items.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(items)
}

fn recover(root: &Path, id: &str) -> Result<()> {
    let journal = Journal::acquire(root)?;
    journal.ensure_clean()?;
    let item = removed(root)?
        .into_iter()
        .find(|item| item.id == id)
        .ok_or("Missing trash entry")?;
    let dir = bin(root, false)?.ok_or("Missing trash folder")?;
    let path = note_path(root, &item.path, true)?;
    if path.try_exists().map_err(error)? {
        return Err(format!(
            "{} already exists. Move it before restoring.",
            item.path
        ));
    }
    move_new(&dir.join(format!("{id}.md")), &path).map_err(error)?;
    let _ = fs::remove_file(dir.join(format!("{id}.txt")));
    Ok(())
}

/// Always restore into a separate empty directory, never into a working vault.
/// Validate the entire set before writing, then read it back from the filesystem.
pub fn restore_fresh(root: &Path, mut notes: Vec<Note>) -> Result<()> {
    if !root.is_absolute()
        || root
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err("Choose an absolute restore folder.".into());
    }
    for part in root.ancestors() {
        if !inspect(part, true)? {
            return Err("Restore folder is unavailable.".into());
        }
    }
    let root = fs::canonicalize(root).map_err(error)?;
    if fs::read_dir(&root).map_err(error)?.next().is_some() {
        return Err("Choose an empty folder to restore your notes.".into());
    }
    validate_paths(&root, notes.iter().map(|n| n.path.as_str()))?;
    for note in &notes {
        let path = note_path(&root, &note.path, true)?;
        create(&path, &note.text)?;
    }
    notes.sort_by_cached_key(|n| n.path.to_lowercase());
    if collect(&root)? != notes {
        return Err(
            "Restore verification failed. Keep the backup and retry in a new empty folder.".into(),
        );
    }
    Ok(())
}

fn example(dir: &Path) -> Result<PathBuf> {
    let root = dir.join("Example vault");
    if inspect(&root, true)? {
        return Ok(root);
    }
    fs::create_dir(&root).map_err(error)?;
    let root = fs::canonicalize(root).map_err(error)?;
    let sample = [
        ("Field notes", "# Field notes\n\nA notebook for the days between the last snow and the first wildflowers. Start with the [[North ridge]] trail, then follow the creek down to [[Mirror lake]].\n\n## On the trail\n\nThe best light reaches the far shore at **first light**. Look for fresh tracks along the water and listen for the [[Birdsong|morning chorus]].\n\n> Leave enough time to sit still. The forest gets louder when you stop walking.\n\n## Next walk\n\n- [x] Mark the turnoff on the [[Trail map]]\n- [ ] Pack the [[Day pack]] before sunrise\n- [ ] Compare this week’s [[Weather journal]] with April\n\n## Questions\n\nWhere does the snow linger longest? Start a note on [[Snowmelt]] and compare both sides of the ridge.\n"),
        ("Places/North ridge","The switchbacks rise steeply above [[Mirror lake]]. Follow the blazes on the [[Trail map]] and bring a [[Day pack]].\n\nSee also [[Field notes]] and [[Wildflowers]]."),
        ("Places/Mirror lake","At sunrise the water is still enough to reflect [[North ridge]]. Watch the reeds for [[Birdsong|songbirds]] and the shallows for [[Tracks]]."),
        ("Places/Creek crossing","The footbridge is downstream of [[Mirror lake]]. Check the [[Weather journal]] before crossing."),
        ("Observations/Birdsong","Listen for the two-note call near [[Creek crossing]]. A longer recording is in the [[Sound diary]]."),
        ("Observations/Tracks","Paired marks in soft ground beside [[Mirror lake]]. Compare the photographs in [[Camera roll]]."),
        ("Observations/Wildflowers","Look for yellow bells on the south slope of [[North ridge]]. Record the date in [[Field notes]]."),
        ("Weather journal","Clear at dawn, cloud over [[North ridge]] by noon. The water at [[Creek crossing]] is running high."),
        ("Gear/Day pack","- Water and a spare layer\n- [[Trail map]] and compass\n- Recorder for the [[Sound diary]]\n- Lens cloth for [[Camera roll]]"),
        ("Gear/Trail map","The short loop joins [[North ridge]], [[Mirror lake]] and [[Creek crossing]]."),
        ("Journal/Sound diary","A quiet minute of [[Birdsong]] beside [[Mirror lake]]."),
        ("Journal/Camera roll","Compare the close-ups of [[Wildflowers]] and [[Tracks]] against the sketches in [[Field notes]]."),
    ];
    commit(
        &root,
        sample
            .into_iter()
            .map(|(name, body)| Change {
                path: format!("{name}.md"),
                before: None,
                after: Some(if body.starts_with('#') {
                    body.to_string()
                } else {
                    format!("# {}\n\n{body}\n", name.rsplit('/').next().unwrap())
                }),
            })
            .collect(),
    )?;
    Ok(root)
}

impl Vault {
    /// Bind a worker to the canonical path returned by open. A changed path
    /// or new junction must not redirect an in-flight operation to another vault.
    pub fn pinned(root: &str) -> Result<Self> {
        let path = fs::canonicalize(root).map_err(error)?;
        if path.to_str() != Some(root) || !inspect(&path, true)? {
            return Err("Vault folder changed. Reopen it before continuing.".into());
        }
        Ok(Self(Mutex::new(Some(path))))
    }

    pub fn root(&self) -> Result<PathBuf> {
        self.run(|root| Ok(root.to_path_buf()))
    }

    pub fn snapshot(&self) -> Result<Vec<Note>> {
        self.run(|root| {
            let journal = Journal::acquire(root)?;
            journal.ensure_clean()?;
            collect(root)
        })
    }

    fn run<T>(&self, f: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
        let guard = self.0.lock().map_err(|_| "Vault lock unavailable")?;
        let root = guard.as_deref().ok_or("Open a folder first")?;
        if !inspect(root, true)? {
            return Err("Vault folder is unavailable".into());
        }
        f(root)
    }

    pub fn open(&self, mode: &str) -> Result<Option<String>> {
        let config = config_dir()?;
        let last = config.join("last-folder.txt");
        let selected = match mode {
            "pick" => rfd::FileDialog::new()
                .set_title("Open a folder of Markdown notes")
                .pick_folder(),
            "last" => match fs::read_to_string(&last) {
                Ok(value) => Some(PathBuf::from(value)),
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => return Err(error(e)),
            },
            "example" => {
                fs::create_dir_all(&config).map_err(error)?;
                Some(example(&config)?)
            }
            "test" => Some(PathBuf::from(
                env::var_os("STRATANOTE_TEST_VAULT").ok_or("No test vault configured")?,
            )),
            _ => return Err("Invalid folder option".into()),
        };
        let Some(selected) = selected else {
            return Ok(None);
        };
        self.bind(selected, matches!(mode, "pick" | "example"))
            .map(Some)
    }

    pub fn open_fresh(&self, documents: &Path) -> Result<String> {
        self.bind(fresh_folder(documents)?, true)
    }

    pub(crate) fn bind(&self, selected: PathBuf, remember: bool) -> Result<String> {
        let root = fs::canonicalize(selected).map_err(error)?;
        if !inspect(&root, true)? {
            return Err("Folder is missing".into());
        }
        let name = root
            .to_str()
            .ok_or("Folder path must be Unicode")?
            .to_string();
        if collection(&root)? {
            return Err("Choose one project inside this folder.".into());
        }
        let mut current = self.0.lock().map_err(|_| "Vault lock unavailable")?;
        recover_interrupted(&root)?;
        if remember {
            Self::remember(&name)?;
        }
        *current = Some(root);
        Ok(name)
    }
    pub(crate) fn remember(name: &str) -> Result<()> {
        let config = config_dir()?;
        let last = config.join("last-folder.txt");
        fs::create_dir_all(&config).map_err(error)?;
        let tmp = staged(&last, &name)?;
        if let Err(e) = fs::rename(&tmp, &last) {
            let _ = fs::remove_file(tmp);
            return Err(error(e));
        }
        Ok(())
    }

    pub fn apply(&self, changes: Vec<Change>) -> Result<()> {
        self.run(|root| commit(root, changes))
    }

    pub fn trash(&self) -> Result<Vec<Removed>> {
        self.run(removed)
    }

    pub fn restore(&self, id: &str) -> Result<()> {
        self.run(|root| recover(root, id))
    }
}

// Keep local typing recovery separate from the all-or-nothing rename journal.
// Hold the vault's draft lock only while edits are outstanding. Windows releases
// the lock on process exit. A second writer cannot replace or clear these drafts.
struct Drafts {
    root: String,
    dir: PathBuf,
    claimed: std::collections::HashMap<PathBuf, String>,
    _lock: fs::File,
}

static ACTIVE_DRAFTS: Mutex<Vec<Drafts>> = Mutex::new(Vec::new());

impl Drafts {
    fn open(root: &str, create: bool) -> Result<Option<Self>> {
        if !Path::new(root).is_absolute() {
            return Err("Select a local folder before saving drafts.".into());
        }
        let mut dir = if cfg!(test) {
            Path::new(root).join(".test-profile")
        } else {
            config_dir()?
        };
        for part in ["", "drafts", &file_key(root)] {
            if !part.is_empty() {
                dir.push(part);
            }
            if !inspect(&dir, true)? {
                if !create {
                    return Ok(None);
                }
                fs::create_dir(&dir).map_err(error)?;
            }
        }
        let lock_path = dir.join("writer.lock");
        inspect(&lock_path, false)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(error)?;
        lock.try_lock()
            .map_err(|_| "This folder has unsaved edits in another Stratanote window.")?;
        Ok(Some(Self {
            root: root.to_owned(),
            dir,
            claimed: Default::default(),
            _lock: lock,
        }))
    }

    fn record(&self, path: &str) -> Result<PathBuf> {
        if !valid_note_name(path) {
            return Err(format!("Invalid draft path: {path}"));
        }
        let record = self.dir.join(format!("{}.json", file_key(path)));
        if self.claimed.get(&record).is_some_and(|known| known != path) {
            return Err("Conflicting draft names. Review existing changes first.".into());
        }
        Ok(record)
    }

    fn load(&mut self) -> Result<Vec<Change>> {
        let mut changes = vec![];
        for item in fs::read_dir(&self.dir).map_err(error)? {
            let file = item.map_err(error)?.path();
            if file.extension().is_none_or(|ext| ext != "json") || !inspect(&file, false)? {
                continue;
            }
            let data = fs::read(&file).map_err(error)?;
            let (root, path, before, text): (String, String, Option<String>, String) =
                serde_json::from_slice(&data)
                    .map_err(|_| format!("Cannot read saved draft. Review {}", file.display()))?;
            if root != self.root || file != self.record(&path)? {
                return Err(format!(
                    "Draft belongs to another note or folder. Review {}",
                    file.display()
                ));
            }
            changes.push(Change {
                path,
                before,
                after: Some(text),
            });
        }
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        for change in &changes {
            self.claimed
                .insert(self.record(&change.path)?, change.path.clone());
        }
        Ok(changes)
    }

    fn save(&mut self, path: &str, before: Option<&str>, text: &str) -> Result<()> {
        let file = self.record(path)?;
        let existing = inspect(&file, false)?;
        if existing && !self.claimed.contains_key(&file) {
            return Err(format!(
                "Reopen this folder to recover the existing draft of {path}."
            ));
        }
        let record =
            serde_json::to_string(&(&self.root, path, before, text)).map_err(|e| e.to_string())?;
        let tmp = staged(&file, &record)?;
        let result = if existing {
            fs::rename(&tmp, &file)
        } else {
            move_new(&tmp, &file)
        };
        if let Err(e) = result {
            let _ = fs::remove_file(tmp);
            return Err(error(e));
        }
        self.claimed.entry(file).or_insert_with(|| path.to_owned());
        Ok(())
    }

    fn clear(&mut self, path: &str) -> Result<()> {
        let file = self.record(path)?;
        if inspect(&file, false)? {
            if !self.claimed.contains_key(&file) {
                return Err(format!(
                    "Reopen this folder before clearing the saved draft of {path}."
                ));
            }
            fs::remove_file(&file).map_err(error)?;
        }
        self.claimed.remove(&file);
        Ok(())
    }
}

fn with_drafts<T: Default>(
    root: &str,
    create: bool,
    f: impl FnOnce(&mut Drafts) -> Result<T>,
) -> Result<T> {
    let mut active = ACTIVE_DRAFTS.lock().map_err(|_| "Draft lock unavailable")?;
    let i = match active.iter().position(|d| d.root == root) {
        Some(i) => i,
        None => {
            let Some(drafts) = Drafts::open(root, create)? else {
                return Ok(T::default());
            };
            active.push(drafts);
            active.len() - 1
        }
    };
    let result = f(&mut active[i]);
    if active[i].claimed.is_empty() {
        active.swap_remove(i);
    }
    result
}

/// Recovery preserves the baseline even if the file changed while offline.
/// Applying a returned Change goes through the same stale-revision checks as typing.
pub fn load_drafts(root: &str) -> Result<Vec<Change>> {
    with_drafts(root, false, Drafts::load)
}

pub fn save_draft(root: &str, path: &str, before: Option<&str>, text: &str) -> Result<()> {
    with_drafts(root, true, |d| d.save(path, before, text))
}

/// Call only after the corresponding revision (or a recovery copy) is safely committed.
pub fn clear_draft(root: &str, path: &str) -> Result<()> {
    with_drafts(root, false, |d| d.clear(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = env::temp_dir().join(format!("stratanote-storage-{}", unique()));
            fs::create_dir(&path).unwrap();
            Self(fs::canonicalize(path).unwrap())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if self
                .0
                .ancestors()
                .all(|p| inspect(p, true).unwrap_or(false))
            {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }
    }

    fn change(path: &str, before: Option<&str>, after: Option<&str>) -> Change {
        Change {
            path: path.into(),
            before: before.map(str::to_owned),
            after: after.map(str::to_owned),
        }
    }

    #[test]
    fn project_collection_excludes_descendants_from_parent_reads_writes_and_sync() {
        let docs = Fixture::new();
        for name in ["", "..", ".hidden", "Bad/Name", "C:bad", "CON", "project."] {
            assert!(new_project(&docs.0, name).is_err());
        }
        let a = new_project(&docs.0, "Atlas").unwrap();
        let b = new_project(&docs.0, "Journal").unwrap();
        assert!(new_project(&docs.0, "Atlas").is_err());
        for p in [&a, &b] {
            fs::write(p.join("Plan.md"), p.to_str().unwrap()).unwrap();
        }
        let outside = Vault::pinned(docs.0.to_str().unwrap()).unwrap();
        let inside = Vault::pinned(a.to_str().unwrap()).unwrap();
        assert_eq!(inside.snapshot().unwrap().len(), 1);
        assert!(outside.catalog().unwrap().is_empty());
        assert!(outside.snapshot().unwrap().is_empty());
        let path = format!("{COLLECTION}/Atlas/Plan.md");
        assert!(outside.read_note(&path).is_err());
        assert!(outside
            .apply(vec![change(&path, None, Some("cross project"))])
            .is_err());
        assert!(Vault::default()
            .bind(docs.0.join(COLLECTION), false)
            .is_err());
        assert_eq!(
            fs::read_to_string(a.join("Plan.md")).unwrap(),
            a.to_str().unwrap()
        );
        fs::rename(docs.0.join(COLLECTION), docs.0.join("Renamed")).unwrap();
        assert!(outside.snapshot().unwrap().is_empty());
        fs::create_dir(docs.0.join(COLLECTION)).unwrap();
        assert!(new_project(&docs.0, "Existing folder").is_err());
    }
    #[test]
    fn first_note_folder_is_exclusive_and_never_adopts_existing_content() {
        let documents = Fixture::new();
        let existing = fresh_folder(&documents.0).unwrap();
        assert_eq!(existing, documents.0.join("Stratanote"));
        fs::write(existing.join("Other.md"), "private").unwrap();
        fs::write(documents.0.join("Stratanote 2"), "keep me").unwrap();
        let new = fresh_folder(&documents.0).unwrap();
        assert_eq!(new, documents.0.join("Stratanote 3"));
        assert!(collect(&new).unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(existing.join("Other.md")).unwrap(),
            "private"
        );
        assert_eq!(
            fs::read_to_string(documents.0.join("Stratanote 2")).unwrap(),
            "keep me"
        );
    }

    #[test]
    fn pinned_worker_stays_on_exact_folder_and_refuses_wrong_path() {
        let fixture = Fixture::new();
        let root = fixture.0.to_str().unwrap();
        let worker = Vault::pinned(root).unwrap();
        assert_eq!(worker.root().unwrap(), fixture.0);
        assert!(Vault::pinned(&format!("{root}\\missing")).is_err());
        assert!(Vault::pinned(&format!("{root}\\.")).is_err());
        worker
            .apply(vec![change("Worker.md", None, Some("note"))])
            .unwrap();
        assert_eq!(worker.snapshot().unwrap(), vec![note("Worker.md", "note")]);
        worker
            .apply(vec![change("Worker.md", Some("note"), None)])
            .unwrap();
        let trash = worker.trash().unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].path, "Worker.md");
        worker.restore(&trash[0].id).unwrap();
        assert!(worker.trash().unwrap().is_empty());
    }

    #[test]
    fn native_drafts_survive_a_process_exit_and_preserve_intervening_edits() {
        const CHILD: &str = "STRATANOTE_DRAFT_CRASH_FIXTURE";
        if let Some(scratch) = env::var_os(CHILD) {
            let folder = fs::canonicalize(scratch).unwrap();
            let parent = fs::canonicalize(env::temp_dir()).unwrap();
            assert_eq!(folder.parent(), Some(parent.as_path()));
            assert!(folder
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("stratanote-storage-"));
            assert!(fs::read_dir(&folder).unwrap().next().is_none());
            let root = folder.to_str().unwrap();
            create(&folder.join("Note.md"), "disk").unwrap();
            save_draft(root, "Note.md", Some("disk"), "first").unwrap();
            save_draft(root, "Note.md", Some("disk"), "last\r\n📝").unwrap();
            save_draft(root, "New.md", None, "").unwrap();
            std::process::exit(73);
        }
        let fixture = Fixture::new();
        let root = fixture.0.to_str().unwrap();
        let mut child = std::process::Command::new(env::current_exe().unwrap());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            child.creation_flags(0x08000000);
        }
        let (_, module) = module_path!().split_once("::").unwrap();
        let test = format!(
            "{module}::native_drafts_survive_a_process_exit_and_preserve_intervening_edits"
        );
        let output = child
            .args(["--exact", &test, "--test-threads=1"])
            .env(CHILD, root)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(73),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("Note.md")).unwrap(),
            "disk"
        );
        assert!(!fixture.0.join("New.md").exists());
        assert!(save_draft(root, "Note.md", Some("disk"), "lost update").is_err());
        assert!(clear_draft(root, "Note.md").is_err());
        fs::write(fixture.0.join("Note.md"), "other editor").unwrap();
        let drafts = load_drafts(root).unwrap();
        assert_eq!(
            drafts,
            vec![
                change("New.md", None, Some("")),
                change("Note.md", Some("disk"), Some("last\r\n📝"))
            ]
        );
        let session = Vault::pinned(root).unwrap();
        assert!(session
            .apply(drafts.clone())
            .unwrap_err()
            .contains("Conflict"));
        assert_eq!(
            session.snapshot().unwrap(),
            vec![note("Note.md", "other editor")]
        );
        assert_eq!(load_drafts(root).unwrap(), drafts);
        let mut copies = drafts;
        copies[1].path = "Recovered.md".into();
        copies[1].before = None;
        session.apply(copies).unwrap();
        clear_draft(root, "New.md").unwrap();
        assert_eq!(load_drafts(root).unwrap().len(), 1);
        clear_draft(root, "Note.md").unwrap();
        assert!(load_drafts(root).unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(fixture.0.join("Recovered.md")).unwrap(),
            "last\r\n📝"
        );
    }

    #[test]
    fn native_drafts_are_scoped_locked_and_ignore_unfinished_staging_files() {
        let a = Fixture::new();
        let b = Fixture::new();
        let x = a.0.to_str().unwrap();
        let y = b.0.to_str().unwrap();
        assert!(save_draft(x, "../escape.md", None, "x").is_err());
        save_draft(x, "Nested/Title.md", None, "a").unwrap();
        assert!(Drafts::open(x, false).is_err());
        assert!(save_draft(x, "Nested/title.md", None, "different").is_err());
        assert!(load_drafts(y).unwrap().is_empty());
        save_draft(y, "Nested/Title.md", None, "b").unwrap();
        let folder = a.0.join(".test-profile").join("drafts").join(file_key(x));
        create(&folder.join(".stratanote-staging.tmp"), "partial").unwrap();
        assert_eq!(
            load_drafts(x).unwrap(),
            vec![change("Nested/Title.md", None, Some("a"))]
        );
        assert_eq!(
            load_drafts(y).unwrap(),
            vec![change("Nested/Title.md", None, Some("b"))]
        );
        clear_draft(x, "Nested/Title.md").unwrap();
        clear_draft(y, "Nested/Title.md").unwrap();
        clear_draft(y, "Nested/Title.md").unwrap();
    }

    #[test]
    fn native_drafts_refuse_damaged_or_misplaced_records_without_erasing_them() {
        let fixture = Fixture::new();
        let root = fixture.0.to_str().unwrap();
        let d = Drafts::open(root, true).unwrap().unwrap();
        let record = d.record("Field.md").unwrap();
        drop(d);
        for data in [
            "{".to_string(),
            serde_json::to_string(&("Other", "Field.md", "before", "after")).unwrap(),
            serde_json::to_string(&(root, "../Bad.md", "before", "after")).unwrap(),
            serde_json::to_string(&(root, "Other.md", "before", "after")).unwrap(),
        ] {
            fs::write(&record, &data).unwrap();
            assert!(load_drafts(root).is_err());
            assert!(clear_draft(root, "Field.md").is_err());
            assert_eq!(fs::read_to_string(&record).unwrap(), data);
        }
    }

    fn renamed() -> Vec<Change> {
        vec![
            change("Nested/New.md", None, Some("content")),
            change("Link.md", Some("[[Old]]"), Some("[[Nested/New]]")),
            change("Old.md", Some("content"), None),
        ]
    }

    // Leave the files exactly as they would be after the OS released the
    // writer lock, before any rollback or normal journal cleanup ran.
    fn interrupt(root: &Path, completed: usize) {
        fs::write(root.join("Old.md"), "content").unwrap();
        fs::write(root.join("Link.md"), "[[Old]]").unwrap();
        let changes = renamed();
        let journal = Journal::acquire(root).unwrap();
        journal.begin(root, &changes).unwrap();
        for c in &changes[..completed] {
            write_one(root, c).unwrap();
        }
    }

    #[test]
    fn interrupted_rename_recovers_at_each_write_boundary_and_is_idempotent() {
        for count in 0..=3 {
            let fixture = Fixture::new();
            let root = &fixture.0;
            interrupt(root, count);
            assert!(commit(root, vec![change("Other.md", None, Some("edit"))]).is_err());
            recover_interrupted(root).unwrap();
            recover_interrupted(root).unwrap();
            let completed = count == 3;
            assert_eq!(root.join("Old.md").exists(), !completed);
            assert_eq!(root.join("Nested/New.md").exists(), completed);
            assert_eq!(
                fs::read_to_string(root.join("Link.md")).unwrap(),
                if completed {
                    "[[Nested/New]]"
                } else {
                    "[[Old]]"
                }
            );
            assert_eq!(collect(root).unwrap().len(), 2);
            if count > 0 {
                assert!(!removed(root).unwrap().is_empty());
            }
            commit(root, vec![change("Other.md", None, Some("edit"))]).unwrap();
        }
    }

    #[test]
    fn fresh_process_recovers_a_writer_exit_before_the_last_rename_step() {
        const CHILD: &str = "STRATANOTE_STORAGE_CRASH_FIXTURE";
        if let Some(scratch) = env::var_os(CHILD) {
            let root = fs::canonicalize(scratch).unwrap();
            let parent = fs::canonicalize(env::temp_dir()).unwrap();
            assert_eq!(root.parent(), Some(parent.as_path()));
            assert!(root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("stratanote-storage-"));
            assert!(fs::read_dir(&root).unwrap().next().is_none());
            create(&root.join("Old.md"), "content").unwrap();
            create(&root.join("Link.md"), "[[Old]]").unwrap();
            let journal = Journal::acquire(&root).unwrap();
            let changes = renamed();
            journal.begin(&root, &changes).unwrap();
            for c in &changes[..2] {
                write_one(&root, c).unwrap();
            }
            // No Rust destructors, no explicit unlock, no normal commit cleanup.
            std::process::exit(73);
        }

        let fixture = Fixture::new();
        let root = &fixture.0;
        let mut child = std::process::Command::new(env::current_exe().unwrap());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            child.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let (_, module) = module_path!().split_once("::").unwrap();
        let test =
            format!("{module}::fresh_process_recovers_a_writer_exit_before_the_last_rename_step");
        let output = child
            .args(["--exact", &test, "--test-threads=1"])
            .env(CHILD, root)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(73),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(root.join("Nested/New.md").exists());
        recover_interrupted(root).unwrap();
        assert_eq!(fs::read_to_string(root.join("Link.md")).unwrap(), "[[Old]]");
        assert_eq!(fs::read_to_string(root.join("Old.md")).unwrap(), "content");
        assert!(!root.join("Nested/New.md").exists());
    }

    #[test]
    fn interrupted_recovery_never_replaces_external_edits() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        interrupt(root, 2);
        fs::write(root.join("Link.md"), "work from another editor").unwrap();
        let message = recover_interrupted(root).unwrap_err();
        assert!(message.contains("Link.md"));
        recover_interrupted(root).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("Link.md")).unwrap(),
            "work from another editor"
        );
        assert_eq!(fs::read_to_string(root.join("Old.md")).unwrap(), "content");
        assert!(!root.join("Nested/New.md").exists());
        assert!(removed(root)
            .unwrap()
            .iter()
            .any(|entry| entry.path == "Link.md"));
    }

    #[test]
    fn recovery_rejects_other_roots_malformed_journals_and_active_writers() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        {
            let journal = Journal::acquire(root).unwrap();
            assert!(Journal::acquire(root).is_err());
            journal.begin(&root.join("unrelated"), &renamed()).unwrap();
        }
        assert!(recover_interrupted(root).is_err());
        {
            let journal = Journal::acquire(root).unwrap();
            fs::write(&journal.pending, b"partial").unwrap();
        }
        assert!(recover_interrupted(root).is_err());
        assert!(collect(root).unwrap().is_empty());
    }

    fn note(path: &str, text: &str) -> Note {
        Note {
            path: path.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn restore_fresh_checks_all_paths_and_never_replaces_existing_files() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        for bad in [
            "../escape.md",
            "A.md",
            "a.md",
            "A.md/child.md",
            ".hidden.md",
            "A.txt",
        ] {
            assert!(restore_fresh(root, vec![note("A.md", "x"), note(bad, "y")]).is_err());
            assert!(fs::read_dir(root).unwrap().next().is_none());
        }
        fs::write(root.join(".private"), "untouched").unwrap();
        assert!(restore_fresh(root, vec![note("New.md", "text")]).is_err());
        assert!(!root.join("New.md").exists());
        assert_eq!(
            fs::read_to_string(root.join(".private")).unwrap(),
            "untouched"
        );
    }

    #[test]
    fn fresh_restore_round_trips_unicode_line_endings_and_empty_notes() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        let original = || vec![note("A.md", ""), note("Notes/☀️.md", "Café\r\n")];
        restore_fresh(root, original()).unwrap();
        let opened = Vault(Mutex::new(Some(root.clone())));
        assert_eq!(opened.root().unwrap(), *root);
        assert_eq!(opened.snapshot().unwrap(), original());
        assert!(restore_fresh(root, original()).is_err());
    }

    #[test]
    fn saves_survive_new_session_and_scan_ignores_private_files() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        let mut prev = None;
        for n in 0..24 {
            let value = format!("# Café 🔭\r\n\r\nRevision {n}\r\n");
            commit(
                root,
                vec![change("Nested/Test.md", prev.as_deref(), Some(&value))],
            )
            .unwrap();
            prev = Some(value);
        }
        fs::write(root.join(".private.md"), "hidden").unwrap();
        fs::write(root.join("invalid.md"), [0xff]).unwrap();
        fs::write(root.join("ignore.txt"), "ignored").unwrap();
        let reopened = Vault(Mutex::new(Some(root.clone())));
        let notes = reopened.run(collect).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].path, "Nested/Test.md");
        assert_eq!(notes[0].text, prev.unwrap());
        assert!(removed(root).unwrap().is_empty());
    }

    #[test]
    fn preflight_prevents_stale_batch_and_protects_existing_files() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        fs::write(root.join("A.md"), "one").unwrap();
        fs::write(root.join("B.md"), "external").unwrap();
        assert!(commit(
            root,
            vec![
                change("A.md", Some("one"), Some("two")),
                change("B.md", Some("old"), None),
            ]
        )
        .unwrap_err()
        .contains("Conflict"));
        assert_eq!(fs::read_to_string(root.join("A.md")).unwrap(), "one");
        assert!(commit(root, vec![change("B.md", None, Some("new"))]).is_err());
        assert!(create(&root.join("B.md"), "new").is_err());
        assert_eq!(fs::read_to_string(root.join("B.md")).unwrap(), "external");
        assert!(commit(root, vec![change("gone.md", Some("old"), Some("new"))]).is_err());
    }

    #[test]
    fn move_delete_restore_and_refuse_collision() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        fs::write(root.join("A.md"), "alpha").unwrap();
        fs::write(root.join("B.md"), "[[A]]").unwrap();
        commit(
            root,
            vec![
                change("A.md", Some("alpha"), None),
                change("B.md", Some("[[A]]"), Some("[[Notes/C]]")),
                change("Notes/C.md", None, Some("alpha")),
            ],
        )
        .unwrap();
        assert!(!root.join("A.md").exists());
        assert_eq!(
            fs::read_to_string(root.join("B.md")).unwrap(),
            "[[Notes/C]]"
        );
        commit(root, vec![change("Notes/C.md", Some("alpha"), None)]).unwrap();
        let entry = removed(root)
            .unwrap()
            .into_iter()
            .find(|v| v.path == "Notes/C.md")
            .unwrap();
        let path = root.join("Notes/C.md");
        fs::write(&path, "other").unwrap();
        assert!(recover(root, &entry.id).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "other");
        fs::remove_file(&path).unwrap();
        recover(root, &entry.id).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "alpha");
        assert!(recover(root, &entry.id).is_err());
    }

    #[test]
    fn rollback_if_second_write_fails_after_preflight() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        // The first file now occupies the second file's parent directory.
        assert!(commit(
            root,
            vec![
                change("Parent.md", None, Some("first")),
                change("Parent.md/Child.md", None, Some("second")),
            ]
        )
        .is_err());
        assert!(!root.join("Parent.md").exists());
        assert!(collect(root).unwrap().is_empty());
    }

    #[test]
    fn rejects_unsafe_paths_and_duplicate_targets() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        for bad in [
            "",
            "../other.md",
            "nested/../../other.md",
            "C:/a.md",
            "/a.md",
            "nested\\a.md",
            "x.md:abc.md",
            ".stratanote/a.md",
            "x.txt",
            "COM1.md",
            "LPT².md",
            "folder./a.md",
            "folder /a.md",
            "a//b.md",
            "a\0b.md",
        ] {
            assert!(note_path(root, bad, false).is_err(), "{bad}");
        }
        assert!(commit(
            root,
            vec![
                change("A.md", None, Some("a")),
                change("a.md", None, Some("b")),
            ]
        )
        .is_err());
    }

    #[test]
    fn example_is_opt_in_and_never_reseeds_existing_folder() {
        let fixture = Fixture::new();
        let root = example(&fixture.0).unwrap();
        assert_eq!(collect(&root).unwrap().len(), 12);
        fs::write(root.join("Field notes.md"), "personal").unwrap();
        fs::remove_file(root.join("Weather journal.md")).unwrap();
        let reopened = example(&fixture.0).unwrap();
        assert_eq!(collect(&reopened).unwrap().len(), 11);
        assert_eq!(
            fs::read_to_string(reopened.join("Field notes.md")).unwrap(),
            "personal"
        );
    }
}
