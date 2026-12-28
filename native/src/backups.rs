//! Optional backup panel. All disk, archive and provider work stays on its worker.
use crate::{
    archive::{self, Store, Version},
    panel::{Command, Event, Fields, Item, Out, Page},
    providers,
    storage::{self, Note, Vault},
};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::FileTimeToSystemTime,
};
use zeroize::Zeroize;

pub(crate) fn timestamp(ms: u64) -> String {
    // FILETIME counts 100 ns intervals since 1601. Archives use Unix milliseconds.
    let Some(ticks) = ms
        .checked_add(11_644_473_600_000)
        .and_then(|n| n.checked_mul(10_000))
    else {
        return "Unknown date".into();
    };
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut time = SYSTEMTIME::default();
    // Both structures are live and correctly sized for the duration of the call.
    if unsafe { FileTimeToSystemTime(&file, &mut time) } == 0 {
        return "Unknown date".into();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    )
}

fn display(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(host) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{host}")
    } else {
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
    }
}

fn separate(path: &Path, other: &Path) -> Result<(), String> {
    // Both paths are canonical. Compare whole components, including on Windows
    // filesystems that preserve spelling but disregard case.
    let path = PathBuf::from(
        path.to_str()
            .ok_or("Choose a Unicode folder.")?
            .to_lowercase(),
    );
    let other = PathBuf::from(
        other
            .to_str()
            .ok_or("Choose a Unicode folder.")?
            .to_lowercase(),
    );
    if path.starts_with(&other) || other.starts_with(&path) {
        return Err("Keep your vault, backup and restore folders separate.".into());
    }
    Ok(())
}

fn folder(path: &Path, root: Option<&str>) -> Result<PathBuf, String> {
    // Check the selected path before canonicalizing, including all junctions.
    archive::directory_store(path)?;
    let canonical = fs::canonicalize(path).map_err(|_| "Folder unavailable.")?;
    if let Some(root) = root {
        separate(&canonical, Path::new(root))?;
    }
    Ok(canonical)
}

fn snapshot(root: Option<&str>) -> Result<Vec<Note>, String> {
    let notes = Vault::pinned(root.ok_or("Open a local vault first.")?)?.snapshot()?;
    if notes.is_empty() {
        return Err("This vault has no Markdown notes.".into());
    }
    Ok(notes)
}

#[derive(Default, PartialEq, Eq)]
enum Target {
    #[default]
    Folder,
    Drive,
    WebDav,
    GitHub,
}

#[derive(Default)]
struct Form {
    target: Target,
    directory: Option<PathBuf>,
    fields: Fields,
    versions: Option<Vec<Version>>,
    start: usize,
}

impl Drop for Form {
    fn drop(&mut self) {
        for value in self.fields.values_mut() {
            value.zeroize();
        }
    }
}

const PAGE_SIZE: usize = 8;

impl Form {
    fn value(&self, key: &str) -> &str {
        self.fields.get(key).map(String::as_str).unwrap_or_default()
    }

