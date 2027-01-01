//! Opt-in local stdio tools. Only the operator's policy can name a filesystem root.
mod protocol;
use crate::{
    graph::Graph,
    links::{self, Index},
    protection,
    storage::{self, Change, Vault},
};
pub(crate) use protocol::{run, run_shared};
use protocol::{Access, Tool};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, String>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    projects: Vec<Project>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    id: String,
    root: PathBuf,
    access: Access,
    #[serde(default)]
    sharing: bool,
}
impl Project {
    fn allows(&self, t: &Tool) -> bool {
        self.access >= t.access && (!t.sharing || self.sharing)
    }
}
fn load(file: &Path) -> Result<Policy> {
    let bytes = fs::read(file).map_err(|_| "Cannot read Stratanote MCP policy.")?;
    let policy: Policy =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid Stratanote MCP policy.")?;
    let mut ids = HashSet::new();
    for project in &policy.projects {
        if project.id.trim().is_empty()
            || !ids.insert(&project.id)
            || !project.root.is_absolute()
            || project.root.parent().is_none()
        {
            return Err("Each grant needs a unique project ID and absolute notebook path.".into());
        }
    }
    Ok(policy)
}

fn hash(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}
fn local_error(e: std::io::Error) -> String {
    format!("Notebook operation failed: {:?}", e.kind())
}

// Versions are private to the Windows account, outside the vault. Never accept
// a filename from the client as a history key.
fn checkpoint(base: &Path, path: &str, text: &str) -> Result<()> {
    let dir = base.join(hash(path));
    fs::create_dir_all(&dir).map_err(local_error)?;
    let rev = hash(text);
    let dst = dir.join(&rev);
    if dst.try_exists().map_err(local_error)? {
        return Ok(());
    }
    let data = protection::protect(text.to_owned())?;
    let tmp = dst.with_extension(format!("{}.part", std::process::id()));
    let mut f = fs::File::create_new(&tmp).map_err(local_error)?;
    let write = f.write_all(data.as_bytes()).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = write.and_then(|_| fs::rename(&tmp, &dst)) {
        let _ = fs::remove_file(tmp);
        return Err(local_error(e));
    }
    Ok(())
}
fn versions(base: &Path, path: &str) -> Result<Value> {
    let dir = base.join(hash(path));
    let mut entries = Vec::new();
    if dir.try_exists().map_err(local_error)? {
        for item in fs::read_dir(dir).map_err(local_error)? {
            let item = item.map_err(local_error)?;
            let rev = item.file_name().to_string_lossy().to_string();
            if rev.len() != 64 || !rev.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let time = item
                .metadata()
                .and_then(|m| m.modified())
                .map_err(local_error)?;
            entries.push((
                time.duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis(),
                rev,
            ));
        }
    }
    entries.sort();
    Ok(
        json!({"versions":entries.into_iter().map(|(at,rev)|json!({"at":at,"rev":rev})).collect::<Vec<_>>()}),
    )
}
fn previous(base: &Path, path: &str, rev: &str) -> Result<String> {
    if rev.len() != 64 || !rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid revision.".into());
    }
    let data = fs::read_to_string(base.join(hash(path)).join(rev)).map_err(local_error)?;
    let text = protection::unprotect(data)?;
    if hash(&text) != rev {
        return Err("Version does not match its revision.".into());
    }
    Ok(text)
}

