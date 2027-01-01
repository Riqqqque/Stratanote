//! Private, per-Windows-user shared MCP grants. Only the grant ID is portable
//! between client configurations on this machine.
use super::{
    model::{Note, Result, Snapshot},
    transport,
};
use crate::{protection, storage};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const DOMAIN: &str = "stratanote-shared-agent-v1";
const MISSING: &str = "Cannot open this grant. Set up the agent again in Stratanote.";

fn directory() -> Result<PathBuf> {
    Ok(storage::config_dir()?.join("shared-agents"))
}

fn path(dir: &Path, id: &str) -> Result<PathBuf> {
    if id.len() != 36
        || !id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b,b'0'..=b'9'|b'a'..=b'f'),
        })
    {
        return Err("Invalid shared grant ID.".into());
    }
    Ok(dir.join(format!("{id}.v1")))
}

fn disk(e: io::Error) -> String {
    format!("Cannot prepare the shared agent: {:?}", e.kind())
}

fn prepare(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).map_err(disk)?;
    let meta = fs::symlink_metadata(dir).map_err(disk)?;
    if !meta.is_dir() || storage::reparse(&meta) {
        return Err("Use an unlinked local agent folder.".into());
    }
    Ok(())
}

// Publish only complete files. Never overwrite an existing grant or executable.
fn install(dst: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = dst.with_extension(format!("{}.part", std::process::id()));
    let mut f = fs::File::create_new(&tmp).map_err(disk)?;
    let result = f.write_all(bytes).and_then(|_| f.sync_all());
    drop(f);
    let result = result.and_then(|_| fs::hard_link(&tmp, dst));
    let _ = fs::remove_file(tmp);
    result.map_err(disk)
}

fn configuration(dir: &Path, id: &str) -> Result<String> {
    // A long-running MCP process must not lock the installed app during upgrades.
    let version = dir.join(env!("CARGO_PKG_VERSION"));
    prepare(&version)?;
    let exe = version.join("Stratanote.exe");
    let bytes = fs::read(std::env::current_exe().map_err(disk)?).map_err(disk)?;
    if !exe.try_exists().map_err(disk)? {
        install(&exe, &bytes)?;
    }
    let meta = fs::symlink_metadata(&exe).map_err(disk)?;
    if !meta.is_file()
        || storage::reparse(&meta)
        || meta.len() != bytes.len() as u64
        || fs::read(&exe).map_err(disk)? != bytes
    {
        return Err(
            "The saved agent executable differs from Stratanote. Check the installation.".into(),
        );
    }
    let exe = exe.to_str().ok_or("Unsupported Windows path.")?;
    let config =
        json!({"mcpServers":{"stratanote-shared":{"command":exe,"args":["--shared-mcp",id]}}});
    serde_json::to_string_pretty(&config).map_err(|e| e.to_string())
}

pub(crate) fn save(endpoint: &str, id: &str, token: &str) -> Result<String> {
    let dir = directory()?;
    let file = path(&dir, id)?;
    let origin = transport::origin(endpoint)?;
    transport::key(token)?;
    let record = serde_json::to_string(&(DOMAIN, origin, id, token)).map_err(|_| MISSING)?;
    let protected = protection::protect(record)?;
    prepare(&dir)?;
    let config = configuration(&dir, id)?;
    install(&file, protected.as_bytes())?;
    Ok(config)
}

pub(crate) fn saved(id: &str) -> bool {
    directory().and_then(|dir| profile(&dir, id)).is_ok()
}

pub(crate) fn config(id: &str) -> Result<String> {
    let dir = directory()?;
    load(&dir, id)?;
    configuration(&dir, id)
}

struct Grant {
    endpoint: String,
    token: Zeroizing<String>,
}

fn profile(dir: &Path, id: &str) -> Result<PathBuf> {
    let file = path(dir, id)?;
    let meta = fs::symlink_metadata(&file).map_err(|_| MISSING)?;
    if !meta.is_file()
        || storage::reparse(&meta)
        || meta.len() > 65536
        || storage::reparse(&fs::symlink_metadata(dir).map_err(|_| MISSING)?)
    {
        return Err(MISSING.into());
    }
    Ok(file)
}

fn load(dir: &Path, id: &str) -> Result<Grant> {
    let file = profile(dir, id)?;
    let clear = Zeroizing::new(protection::unprotect(
        fs::read_to_string(file).map_err(|_| MISSING)?,
    )?);
    let (domain, endpoint, bound, token): (&str, &str, &str, &str) =
        serde_json::from_str(&clear).map_err(|_| MISSING)?;
    if domain != DOMAIN || bound != id || transport::origin(endpoint)? != endpoint {
        return Err(MISSING.into());
    }
    Ok(Grant {
        endpoint: endpoint.into(),
        token: Zeroizing::new(transport::key(token)?),
    })
}