    fn page(&self, root: Option<&str>, message: String) -> Page {
        use Item::*;
        let mut items = Vec::new();
        if !message.is_empty() {
            items.push(Text(message));
        }
        if let Some(versions) = &self.versions {
            items.push(Button("back".into(), "Back to destination".into()));
            if versions.is_empty() {
                items.push(Text("No versions yet.".into()));
            } else {
                items.push(Text(
                    "Verify reads every note. Restore writes to a new, empty folder.".into(),
                ));
            }
            if self.start > 0 {
                items.push(Button("newer".into(), "Newer versions".into()));
            }
            for v in versions.iter().skip(self.start).take(PAGE_SIZE) {
                let short = v.id.get(..8).unwrap_or(&v.id);
                if v.damaged {
                    items.push(Text(format!("Damaged version · {short} · unavailable")));
                } else {
                    items.push(Label(format!(
                        "{} · {} notes · {short}",
                        timestamp(v.at),
                        v.count
                    )));
                    items.push(Button(format!("verify/{}", v.id), "Verify".into()));
                    items.push(Button(format!("restore/{}", v.id), "Restore…".into()));
                }
            }
            if self.start + PAGE_SIZE < versions.len() {
                items.push(Button("older".into(), "Older versions".into()));
            }
            return Page::new("Version history", items);
        }

        items.push(Text(if root.is_some() {
            "Back up the open Markdown folder or recover an earlier version into a new folder."
                .into()
        } else {
            "Recover a backup into an empty folder. Open a local vault to create a backup.".into()
        }));
        let mut choices = vec![
            ("folder".into(), "Folder or Google Drive for desktop".into()),
            ("drive".into(), "Google Drive API".into()),
            ("webdav".into(), "WebDAV".into()),
        ];
        if root.is_some() {
            choices.push((
                "github".into(),
                "Private GitHub repository · plaintext export".into(),
            ));
        }
        let selected = match self.target {
            Target::Folder => 0,
            Target::Drive => 1,
            Target::WebDav => 2,
            Target::GitHub => 3,
        };
        items.push(Select("Destination".into(), selected, choices));
        let input = |key: &str, label: &str, secret| {
            Input(key.into(), label.into(), self.value(key).into(), secret)
        };
        match self.target {
            Target::Folder => {
                items.push(Picker(
                    "pick".into(),
                    "Dedicated backup folder".into(),
                    self.directory.as_deref().map(display),
                ));
                if self.directory.is_some() {
                    items.push(Text("For Google Drive, use a local mirrored folder. Check upload completion in Drive.".into()));
                }
            }
            Target::Drive => {
                items.push(input("folderId", "Google Drive folder ID", false));
                items.push(input("token", "OAuth access token", true));
            }
            Target::WebDav => {
                items.push(input("endpoint", "HTTPS collection URL", false));
                items.push(input("username", "Username", false));
                items.push(input("password", "App password", true));
            }
            Target::GitHub => {
                items.push(input(
                    "repo",
                    "Private repository · owner/repository",
                    false,
                ));
                items.push(input("token", "Repository access token", true));
                items.push(Text(
                    "Repository readers and workflows can access every exported filename and note."
                        .into(),
                ));
                items.push(Check(
                    "ack".into(),
                    "Upload all Markdown notes as plaintext to a new private branch".into(),
                    false,
                ));
                items.push(Danger("export".into(), "Export Markdown".into()));
            }
        };
        if self.target != Target::GitHub {
            items.push(input("passphrase", "Backup passphrase", true));
            items.push(Text("Keep your passphrase safe. It cannot be reset. Choose one dedicated destination per vault.".into()));
            if root.is_some() {
                items.push(Primary("backup".into(), "Back up now".into()));
            }
            items.push(Button("history".into(), "Version history".into()));
        }
        Page::new("Backups and export", items)
    }

    fn store(&self, root: Option<&str>) -> Result<Box<dyn Store>, String> {
        match self.target {
            Target::Folder => {
                let path = self
                    .directory
                    .as_deref()
                    .ok_or("Choose a backup folder first.")?;
                if folder(path, root)? != path {
                    return Err("The backup folder changed. Choose it again.".into());
                }
                Ok(Box::new(archive::directory_store(path)?))
            }
            Target::Drive => providers::store(
                "drive",
                &json!({
                    "folderId":self.value("folderId").trim(), "token":self.value("token").trim(),
                }),
            ),
            Target::WebDav => providers::store(
                "webdav",
                &json!({
                    "endpoint":self.value("endpoint").trim(), "username":self.value("username"), "password":self.value("password"),
                }),
            ),
            _ => Err("Choose a backup destination first.".into()),
        }
    }

    fn restore_folder(&self, root: Option<&str>, path: &Path) -> Result<PathBuf, String> {
        let target = folder(path, root)?;
        if let Some(source) = &self.directory {
            separate(&target, source)?;
        }
        if fs::read_dir(&target)
            .map_err(|_| "Restore folder unavailable.")?
            .next()
            .is_some()
        {
            return Err("Choose an empty folder to restore your notes.".into());
        }
        Ok(target)
    }

    fn recover(
        &self,
        root: Option<&str>,
        id: &str,
        target: Option<&Path>,
    ) -> Result<String, String> {
        let mut store = self.store(root)?;
        let recovered = archive::restore(store.as_mut(), self.value("passphrase"), id)?;
        let count = recovered.notes.len();
        if let Some(path) = target {
            // The download can take time. Recheck both location and emptiness.
            if self.restore_folder(root, path)? != path {
                return Err("The restore folder changed. Choose it again.".into());
            }
            storage::restore_fresh(path, recovered.notes)?;
            Ok(format!(
                "Restored and verified {count} notes in {}",
                display(path)
            ))
        } else {
            Ok(format!("Verified all {count} notes."))
        }
    }

