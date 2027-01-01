use super::{
    config::{Config, Server},
    plan::{local_notes, reconcile, Baseline, Decision, Local, Plan, Revision, Snapshot},
};
use crate::storage::Vault;
use reqwest::{blocking::Client, header::CONTENT_TYPE, redirect};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    io::BufReader,
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub(super) const MAX_REQUEST: usize = 16 * 1024 * 1024;

pub(super) enum Failure {
    Access,
    Offline,
    Stale,
    Other(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Self::Access => "Owner access required. Check the server and owner key.".into(),
            Self::Offline => "The sync server is unreachable.".into(),
            Self::Stale => "Revision changed. Refresh and compare again.".into(),
            Self::Other(message) => message.clone(),
        }
    }
}

type Result<T> = std::result::Result<T, Failure>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Packet<'a> {
    owner_id: &'a str,
    changes: &'a [Revision],
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value)
        .map_err(|_| Failure::Other("Could not encode the sync request.".into()))
}

// Count encoded bytes including the owner ID, wrapper, string escaping and commas.
// Check every note before committing the first batch.
pub(super) fn batches(
    owner_id: &str,
    changes: &[Revision],
    limit: usize,
) -> Result<Vec<Range<usize>>> {
    let envelope = encode(&Packet {
        owner_id,
        changes: &[],
    })?
    .len();
    let mut used = envelope;
    let mut begin = 0;
    let mut ranges = Vec::new();
    for (index, n) in changes.iter().enumerate() {
        let size = encode(n)?.len();
        if envelope + size > limit {
            return Err(Failure::Other(format!(
                "{} exceeds the server request size.",
                n.path
            )));
        }
        if used + size + usize::from(index != begin) > limit {
            ranges.push(begin..index);
            begin = index;
            used = envelope;
        }
        used += size + usize::from(index != begin);
    }
    if begin < changes.len() {
        ranges.push(begin..changes.len());
    }
    Ok(ranges)
}

pub(super) struct Preview {
    pub server: Server,
    pub id: String,
    pub input: Local,
    pub plan: Plan,
}

pub(super) struct Update {
    pub cursor: Option<String>,
    pub plan: Plan,
}

#[derive(Clone)]
pub(super) struct Remote(Client);

impl Remote {
    pub fn new() -> Result<Self> {
        Client::builder()
            .user_agent("Stratanote")
            .redirect(redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(30))
            .build()
            .map(Self)
            .map_err(|_| Failure::Other("Could not start the sync client.".into()))
    }

    fn post<T: DeserializeOwned>(&self, server: &Server, action: &str, data: Vec<u8>) -> Result<T> {
        let response = self
            .0
            .post(format!("{}/api/{action}", server.endpoint))
            .bearer_auth(&server.key)
            .header(CONTENT_TYPE, "application/json")
            .body(data)
            .send()
            .map_err(|_| Failure::Offline)?;
        // Never forward the remote body or credential-bearing request into the UI.
        match response.status().as_u16() {
            200 => (),
            401 | 403 => return Err(Failure::Access),
            409 => return Err(Failure::Stale),
            status => {
                return Err(Failure::Other(format!(
                    "The sync server returned HTTP {status}."
                )))
            }
        }
        serde_json::from_reader(BufReader::new(response))
            .map_err(|_| Failure::Other("Invalid response from the sync server.".into()))
    }

    fn snapshot(&self, server: &Server, owner: Option<&str>) -> Result<Snapshot> {
        let snapshot: Snapshot = self.post(server, "vault", b"{}".to_vec())?;
        snapshot.check(owner)?;
        Ok(snapshot)
    }

    pub fn preview(&self, server: Server, vault: &Vault) -> Result<Preview> {
        let snapshot = self.snapshot(&server, None)?;
        let id = snapshot.id.clone();
        let input = local_notes(vault.snapshot()?);
        let plan = reconcile(input.clone(), snapshot, &Baseline::new(), None)?;
        Ok(Preview {
            server,
            id,
            input,
            plan,
        })
    }

    pub fn wait(&self, server: &Server, cursor: String) -> Result<bool> {
        #[derive(Deserialize)]
        struct Reply {
            changed: bool,
        }
        let body = serde_json::json!({"cursor": cursor, "vault": true});
        let reply: Reply = self.post(server, "wait", encode(&body)?)?;
        Ok(reply.changed)
    }

