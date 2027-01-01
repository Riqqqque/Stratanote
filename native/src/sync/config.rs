use super::plan::{fingerprint, Baseline};
use crate::{protection, sharing::origin, storage::config_dir};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Server {
    pub endpoint: String,
    pub key: String,
}

impl Server {
    pub fn new(address: &str, key: &str) -> Result<Self, String> {
        let endpoint = origin(address)?;
        let key = key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Enter your server owner key.".into());
        }
        Ok(Self {
            endpoint,
            key: key.to_owned(),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Config {
    pub root: String,
    pub server: Server,
    pub id: String,
    pub paused: bool,
    pub base: Baseline,
    // Remote path -> local path. A separate file keeps pre-scope clients
    // from interpreting this connection as permission for a whole folder.
    #[serde(default)]
    pub links: Option<crate::panel::Fields>,
}

pub(super) fn location(root: &str) -> Result<PathBuf, String> {
    Ok(config_dir()?
        .join("sync")
        .join(format!("{}.v1", fingerprint(root))))
}

pub(super) fn selected(root: &str) -> Result<PathBuf, String> {
    Ok(location(root)?.with_extension("links"))
}

pub(super) fn existing(root: &str) -> Result<PathBuf, String> {
    let all = location(root)?;
    let scoped = selected(root)?;
    if scoped.try_exists().map_err(|e| e.to_string())? {
        if all.try_exists().map_err(|e| e.to_string())? {
            return Err("Two sync profiles exist. Check the connections before syncing.".into());
        }
        return Ok(scoped);
    }
    Ok(all)
}

pub(super) fn forget(root: &str) -> Result<(), String> {
    match fs::remove_file(existing(root)?) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Could not remove the owner connection. {e}")),
    }
}

impl Config {
    pub fn load(root: &str) -> Result<Option<Self>, String> {
        let path = existing(root)?;
        let data = match fs::read_to_string(&path) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let json = protection::unprotect(data)?;
        let cfg: Self = serde_json::from_str(&json).map_err(|_| "Invalid sync settings.")?;
        if cfg.links.is_some() != (path == selected(root)?) {
            return Err("Invalid sync scope.".into());
        }
        cfg.check_binding(root)?;
        Ok(Some(cfg))
    }

    pub fn check_binding(&self, root: &str) -> Result<(), String> {
        let server = Server::new(&self.server.endpoint, &self.server.key)?;
        if self.root != root
            || self.id.is_empty()
            || self.server.endpoint != server.endpoint
            || self.server.key != server.key
        {
            return Err("Invalid owner connection for this folder.".into());
        }
        Ok(())
    }

    // Bind the entire baseline and credentials to this folder and Windows user.
    // Never persist note bodies, even in the temporary file.
    pub fn save(&self) -> Result<(), String> {
        let path = if self.links.is_some() {
            selected(&self.root)?
        } else {
            location(&self.root)?
        };
        let encoded = serde_json::to_string(self).map_err(|_| "Could not encode sync settings.")?;
        let sealed = protection::protect(encoded)?;
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = path.with_extension(format!("{}-{at}.tmp", std::process::id()));
        let io = |e: std::io::Error| format!("Could not save sync settings. {e}");
        fs::create_dir_all(path.parent().unwrap()).map_err(io)?;
        let mut file = fs::File::create_new(&tmp).map_err(io)?;
        let written = file
            .write_all(sealed.as_bytes())
            .and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = written.and_then(|_| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(tmp);
            return Err(io(e));
        }
        Ok(())
    }
}
