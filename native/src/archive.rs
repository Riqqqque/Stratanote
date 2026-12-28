//! The v1 format is shared with backup/archive.mjs. Only encrypted bytes and
//! opaque object names cross the store boundary. Run storage and KDF work on
//! the backup worker, never on the UI thread.
use crate::storage::{reparse, valid_note_name, Note};
use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use hmac::{Hmac, Mac};
use scrypt::{scrypt, Params};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const HEADER: &str = "stratanote-1.key";
const MAGIC: &[u8] = b"Stratanote backup 1";
const SALT: usize = 16;
const NONCE: usize = 12;
const TAG: usize = 16;

#[derive(Debug)]
pub enum StoreError {
    Retry(String),
    Fatal(String),
    Exists,
}

pub trait Store {
    fn list(&mut self) -> Result<Vec<String>, StoreError>;
    fn get(&mut self, name: &str) -> Result<Option<Vec<u8>>, StoreError>;
    /// Create only. An existing key must never be replaced.
    fn put(&mut self, name: &str, bytes: &[u8]) -> Result<(), StoreError>;
}

#[derive(Debug, Clone, Serialize)]
pub struct Backup {
    pub id: String,
    pub at: u64,
    pub count: usize,
    pub written: usize,
    pub reused: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Version {
    pub id: String,
    pub at: u64,
    pub count: usize,
    pub damaged: bool,
}

#[derive(Serialize)]
pub struct Restore {
    pub id: String,
    pub at: u64,
    pub notes: Vec<Note>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    path: String,
    object: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    at: u64,
    entries: Vec<Entry>,
}

fn valid_hex(id: &str, len: usize) -> bool {
    id.len() == len && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn version_id(name: &str) -> Option<&str> {
    let id = name.strip_prefix("version-")?.strip_suffix(".sn")?;
    valid_hex(id, 32).then_some(id)
}

fn data_name(name: &str) -> bool {
    name.strip_prefix("data-")
        .and_then(|v| v.strip_suffix(".sn"))
        .is_some_and(|v| valid_hex(v, 64))
}

pub fn is_archive_key(name: &str) -> bool {
    name == HEADER || version_id(name).is_some() || data_name(name)
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "Could not generate random bytes for backup.")?;
    Ok(bytes)
}

fn retry<T>(mut op: impl FnMut() -> Result<T, StoreError>) -> Result<T, String> {
    for attempt in 0.. {
        match op() {
            Ok(v) => return Ok(v),
            Err(StoreError::Retry(_)) if attempt < 3 => {
                thread::sleep(Duration::from_millis(200 << attempt));
            }
            Err(StoreError::Retry(e) | StoreError::Fatal(e)) => return Err(e),
            Err(StoreError::Exists) => return Err("Unexpected archive object collision.".into()),
        }
    }
    unreachable!()
}

/// A retry after a lost acknowledgement may encounter our own committed object.
/// Compare the stored ciphertext even if the original upload reported success.
fn publish(store: &mut dyn Store, name: &str, bytes: &[u8]) -> Result<(), String> {
    retry(|| match store.put(name, bytes) {
        Ok(()) | Err(StoreError::Exists) => Ok(()),
        Err(e) => Err(e),
    })?;
    let stored = retry(|| {
        store
            .get(name)?
            .ok_or_else(|| StoreError::Retry("Backup upload was not visible.".into()))
    })?;
    if stored != bytes {
        return Err("Upload verification failed. Use one writer per backup destination.".into());
    }
    Ok(())
}

struct Archive {
    keys: Zeroizing<[u8; 64]>,
    names: HashSet<String>,
}

impl Archive {
    fn open(store: &mut dyn Store, password: &str, create: bool) -> Result<Self, String> {
        // Match the original JavaScript trim and UTF-16 length check.
        let trimmed = password
            .trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'));
        if trimmed.encode_utf16().count() < 12 {
            return Err("Use a backup passphrase of at least 12 characters.".into());
        }
        let mut names = HashSet::new();
        for name in retry(|| store.list())? {
            if is_archive_key(&name) && !names.insert(name) {
                return Err("Duplicate objects in backup folder.".into());
            }
        }
        let header = retry(|| store.get(HEADER))?;
        let salt = match &header {
            Some(bytes) if bytes.len() == SALT + NONCE + MAGIC.len() + TAG => {
                let mut value = [0; SALT];
                value.copy_from_slice(&bytes[..SALT]);
                value
            }
            Some(_) => return Err("Invalid backup header.".into()),
            None if names.is_empty() && create => random::<SALT>()?,
            None => return Err("Backup header missing. Check the archive folder.".into()),
        };
        let mut keys = Zeroizing::new([0; 64]);
        let params = Params::new(16, 8, 2, 64).map_err(|_| "Invalid backup KDF parameters.")?;
        scrypt(password.as_bytes(), &salt, &params, &mut *keys)
            .map_err(|_| "Key derivation failed.")?;
        let archive = Self { keys, names };
        if let Some(bytes) = header {
            if archive.decrypt(HEADER, &bytes[SALT..])? != MAGIC {
                return Err("Unsupported archive format.".into());
            }
        } else {
            let mut bytes = salt.to_vec();
            bytes.extend(archive.encrypt(HEADER, MAGIC)?);
            publish(store, HEADER, &bytes)?;
        }
        Ok(archive)
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new_from_slice(&self.keys[..32]).expect("fixed AES-256 key length")
    }