    pub fn sync(
        &self,
        cfg: &Config,
        vault: &Vault,
        decision: Option<Decision>,
        cancelled: &AtomicBool,
    ) -> Result<Update> {
        let mut snapshot = self.snapshot(&cfg.server, Some(&cfg.id))?;
        if let Some(links) = &cfg.links {
            snapshot.notes.retain(|n| links.contains_key(&n.path));
            if snapshot.notes.len() != links.len() {
                return Err(Failure::Other(
                    "A linked server note is missing. Review sharing.".into(),
                ));
            }
        }
        // Watch from the read snapshot so concurrent changes in an upload
        // response are picked up on the next pass as well.
        let cursor = snapshot.cursor.clone();
        let input = cfg.input(vault)?;
        let mut plan = reconcile(input, snapshot, &cfg.base, decision)?;
        for range in batches(&cfg.id, &plan.push, MAX_REQUEST)? {
            let slice = &plan.push[range.clone()];
            let packet = encode(&Packet {
                owner_id: &cfg.id,
                changes: slice,
            })?;
            let now = cfg.input(vault)?;
            if slice.iter().any(|n| now.get(&n.path) != n.text.as_ref()) {
                return Err(Failure::Other(
                    "Local notes changed. Sync will retry.".into(),
                ));
            }
            if cancelled.load(Ordering::Acquire) {
                return Err(Failure::Other("Sync stopped.".into()));
            }
            let saved: Snapshot = self.post(&cfg.server, "reconcile", packet)?;
            saved.check(Some(&cfg.id))?;
            plan.acknowledge(range, saved)?;
        }
        Ok(Update { cursor, plan })
    }
}

// Only the installed policy may enable these owner actions. The MCP client
// cannot choose the endpoint, supply credentials, or request arbitrary API calls.
pub(crate) fn manage(
    root: &str,
    action: &str,
    path: &str,
    role: &str,
    id: &str,
    notes: &Local,
) -> std::result::Result<serde_json::Value, String> {
    use serde_json::{json, Value};
    let cfg = Config::load(root)?
        .filter(|c| !c.paused && c.links.is_none())
        .ok_or("This notebook needs an active owner connection.")?;
    let remote = Remote::new().map_err(|e| e.message())?;
    let snapshot = remote
        .snapshot(&cfg.server, Some(&cfg.id))
        .map_err(|e| e.message())?;
    let post = |method: &str, args: Value| -> std::result::Result<Value, String> {
        remote
            .post(&cfg.server, method, args.to_string().into_bytes())
            .map_err(|e| e.message())
    };
    match action {
        "sync_status" => {
            let mut pending = notes.len();
            let mut remote_only = 0;
            for note in &snapshot.notes {
                if let Some(text) = &note.text {
                    match notes.get(&note.path) {
                        Some(local) if text == local => pending -= 1,
                        None => remote_only += 1,
                        _ => (),
                    }
                }
            }
            Ok(
                json!({"localMissingOrDifferentOnServer":pending,"onlyOnServer":remote_only,"inSync":pending==0&&remote_only==0}),
            )
        }
        "list_access" | "revoke_access" => {
            let response = post("members", json!({}))?;
            let members = response["members"]
                .as_array()
                .ok_or("Invalid server membership response.")?;
            if action == "revoke_access" {
                if !members
                    .iter()
                    .any(|m| m["id"] == id && m["kind"] != "owner")
                {
                    return Err("No such member or invitation.".into());
                }
                post("revoke", json!({"id":id}))?;
                return Ok(json!({"revoked":id}));
            }
            Ok(
                json!({"members":members.iter().map(|m|json!({"id":m["id"],"kind":m["kind"],"name":m["name"],"paths":m["paths"],"role":m["role"],"expires":m["expires"]})).collect::<Vec<_>>()}),
            )
        }
        "invite_friend" => {
            let local = notes.get(path).ok_or("Unknown local note.")?;
            let current = snapshot
                .notes
                .iter()
                .find(|n| n.path == path && n.text.as_ref() == Some(local))
                .ok_or("Sync this exact note first.")?;
            let response = post(
                "invite",
                json!({"paths":[path],"role":role,"revisions":{(path):current.rev},"ttl":86400}),
            )?;
            let link = response["link"]
                .as_str()
                .ok_or("Missing link. Check pending invitations.")?;
            let expected = format!("{}/#invite=", cfg.server.endpoint.trim_end_matches('/'));
            if !link.strip_prefix(&expected).is_some_and(|code| {
                !code.is_empty()
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            }) || !crate::platform::copy_invitation(link)
            {
                if let Some(invite) = response["id"].as_str() {
                    post("revoke", json!({"id":invite}))
                        .map_err(|_| "Could not copy or revoke. Review pending invitations.")?;
                }
                return Err(
                    "Could not copy a verified invitation. Check your connection and clipboard."
                        .into(),
                );
            }
            Ok(json!({"id":response["id"],"expires":response["expires"],"copied":true}))
        }
        _ => Err("Unsupported sharing action.".into()),
    }
}