    fn action(
        &mut self,
        root: Option<&str>,
        id: &str,
        mut fields: Fields,
        out: &Out,
    ) -> Result<String, String> {
        if let Some(versions) = &self.versions {
            match id {
                "back" => self.versions = None,
                "newer" => self.start = self.start.saturating_sub(PAGE_SIZE),
                "older" if self.start + PAGE_SIZE < versions.len() => self.start += PAGE_SIZE,
                _ => {
                    let (op, version) = id.split_once('/').ok_or("Choose a version.")?;
                    if !versions
                        .iter()
                        .skip(self.start)
                        .take(PAGE_SIZE)
                        .any(|v| !v.damaged && v.id == version)
                    {
                        return Err("Choose an available version.".into());
                    }
                    return match op {
                        "verify" => self.recover(root, version, None),
                        "restore" => {
                            let Some(selected) = rfd::FileDialog::new()
                                .set_title("Restore Markdown into an empty folder")
                                .pick_folder()
                            else {
                                return Ok(String::new());
                            };
                            let path = self.restore_folder(root, &selected)?;
                            self.recover(root, version, Some(&path))
                        }
                        _ => Err("Choose a version.".into()),
                    };
                }
            }
            return Ok(String::new());
        }
        if matches!(id, "home" | "folder" | "drive" | "webdav" | "github") {
            for value in fields.values_mut() {
                value.zeroize();
            }
            let target = match id {
                "home" | "folder" => Target::Folder,
                "drive" => Target::Drive,
                "webdav" => Target::WebDav,
                "github" if root.is_some() => Target::GitHub,
                _ => return Err("Open a local vault before exporting.".into()),
            };
            *self = Self::default();
            self.target = target;
            return Ok(String::new());
        }
        for value in self.fields.values_mut() {
            value.zeroize();
        }
        self.fields = fields;
        if self.target == Target::GitHub {
            if id != "export" || self.value("ack") != "1" {
                return Err("Confirm the plaintext export first.".into());
            }
            let notes = snapshot(root)?;
            let result = providers::export_github(
                &json!({
                    "repo":self.value("repo").trim(), "token":self.value("token").trim(), "ack":true,
                }),
                &notes,
            )?;
            *self = Self::default();
            return Ok(format!(
                "Exported {} notes to {} / {} · commit {}",
                notes.len(),
                result["branch"].as_str().unwrap_or_default(),
                result["path"].as_str().unwrap_or_default(),
                result["commit"].as_str().unwrap_or_default()
            ));
        }
        match id {
            "pick" if self.target == Target::Folder => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Choose a dedicated backup folder outside your vault")
                    .pick_folder()
                {
                    self.directory = Some(folder(&path, root)?);
                }
            }
            "backup" => {
                let notes = snapshot(root)?;
                let mut store = self.store(root)?;
                let result = archive::backup(store.as_mut(), self.value("passphrase"), &notes)?;
                let status = format!("Last backup {}", timestamp(result.at));
                let _ = out.send(Event::Status(status.clone()));
                return Ok(format!(
                    "{status} · {} notes, {} new objects, {} reused.",
                    result.count, result.written, result.reused
                ));
            }
            "history" => {
                let mut store = self.store(root)?;
                self.versions = Some(archive::history(store.as_mut(), self.value("passphrase"))?);
                self.start = 0;
            }
            _ => return Err("Choose a backup action.".into()),
        }
        Ok(String::new())
    }
}