    fn object(&self, data: &[u8]) -> String {
        let mut mac =
            <Hmac<Sha256> as Mac>::new_from_slice(&self.keys[32..]).expect("fixed HMAC key length");
        mac.update(data);
        format!("data-{}.sn", hex::encode(mac.finalize().into_bytes()))
    }

    fn encrypt(&self, name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        let nonce = random::<NONCE>()?;
        let mut bytes = nonce.to_vec();
        let payload = Payload {
            msg: data,
            aad: name.as_bytes(),
        };
        bytes.extend(
            self.cipher()
                .encrypt(&Nonce::from(nonce), payload)
                .map_err(|_| "Encryption failed.")?,
        );
        Ok(bytes)
    }

    fn decrypt(&self, name: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        if bytes.len() < NONCE + TAG {
            return Err("Backup object is missing or incomplete.".into());
        }
        let mut nonce = [0; NONCE];
        nonce.copy_from_slice(&bytes[..NONCE]);
        self.cipher()
            .decrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: &bytes[NONCE..],
                    aad: name.as_bytes(),
                },
            )
            .map_err(|_| {
                "Could not verify backup. Check the passphrase and archive integrity.".into()
            })
    }

    fn manifest(&self, name: &str, data: &[u8]) -> Result<Manifest, String> {
        let plaintext = Zeroizing::new(self.decrypt(name, data)?);
        let manifest: Manifest =
            serde_json::from_slice(&plaintext).map_err(|_| "Invalid version manifest.")?;
        validate_paths(manifest.entries.iter().map(|e| e.path.as_str()))?;
        if manifest.at > (1 << 53) - 1 || manifest.entries.iter().any(|e| !data_name(&e.object)) {
            return Err("Invalid version manifest.".into());
        }
        Ok(manifest)
    }
}

fn validate_paths<'a>(paths: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut files = HashSet::new();
    for path in paths {
        if !valid_note_name(path) || !files.insert(path.to_lowercase()) {
            return Err("Invalid or duplicate note path.".into());
        }
    }
    for name in &files {
        if name
            .match_indices('/')
            .any(|(end, _)| files.contains(&name[..end]))
        {
            return Err("A backup note conflicts with a folder name.".into());
        }
    }
    Ok(())
}

pub fn backup(store: &mut dyn Store, passphrase: &str, notes: &[Note]) -> Result<Backup, String> {
    validate_paths(notes.iter().map(|n| n.path.as_str()))?;
    let mut archive = Archive::open(store, passphrase, true)?;
    let mut written = 0;
    let mut entries = Vec::with_capacity(notes.len());
    for note in notes {
        let bytes = note.text.as_bytes();
        let object = archive.object(bytes);
        if archive.names.insert(object.clone()) {
            publish(store, &object, &archive.encrypt(&object, bytes)?)?;
            written += 1;
        }
        entries.push(Entry {
            path: note.path.clone(),
            object,
        });
    }
    let id = hex::encode(random::<16>()?);
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "Invalid system time.")?
        .as_millis() as u64;
    let name = format!("version-{id}.sn");
    // Publishing the manifest last keeps partial uploads out of version history.
    let manifest = Zeroizing::new(
        serde_json::to_vec(&Manifest { at, entries }).map_err(|_| "Cannot serialize version.")?,
    );
    publish(store, &name, &archive.encrypt(&name, &manifest)?)?;
    Ok(Backup {
        id,
        at,
        count: notes.len(),
        written,
        reused: notes.len() - written,
    })
}