pub(crate) struct View {
    grant: Grant,
    client: reqwest::blocking::Client,
    snapshot: Snapshot,
}

impl Grant {
    fn request(
        &self,
        client: &reqwest::blocking::Client,
        action: &str,
        body: Value,
    ) -> Result<Value> {
        transport::request(
            client.clone(),
            &self.endpoint,
            Some(self.token.as_str()),
            action,
            body,
        )
        .map_err(|e| {
            match e.status {
                401 => "Agent access expired or was revoked.",
                403 => "Outside this agent grant.",
                409 => "Revision changed. Read the latest note before editing.",
                _ => "Sharing request failed. Check the latest revision before retrying.",
            }
            .to_owned()
        })
    }
}

pub(crate) fn snapshot(id: &str) -> Result<View> {
    let grant = load(&directory()?, id)?;
    let client = transport::client()?;
    let snapshot: Snapshot = transport::parse(grant.request(&client, "snapshot", json!({}))?)?;
    if snapshot.kind != "agent"
        || snapshot.id != id
        || !matches!(snapshot.role.as_str(), "read" | "edit")
    {
        return Err("Use a dedicated agent grant for this connection.".into());
    }
    Ok(View {
        grant,
        client,
        snapshot,
    })
}

impl View {
    pub(crate) fn can_edit(&self) -> bool {
        self.snapshot.can_edit() && self.snapshot.allow_agent_edits
    }

    pub(crate) fn call(&self, name: &str, args: &Value) -> Result<Value> {
        if name == "list_notes" {
            let query = args["query"].as_str().unwrap_or("").to_lowercase();
            let notes = self
                .snapshot
                .notes
                .iter()
                .filter(|n| {
                    query.is_empty()
                        || n.path.to_lowercase().contains(&query)
                        || n.text.to_lowercase().contains(&query)
                })
                .map(|n| json!({"path":n.path,"rev":n.rev,"author":n.author,"at":n.at}))
                .collect::<Vec<_>>();
            return Ok(json!({"notes":notes}));
        }
        let path = args["path"].as_str().ok_or("Choose a note.")?;
        let note = self
            .snapshot
            .note(path)
            .ok_or("Outside this agent grant.")?;
        let action = match name {
            "read_note" => return Ok(json!({"note":note})),
            "history" => "history",
            "write_note" if self.can_edit() => "write",
            "undo_note" if self.can_edit() => "undo",
            _ => return Err("Tool unavailable for this grant.".into()),
        };
        let mut response = self.grant.request(&self.client, action, args.clone())?;
        if action == "history" {
            let versions: Vec<Note> = transport::parse(response["versions"].take())?;
            if versions.iter().any(|n| n.path != path) {
                return Err("Unexpected history response.".into());
            }
            Ok(json!({"versions":versions}))
        } else {
            let saved: Note = transport::parse(response["note"].take())?;
            if saved.path != path || args["rev"].as_u64() != saved.rev.checked_sub(1) {
                return Err("Unexpected revision. Check the latest note before retrying.".into());
            }
            Ok(json!({"note":saved}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_grant_is_bound_to_its_id_and_configuration_contains_no_credentials() {
        let id = "00000000-0000-4000-8000-000000000001";
        let token = "a".repeat(43);
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).unwrap();
        let dir = std::env::temp_dir().join(format!("stratanote-agent-{}", hex::encode(bytes)));
        fs::create_dir(&dir).unwrap();
        assert!(path(&dir, "../other").is_err());
        let record =
            serde_json::to_string(&(DOMAIN, "https://example.invalid", id, &token)).unwrap();
        let sealed = protection::protect(record).unwrap();
        let file = path(&dir, id).unwrap();
        install(&file, sealed.as_bytes()).unwrap();
        assert!(install(&file, b"replacement").is_err());
        assert_eq!(load(&dir, id).unwrap().token.as_str(), token);
        let other = "00000000-0000-4000-8000-000000000002";
        let swapped = path(&dir, other).unwrap();
        fs::copy(&file, &swapped).unwrap();
        assert!(load(&dir, other).is_err());
        let config = configuration(&dir, id).unwrap();
        assert_eq!(config, configuration(&dir, id).unwrap());
        assert!(!config.contains(&token) && !config.contains("example.invalid"));
        let json: Value = serde_json::from_str(&config).unwrap();
        let server = &json["mcpServers"]["stratanote-shared"];
        assert_eq!(server["args"], json!(["--shared-mcp", id]));
        let version = dir.join(env!("CARGO_PKG_VERSION"));
        let exe = version.join("Stratanote.exe");
        assert_eq!(server["command"], exe.to_str().unwrap());
        fs::write(&exe, b"wrong binary").unwrap();
        assert!(configuration(&dir, id).is_err());
        for owned in [exe, file, swapped] {
            fs::remove_file(owned).unwrap();
        }
        fs::remove_dir(version).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
