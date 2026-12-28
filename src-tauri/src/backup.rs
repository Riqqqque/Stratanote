use crate::storage::{self, Note, Vault};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::Write,
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};
use tauri::{Manager, State};

#[derive(Default)]
pub struct Destination(Mutex<Option<PathBuf>>);

fn ordinary(folder: &Path) -> Result<(), String> {
    if !folder.is_absolute() {
        return Err("Choose an absolute folder.".into());
    }
    for dir in folder.ancestors() {
        let meta = fs::symlink_metadata(dir).map_err(|_| "The folder is unavailable.")?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err("Choose an ordinary folder without links or junctions.".into());
        }
    }
    Ok(())
}

#[tauri::command]
pub fn choose_backup_folder(destination: State<'_, Destination>) -> Result<Option<String>, String> {
    let Some(dir) = rfd::FileDialog::new()
        .set_title("Choose a dedicated backup folder outside your notes")
        .pick_folder()
    else {
        return Ok(None);
    };
    ordinary(&dir)?;
    let value = dir.to_str().ok_or("Choose a Unicode folder.")?.to_owned();
    *destination
        .0
        .lock()
        .map_err(|_| "Backup folder unavailable")? = Some(dir);
    Ok(Some(value))
}

fn run(resource: &Path, request: &Value) -> Result<Value, String> {
    let path = env::var_os("PATH").ok_or("Install Node.js 24 for backups.")?;
    let node = env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join("node.exe"))
        .find(|file| file.is_file())
        .ok_or("Backups require Node.js 24 or later on PATH.")?;
    let mut child = Command::new(node)
        .arg(resource.join("backup/runner.mjs"))
        .current_dir(resource)
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Cannot start the Node backup helper.")?;
    let mut input = child.stdin.take().ok_or("Backup input unavailable.")?;
    let sent = serde_json::to_writer(&mut input, request).is_ok() && input.flush().is_ok();
    drop(input);
    let data = child
        .wait_with_output()
        .map_err(|_| "Backup helper stopped.")?;
    let mut reply = serde_json::from_slice::<Value>(&data.stdout)
        .map_err(|_| "Check Node.js 24 and the backup files next to Stratanote.")?;
    if let Some(message) = reply["error"].as_str() {
        return Err(message.to_owned());
    }
    if !sent || !data.status.success() || reply["result"].is_null() {
        return Err("Incomplete backup response.".into());
    }
    Ok(reply["result"].take())
}

#[tauri::command]
pub async fn archive_action(
    app: tauri::AppHandle,
    vault: State<'_, Vault>,
    destination: State<'_, Destination>,
    mut request: Value,
) -> Result<Value, String> {
    let resource = app
        .path()
        .resource_dir()
        .map_err(|_| "Cannot locate backup helper.")?;
    let op = request["op"]
        .as_str()
        .ok_or("Choose an action.")?
        .to_owned();
    if !matches!(
        op.as_str(),
        "history" | "verify" | "restore" | "backup" | "export"
    ) || !request["options"].is_object()
    {
        return Err("Invalid backup request.".into());
    }
    if op == "export" && (request["provider"] != "github" || request["options"]["ack"] != true) {
        return Err("Confirm plaintext export to a private repository.".into());
    }
    let write = op == "backup" || op == "export";
    if write {
        let root = vault.root()?;
        if root.to_str() != request["root"].as_str() {
            return Err("Reopen the backup dialog for this vault.".into());
        }
        let notes = vault.snapshot()?;
        if vault.root()? != root {
            return Err("The open vault changed.".into());
        }
        if notes.is_empty() {
            return Err("This vault has no Markdown files.".into());
        }
        request["notes"] = json!(notes);
    }
    if request["provider"] == "folder" {
        let path = destination
            .0
            .lock()
            .map_err(|_| "Folder unavailable.")?
            .clone()
            .ok_or("Select a backup folder.")?;
        ordinary(&path)?;
        if request["options"]["folder"].as_str() != path.to_str() {
            return Err("Choose the backup folder again.".into());
        }
        if let Ok(root) = vault.root() {
            let archive = path
                .canonicalize()
                .map_err(|_| "Backup folder unavailable.")?;
            if archive.starts_with(&root) || root.starts_with(&archive) {
                return Err("Use a dedicated folder separate from the vault.".into());
            }
        }
    }
    let restore_dir = if op == "restore" {
        let dir = rfd::FileDialog::new()
            .set_title("Restore Markdown into an empty folder")
            .pick_folder()
            .ok_or("Restore cancelled.")?;
        ordinary(&dir)?;
        if dir
            .read_dir()
            .map_err(|_| "Folder unavailable.")?
            .next()
            .is_some()
        {
            return Err("Restore needs an empty folder.".into());
        }
        if let Ok(root) = vault.root() {
            if dir
                .canonicalize()
                .map_err(|_| "Restore folder unavailable.")?
                .starts_with(&root)
            {
                return Err("Choose a new folder outside the current vault.".into());
            }
        }
        Some(dir)
    } else {
        None
    };
    tauri::async_runtime::spawn_blocking(move || {
        let mut result = run(&resource, &request)?;
        if let Some(folder) = restore_dir {
            let notes: Vec<Note> = serde_json::from_value(result["notes"].take())
                .map_err(|_| "Invalid archive contents.")?;
            let count = notes.len();
            ordinary(&folder)?;
            storage::restore_fresh(&folder, notes)?;
            return Ok(json!({"count":count,"path":folder}));
        }
        Ok(result)
    })
    .await
    .map_err(|_| "Backup operation interrupted.")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_bridge_backs_up_verifies_and_restores_a_fresh_folder() {
        let resource = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let scratch = env::temp_dir().join(format!(
            "stratanote-bridge-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&scratch).unwrap();
        ordinary(&scratch).unwrap();
        let archive = scratch.join("archive");
        let target = scratch.join("recovery");
        for dir in [&archive, &target] {
            fs::create_dir(dir).unwrap();
            ordinary(dir).unwrap();
        }
        let mut request = json!({"op":"backup","provider":"folder","options":{"folder":archive},
            "passphrase":"test only fixture passphrase","notes":[
            {"path":"Folder/Über.md","text":"# Café\r\n[[Field notes]]"},
            {"path":"Field notes.md","text":""}]});
        let version = run(resource, &request).unwrap();
        assert_eq!(version["written"], 2);
        assert_eq!(run(resource, &request).unwrap()["reused"], 2);
        request["op"] = json!("history");
        assert_eq!(
            run(resource, &request).unwrap().as_array().unwrap().len(),
            2
        );
        request["id"] = version["id"].clone();
        request["op"] = json!("verify");
        assert_eq!(run(resource, &request).unwrap()["count"], 2);
        request["op"] = json!("restore");
        let notes: Vec<Note> =
            serde_json::from_value(run(resource, &request).unwrap()["notes"].take()).unwrap();
        storage::restore_fresh(&target, notes).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("Folder/Über.md")).unwrap(),
            "# Café\r\n[[Field notes]]"
        );
        assert_eq!(fs::read(target.join("Field notes.md")).unwrap().len(), 0);
        ordinary(&scratch).unwrap();
        fs::remove_dir_all(scratch).unwrap();
    }
}
