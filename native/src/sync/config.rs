use super::plan::{fingerprint, Baseline};
use crate::{protection, storage::config_dir};
use reqwest::Url;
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
        let address = address.trim();
        let invalid =
            "Enter an HTTPS server address without a path, or use loopback HTTP for local testing.";
        let url = Url::parse(address).map_err(|_| invalid)?;
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        let (_, host) = address.split_once("://").ok_or(invalid)?;
        if !(url.scheme() == "https" || (url.scheme() == "http" && local))
            || url.host_str().is_none()
            || host
                .strip_suffix('/')
                .unwrap_or(host)
                .contains(['/', '\\', '@', '?', '#'])
            || address.chars().any(char::is_whitespace)
            || url.path() != "/"
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid.into());
        }
        let key = key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Enter your server owner key.".into());
        }
        Ok(Self {
            endpoint: url.origin().ascii_serialization(),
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
}

pub(super) fn location(root: &str) -> Result<PathBuf, String> {
    Ok(config_dir()?
        .join("sync")
        .join(format!("{}.v1", fingerprint(root))))
}

pub(super) fn forget(root: &str) -> Result<(), String> {
    match fs::remove_file(location(root)?) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Could not remove the owner connection. {e}")),
    }
}

impl Config {
    pub fn load(root: &str) -> Result<Option<Self>, String> {
        let data = match fs::read_to_string(location(root)?) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let json = protection::unprotect(data)?;
        let cfg: Self = serde_json::from_str(&json).map_err(|_| "Invalid sync settings.")?;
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
        let path = location(&self.root)?;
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