pub fn run(root: Option<String>, rx: Receiver<Command>, out: Out) {
    let root = root.as_deref();
    let mut form = None;
    for command in rx {
        match command {
            Command::Open => {
                let fresh = Form::default();
                if out
                    .send(Event::Show(fresh.page(root, String::new())))
                    .is_err()
                {
                    return;
                }
                form = Some(fresh);
            }
            Command::Action(id, fields) => {
                let Some(current) = form.as_mut() else {
                    continue;
                };
                if out.send(Event::Working(true)).is_err() {
                    return;
                }
                let result = match current.action(root, &id, fields, &out) {
                    Ok(message) => Event::Show(current.page(root, message)),
                    Err(message) => Event::Error(message),
                };
                if out.send(result).is_err() || out.send(Event::Working(false)).is_err() {
                    return;
                }
            }
            Command::Close => form = None,
            Command::Stop => return,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn folder_opens_directly_and_switching_clears_previous_destination() {
        let (out, _) = crate::panel::Out::channel();
        let mut form = Form::default();
        let page = form.page(Some("vault"), String::new());
        assert!(page
            .items
            .iter()
            .any(|item| matches!(item,Item::Select(_,0,options) if options.len()==4)));
        assert!(page
            .items
            .iter()
            .any(|item| matches!(item, Item::Picker(_, _, None))));
        form.directory = Some(PathBuf::from("old folder"));
        form.fields.insert("passphrase".into(), "previous".into());
        form.action(
            Some("vault"),
            "drive",
            Fields::from([("passphrase".into(), "typed".into())]),
            &out,
        )
        .unwrap();
        assert!(form.fields.is_empty() && form.directory.is_none());
        let next = form.page(Some("vault"), String::new());
        assert!(next
            .items
            .iter()
            .any(|item| matches!(item, Item::Select(_, 1, _))));
        assert!(next.items.iter().any(
            |item| matches!(item,Item::Input(id,_,text,true) if id=="passphrase" && text.is_empty())
        ));
    }

    #[test]
    fn worker_requires_acknowledgment_and_resets_on_close() {
        let (send, commands) = channel();
        let (out, events) = crate::panel::Out::channel();
        send.send(Command::Open).unwrap();
        send.send(Command::Action("github".into(), Fields::new()))
            .unwrap();
        send.send(Command::Action(
            "export".into(),
            Fields::from([("ack".into(), "0".into())]),
        ))
        .unwrap();
        send.send(Command::Close).unwrap();
        send.send(Command::Action("export".into(), Fields::new()))
            .unwrap();
        send.send(Command::Open).unwrap();
        send.send(Command::Stop).unwrap();
        run(Some("unused".into()), commands, out);
        let mut iter = events.into_iter();
        assert!(matches!(iter.next(), Some(Event::Show(_))));
        assert!(matches!(iter.next(), Some(Event::Working(true))));
        assert!(
            matches!(iter.next(),Some(Event::Show(p)) if p.items.iter().any(|i|matches!(i,Item::Check(_,_,false))))
        );
        assert!(matches!(iter.next(), Some(Event::Working(false))));
        assert!(matches!(iter.next(), Some(Event::Working(true))));
        assert!(matches!(iter.next(),Some(Event::Error(s)) if s.contains("plaintext")));
        assert!(matches!(iter.next(), Some(Event::Working(false))));
        assert!(matches!(iter.next(),Some(Event::Show(p)) if p.title=="Backups and export"));
        assert!(iter.next().is_none());
    }

    #[test]
    fn no_vault_still_allows_history_but_no_uploads() {
        let (out, _) = crate::panel::Out::channel();
        let mut form = Form::default();
        assert!(form.action(None, "github", Fields::new(), &out).is_err());
        form.action(None, "folder", Fields::new(), &out).unwrap();
        let screen = form.page(None, String::new());
        assert!(screen.items.iter().any(|item| matches!(item,Item::Select(_,_,choices) if choices.iter().all(|(id,_)|id!="github"))));
        assert!(screen
            .items
            .iter()
            .any(|i| matches!(i, Item::Button(id,_) if id=="history")));
        assert!(!screen
            .items
            .iter()
            .any(|i| matches!(i, Item::Primary(_, _))));
        assert!(form.action(None, "backup", Fields::new(), &out).is_err());
        assert_eq!(timestamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(timestamp(u64::MAX), "Unknown date");
    }

    #[test]
    fn native_panel_backs_up_then_verifies_and_restores_outside_vault() {
        let mut random = [0u8; 12];
        getrandom::fill(&mut random).unwrap();
        let scratch =
            std::env::temp_dir().join(format!("stratanote-panel-{}", hex::encode(random)));
        fs::create_dir(&scratch).unwrap();
        let vault = scratch.join("Notes");
        let archive = scratch.join("Archive");
        let restored = scratch.join("Recovered");
        for dir in [&vault, &archive, &restored] {
            fs::create_dir(dir).unwrap();
        }
        let vault = folder(&vault, None).unwrap();
        let root = vault.to_str();
        let text = "# Café\r\n[[Lac]]";
        fs::write(vault.join("Über.md"), text).unwrap();
        let (out, events) = crate::panel::Out::channel();
        let mut form = Form::default();
        form.action(root, "folder", Fields::new(), &out).unwrap();
        assert!(folder(&scratch, root).is_err());
        assert!(folder(&vault, root).is_err());
        form.directory = Some(folder(&archive, root).unwrap());
        // The native picker stores a canonical (verbatim on Windows) path.
        form.store(root).expect("canonical archive folder");
        assert!(form.restore_folder(root, &archive).is_err());
        let fields = Fields::from([("passphrase".into(), "Synthetic backup passphrase".into())]);
        form.action(root, "backup", fields.clone(), &out).unwrap();
        assert!(matches!(events.try_recv(),Ok(Event::Status(s)) if s.starts_with("Last backup ")));
        form.action(None, "history", fields, &out).unwrap();
        let version = form.versions.as_ref().unwrap()[0].id.clone();
        form.action(None, &format!("verify/{version}"), Fields::new(), &out)
            .unwrap();
        let target = form.restore_folder(None, &restored).unwrap();
        form.recover(None, &version, Some(&target)).unwrap();
        assert_eq!(fs::read_to_string(target.join("Über.md")).unwrap(), text);
        assert!(form.restore_folder(None, &restored).is_err());
        let profile = vault.join(".test-profile");
        for dir in [&profile, &vault, &archive, &target] {
            assert!(!storage::reparse(&fs::symlink_metadata(dir).unwrap()));
            for file in fs::read_dir(dir).unwrap() {
                let file = file.unwrap();
                assert!(file.file_type().unwrap().is_file());
                fs::remove_file(file.path()).unwrap();
            }
            fs::remove_dir(dir).unwrap();
        }
        fs::remove_dir(scratch).unwrap();
    }
}