pub fn history(store: &mut dyn Store, passphrase: &str) -> Result<Vec<Version>, String> {
    let archive = Archive::open(store, passphrase, false)?;
    let mut versions = Vec::new();
    for name in &archive.names {
        let Some(id) = version_id(name) else { continue };
        // Network failures propagate. An unreadable manifest does not hide healthy versions.
        let bytes = retry(|| store.get(name))?;
        let manifest = archive
            .manifest(name, bytes.as_deref().unwrap_or_default())
            .ok();
        versions.push(Version {
            id: id.to_owned(),
            at: manifest.as_ref().map_or(0, |m| m.at),
            count: manifest.as_ref().map_or(0, |m| m.entries.len()),
            damaged: manifest.is_none(),
        });
    }
    versions.sort_by_key(|v| std::cmp::Reverse(v.at));
    Ok(versions)
}

pub fn restore(store: &mut dyn Store, passphrase: &str, id: &str) -> Result<Restore, String> {
    if !valid_hex(id, 32) {
        return Err("Choose a backup version.".into());
    }
    let archive = Archive::open(store, passphrase, false)?;
    let name = format!("version-{id}.sn");
    let data = retry(|| store.get(&name))?.ok_or("Backup version not found.")?;
    let manifest = archive.manifest(&name, &data)?;
    let mut texts = HashMap::<String, usize>::new();
    let mut notes: Vec<Note> = Vec::with_capacity(manifest.entries.len());
    for Entry { path, object } in manifest.entries {
        let text = if let Some(&index) = texts.get(&object) {
            notes[index].text.clone()
        } else {
            let encrypted = retry(|| store.get(&object))?.ok_or("Backup object is missing.")?;
            let bytes = archive.decrypt(&object, &encrypted)?;
            if archive.object(&bytes) != object {
                return Err("Backup object does not match its version.".into());
            }
            texts.insert(object, notes.len());
            String::from_utf8(bytes).map_err(|_| "Invalid UTF-8 in backup.")?
        };
        notes.push(Note { path, text });
    }
    Ok(Restore {
        id: id.to_owned(),
        at: manifest.at,
        notes,
    })
}

pub struct DirectoryStore(PathBuf);

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::AlreadyExists => Self::Exists,
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted | io::ErrorKind::TimedOut => {
                Self::Retry(e.to_string())
            }
            #[cfg(windows)]
            _ if matches!(e.raw_os_error(), Some(32 | 33)) => Self::Retry(e.to_string()),
            _ => Self::Fatal(e.to_string()),
        }
    }
}

pub fn directory_store(folder: &Path) -> Result<DirectoryStore, String> {
    if !folder.is_absolute()
        || folder
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("Choose an absolute backup folder without relative components.".into());
    }
    let store = DirectoryStore(folder.to_owned());
    retry(|| store.check())?;
    Ok(store)
}

impl DirectoryStore {
    fn check(&self) -> Result<(), StoreError> {
        // A verbatim Windows prefix alone (e.g. \\?\C:) is a device, not a
        // directory. Visit complete paths from the volume root down instead.
        let ancestors: Vec<_> = self.0.ancestors().collect();
        for dir in ancestors.into_iter().rev() {
            let meta = fs::symlink_metadata(dir)?;
            if reparse(&meta) || !meta.is_dir() {
                return Err(StoreError::Fatal(
                    "Select a real folder without links or junctions.".into(),
                ));
            }
        }
        Ok(())
    }
    fn path(&self, name: &str) -> Result<PathBuf, StoreError> {
        if !is_archive_key(name) {
            return Err(StoreError::Fatal("Invalid archive object name.".into()));
        }
        self.check()?;
        Ok(self.0.join(name))
    }
}