fn call(policy: Policy, t: &Tool, args: &Value) -> Result<Value> {
    if t.name == "list_projects" {
        return Ok(
            json!({"projects":policy.projects.iter().map(|p|json!({"id":p.id,"access":p.access,"sharing":p.sharing})).collect::<Vec<_>>() }),
        );
    }
    let s = |k: &str| args[k].as_str().unwrap_or("");
    let p = policy
        .projects
        .iter()
        .find(|p| p.id == s("project") && p.allows(t))
        .ok_or("Project or action outside this grant.")?;
    let root = p.root.canonicalize().map_err(local_error)?;
    let name = root.to_str().ok_or("Unsupported project path.")?;
    if !name
        .strip_prefix(r"\\?\")
        .unwrap_or(name)
        .eq_ignore_ascii_case(
            p.root
                .to_str()
                .unwrap_or_default()
                .trim_start_matches(r"\\?\"),
        )
    {
        return Err("Project moved or redirected. Review its grant.".into());
    }
    let vault = Vault::pinned(name)?;
    let base = storage::config_dir()?
        .join("agent-history")
        .join(hash(&name.to_lowercase()));
    // Serialize independent clients before reading revisions or layout state.
    fs::create_dir_all(&base).map_err(local_error)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(base.join("agent.lock"))
        .map_err(local_error)?;
    lock.try_lock()
        .map_err(|_| "Another agent is working on this notebook. Retry after it finishes.")?;
    if t.access != Access::Read && !storage::load_drafts(name)?.is_empty() {
        return Err("Resolve pending desktop drafts first.".into());
    }
    let path = s("path");
    match t.name {
        "list_folders" => return Ok(json!({"folders":vault.folders()?})),
        "create_folder" | "remove_empty_folder" => {
            vault.folder(path, t.name == "create_folder")?;
            return Ok(json!({"path":path}));
        }
        "list_trash" => return Ok(json!({"items":vault.trash()?})),
        "restore_note" => {
            vault.restore(s("id"))?;
            return Ok(json!({"restored":true}));
        }
        _ => {}
    }
    if args.get("path").is_some() && !storage::valid_note_name(path) {
        return Err("Use a project-relative Markdown path.".into());
    }
    if t.name == "history" {
        return versions(&base, path);
    }
    if t.name == "read_version" {
        return Ok(json!({"text":previous(&base,path,s("targetRev"))?}));
    }
    let mut index = Index::default();
    for n in vault.snapshot()? {
        index.set_owned(&n.path, n.text)
    }
    let notes = &index.notes;
    if args.get("rev").is_some() && !notes.get(path).is_some_and(|text| hash(text) == s("rev")) {
        return Err("Stale revision. Read the note again before editing.".into());
    }
    if t.sharing {
        return crate::sync::manage(name, t.name, path, s("role"), s("id"), notes);
    }
    let mut graph = Graph::default();
    graph.set_scope(&format!("local:{}", name.to_lowercase()));
    match t.name {
        "list_notes" => {
            let q = s("query").to_lowercase();
            let rows = notes
                .iter()
                .filter(|(k, v)| {
                    q.is_empty() || k.to_lowercase().contains(&q) || v.to_lowercase().contains(&q)
                })
                .map(|(k, v)| json!({"path":k,"rev":hash(v)}))
                .collect::<Vec<_>>();
            return Ok(json!({"notes":rows}));
        }
        "get_graph" => {
            let mut edges = Vec::new();
            index.visit_edges(|a, b| edges.push(json!({"from":a,"to":b})));
            let (pins, camera) = graph.stored_layout(notes.keys());
            return Ok(
                json!({"nodes":notes.keys().collect::<Vec<_>>(),"edges":edges,"pins":pins,"camera":camera}),
            );
        }
        "position_node" | "unpin_node" | "fit_graph" | "set_graph_view" => {
            if !path.is_empty() && !notes.contains_key(path) {
                return Err("Unknown note.".into());
            }
            graph.change_layout(
                path,
                args["x"].as_f64().zip(args["y"].as_f64()),
                args["zoom"].as_f64(),
            )?;
            return Ok(json!({"saved":true}));
        }
        _ => {}
    }
    let to = s("to");
    let mut delta = BTreeMap::new();
    if t.name == "create_note" {
        if notes
            .keys()
            .any(|k| k.to_lowercase() == path.to_lowercase())
        {
            return Err("Note already exists.".into());
        }
        delta.insert(path.to_string(), Some(s("text").to_owned()));
    } else {
        let text = notes.get(path).ok_or("Note not found.")?;
        let after = match t.name {
            "read_note" => {
                return Ok(
                    json!({"path":path,"text":text,"rev":hash(text),"backlinks":index.backlinks(path)}),
                )
            }
            "move_note" => {
                delta = index.rename(path, to)?;
                None
            }
            "write_note" => Some(s("text").to_owned()),
            "undo_note" => Some(previous(&base, path, s("targetRev"))?),
            "trash_note" => None,
            "link_notes" => {
                let link = index.wiki_link(path, to, "")?;
                if index.backlinks(to).iter().any(|p| p == path) {
                    return Ok(json!({"linked":true}));
                }
                if !links::can_append_link(path, text, &link) {
                    return Err("Finish the open Markdown block before linking.".into());
                }
                Some(format!("{text}\n\n{link}"))
            }
            _ => return Err("Unknown tool.".into()),
        };
        if t.name != "move_note" {
            delta.insert(path.to_owned(), after);
        }
    }
    let mut changes = Vec::new();
    for (key, after) in delta {
        let before = notes.get(&key).cloned();
        if before == after {
            continue;
        }
        if let Some(v) = &before {
            checkpoint(&base, &key, v)?
        }
        changes.push(Change {
            path: key,
            before,
            after,
        });
    }
    let changed = changes.iter().map(|c| c.path.clone()).collect::<Vec<_>>();
    if !changes.is_empty() {
        vault.apply(changes)?;
        if matches!(t.name, "move_note" | "trash_note") {
            graph.rename_pin(path, (t.name == "move_note").then_some(to));
            graph
                .save_layout()
                .map_err(|_| "Notes saved, but graph layout was not updated.")?;
        }
    }
    Ok(json!({"changed":changed,"saved":"local"}))
}
