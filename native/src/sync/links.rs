use super::{
    config::{Config, Server},
    plan::{Local, Revision},
};
use crate::{
    panel::Fields,
    storage::{valid_note_name, Change, Vault},
};

/// Created only from the owner session, after an explicit Share or Reconnect.
pub(crate) struct NoteLink {
    pub root: String,
    pub local: String,
    pub remote: String,
    pub original: String,
    pub packed: String,
    pub server_text: String,
    pub rev: u64,
    pub endpoint: String,
    pub owner: String,
    pub key: String,
    pub invite: bool,
}

impl NoteLink {
    pub fn install(&self, vault: &Vault) -> Result<(), String> {
        if !valid_note_name(&self.local)
            || !valid_note_name(&self.remote)
            || self.rev == 0
            || self.owner.is_empty()
            || vault.root()?.to_str() != Some(&self.root)
            || vault.read_note(&self.local)?.as_ref() != Some(&self.original)
        {
            return Err("The original note changed. Open Share again.".into());
        }
        let server = Server::new(&self.endpoint, &self.key)?;
        let mut cfg = Config::load(&self.root)?.unwrap_or_else(|| Config {
            root: self.root.clone(),
            server: server.clone(),
            id: self.owner.clone(),
            paused: false,
            base: Default::default(),
            links: Some(Fields::new()),
        });
        if cfg.id != self.owner || cfg.server.endpoint != server.endpoint || cfg.paused {
            return Err("Check the connected account and resume sync before sharing.".into());
        }
        let links = cfg
            .links
            .as_mut()
            .ok_or("This project already syncs as a whole.")?;
        if links.iter().any(|(r, l)| {
            r.to_lowercase() == self.remote.to_lowercase()
                || l.to_lowercase() == self.local.to_lowercase()
        }) {
            return Err("One of these notes is already connected. Check Vault sync.".into());
        }
        links.insert(self.remote.clone(), self.local.clone());
        cfg.server = server;
        let baseline = Revision {
            path: self.remote.clone(),
            rev: self.rev,
            text: Some(self.server_text.clone()),
            born: None,
        };
        cfg.base.insert(self.remote.clone(), baseline.mark());
        // Convert approved photos once. Never follow attachment references
        // supplied in a later remote edit and silently upload local files.
        if self.original != self.packed {
            vault.apply(vec![Change {
                path: self.local.clone(),
                before: Some(self.original.clone()),
                after: Some(self.packed.clone()),
            }])?;
        }
        cfg.save()
    }
}

impl Config {
    pub(super) fn input(&self, vault: &Vault) -> Result<Local, String> {
        let Some(links) = &self.links else {
            return Ok(super::local_notes(vault.snapshot()?));
        };
        let mut input = Local::new();
        for (remote, local) in links {
            if let Some(text) = vault.read_note(local)? {
                input.insert(remote.clone(), text);
            }
        }
        Ok(input)
    }
}

// The server path is the identity behind an invitation. A local rename
// follows the file. Trashing it must never share a future reuse of its name.
pub(crate) fn change_path(
    root: &str,
    old: &str,
    new: Option<&str>,
    change: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let mut cfg = Config::load(root)?.ok_or("Connection changed. Reopen this project.")?;
    let links = cfg.links.as_mut().ok_or("Invalid share selection.")?;
    let key = links
        .iter()
        .find(|(_, v)| v.as_str() == old)
        .map(|(k, _)| k.clone());
    if let Some(next) = new {
        if links
            .iter()
            .any(|(k, v)| Some(k) != key.as_ref() && v.to_lowercase() == next.to_lowercase())
        {
            return Err("That name is reserved by a shared note.".into());
        }
    }
    let Some(remote) = key else { return change() };
    // Detach first so even an interruption can only leave a note unlinked.
    links.remove(&remote);
    let mark = cfg.base.remove(&remote).ok_or("Missing shared baseline.")?;
    if links.is_empty() {
        super::config::forget(root)?
    } else {
        cfg.save()?
    }
    let result = change();
    if let Some(path) = if result.is_ok() { new } else { Some(old) } {
        cfg.links
            .as_mut()
            .unwrap()
            .insert(remote.clone(), path.to_owned());
        cfg.base.insert(remote, mark);
        cfg.save()?;
    }
    result
}