fn check_file(meta: &fs::Metadata) -> Result<(), StoreError> {
    if reparse(meta) || !meta.is_file() {
        Err(StoreError::Fatal(
            "Unexpected link or directory in backup.".into(),
        ))
    } else {
        Ok(())
    }
}

impl Store for DirectoryStore {
    fn list(&mut self) -> Result<Vec<String>, StoreError> {
        self.check()?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            if let Ok(name) = entry.file_name().into_string() {
                if is_archive_key(&name) {
                    check_file(&entry.metadata()?)?;
                    names.push(name);
                }
            }
        }
        Ok(names)
    }
    fn get(&mut self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let path = self.path(name)?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) => check_file(&meta)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        let mut file = options.open(path)?;
        check_file(&file.metadata()?)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }
    fn put(&mut self, name: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let path = self.path(name)?;
        let suffix = hex::encode(random::<16>().map_err(StoreError::Fatal)?);
        let temp = self.0.join(format!(".upload-{suffix}"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let result = file.write_all(bytes).and_then(|_| file.sync_all());
        drop(file);
        // Atomic create-only publication on NTFS. Never replace a complete object.
        let result = result.and_then(|_| fs::hard_link(&temp, path));
        let cleanup = fs::remove_file(temp);
        result.and(cleanup).map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "synthetic archive test 📝";

    fn sample() -> Vec<Note> {
        vec![
            Note {
                path: "湖/Frozen.md".into(),
                text: "\u{feff}Field sample\r\n[[Snow]]".into(),
            },
            Note {
                path: "Snow.MD".into(),
                text: String::new(),
            },
        ]
    }

    #[derive(Default)]
    struct Memory {
        files: HashMap<String, Vec<u8>>,
        lost_ack: bool,
        fail_data: bool,
    }

    impl Store for Memory {
        fn list(&mut self) -> Result<Vec<String>, StoreError> {
            Ok(self.files.keys().cloned().collect())
        }
        fn get(&mut self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
            Ok(self.files.get(name).cloned())
        }
        fn put(&mut self, name: &str, bytes: &[u8]) -> Result<(), StoreError> {
            if self.files.contains_key(name) {
                return Err(StoreError::Exists);
            }
            if self.fail_data && data_name(name) {
                return Err(StoreError::Fatal("Offline".into()));
            }
            self.files.insert(name.to_owned(), bytes.to_vec());
            if std::mem::take(&mut self.lost_ack) {
                return Err(StoreError::Retry("Lost acknowledgement".into()));
            }
            Ok(())
        }
    }

    #[test]
    fn interruption_retry_and_readback() {
        let mut store = Memory {
            lost_ack: true,
            fail_data: true,
            ..Default::default()
        };
        assert_eq!(backup(&mut store, PASS, &sample()).unwrap_err(), "Offline");
        assert_eq!(store.files.len(), 1);
        assert!(store.files.contains_key(HEADER));
        assert!(publish(&mut store, HEADER, b"unexpected").is_err());
        store.fail_data = false;
        let snapshot = backup(&mut store, PASS, &sample()).unwrap();
        assert_eq!((snapshot.written, snapshot.reused), (2, 0));
        assert!(history(&mut store, "wrong passphrase").is_err());
        assert_eq!(
            restore(&mut store, PASS, &snapshot.id).unwrap().notes,
            sample()
        );
        let name = store
            .files
            .keys()
            .find(|name| data_name(name))
            .unwrap()
            .clone();
        store.files.get_mut(&name).unwrap()[0] ^= 1;
        assert!(restore(&mut store, PASS, &snapshot.id).is_err());
        store.files.remove(&name);
        assert_eq!(backup(&mut store, PASS, &sample()).unwrap().written, 1);
        let version = format!("version-{}.sn", snapshot.id);
        store.files.get_mut(&version).unwrap().truncate(20);
        let versions = history(&mut store, PASS).unwrap();
        assert_eq!(versions.len(), 2);
        assert!(!versions[0].damaged && versions[1].damaged);
        assert_eq!(versions[1].id, snapshot.id);
        store.files.remove(HEADER);
        assert!(backup(&mut store, PASS, &[]).is_err());
    }

    #[test]
    fn rejects_unsafe_paths_before_any_upload() {
        let mut store = Memory::default();
        for path in [
            "../private.md",
            "aux.md",
            "A.md/B.md",
            "a.MD",
            "folder\\file.md",
            "x/.private.md",
        ] {
            let notes = ["a.md", path].map(|p| Note {
                path: p.into(),
                text: String::new(),
            });
            assert!(backup(&mut store, PASS, &notes).is_err());
        }
        assert!(restore(&mut store, PASS, "../wrong").is_err());
        assert!(backup(&mut store, "too short", &[]).is_err());
        assert!(store.files.is_empty());
    }

    struct Folder(PathBuf);
    impl Folder {
        fn new() -> Self {
            let folder = std::env::temp_dir().join(format!(
                "stratanote-archive-{}",
                hex::encode(random::<16>().unwrap())
            ));
            fs::create_dir(&folder).unwrap();
            Self(folder)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            // Only remove owned archive files, never recurse through a test path.
            if let Ok(mut store) = directory_store(&self.0) {
                if let Ok(names) = store.list() {
                    for name in names {
                        let _ = fs::remove_file(self.0.join(name));
                    }
                }
                let _ = fs::remove_dir(&self.0);
            }
        }
    }

    #[test]
    fn local_incremental_snapshots_restore_after_reopening() {
        let folder = Folder::new();
        let mut store = directory_store(&folder.0).unwrap();
        let initial = backup(&mut store, PASS, &sample()).unwrap();
        let mut moved = sample();
        moved.pop();
        moved[0].path = "Moved.md".into();
        let next = backup(&mut store, PASS, &moved).unwrap();
        assert_eq!((next.written, next.reused), (0, 1));
        let empty = backup(&mut store, PASS, &[]).unwrap();
        assert!(matches!(
            store.put(HEADER, b"do not replace"),
            Err(StoreError::Exists)
        ));
        assert!(store.get("../invalid").is_err());
        let mut reopened = directory_store(&folder.0).unwrap();
        assert_eq!(reopened.list().unwrap().len(), 6);
        assert_eq!(
            restore(&mut reopened, PASS, &initial.id).unwrap().notes,
            sample()
        );
        assert_eq!(restore(&mut reopened, PASS, &next.id).unwrap().notes, moved);
        assert!(restore(&mut reopened, PASS, &empty.id)
            .unwrap()
            .notes
            .is_empty());
    }

    // Migration-only test. The release binary contains no Node runtime or script.
    #[test]
    #[ignore = "requires Node 24 and the previous archive implementation in the source checkout"]
    fn legacy_round_trip() {
        use std::process::{Command, Stdio};
        let folder = Folder::new();
        let mut store = directory_store(&folder.0).unwrap();
        let first = backup(&mut store, PASS, &sample()).unwrap();
        let mut child = Command::new("node")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../backup"))
            .args([
                "--v8-pool-size=1",
                "--input-type=module",
                "--eval",
                r#"
                import {backup,restore,directoryStore} from './archive.mjs'
                import assert from 'node:assert/strict'
                let data=''
                process.stdin.setEncoding('utf8')
                for await (const chunk of process.stdin) data+=chunk
                const {path,pass,id,notes}=JSON.parse(data)
                const store=directoryStore(path)
                assert.deepEqual((await restore(store,pass,id)).notes,notes)
                notes[0].text+=' 🐦'
                const result=await backup(store,pass,notes)
                assert.equal(result.reused,1)
                process.stdout.write(result.id)
            "#,
            ])
            .env("UV_THREADPOOL_SIZE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = serde_json::json!({"path":folder.0,"pass":PASS,"id":first.id,"notes":sample()});
        serde_json::to_writer(child.stdin.take().unwrap(), &input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let next = String::from_utf8(output.stdout).unwrap();
        let mut expected = sample();
        expected[0].text.push_str(" 🐦");
        assert_eq!(restore(&mut store, PASS, &next).unwrap().notes, expected);
    }
}
