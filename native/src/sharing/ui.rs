use super::{
    model::{Draft, Note, Result, Session, Snapshot},
    transport::{self, invitation, key, origin, parse, Failure},
    Lane, Worker,
};
use crate::{
    backups::timestamp,
    panel::{Event, Fields, Item::*, Page},
    storage::valid_note_name,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) enum Screen {
    Home,
    Policy(u64),
    Members(Vec<Member>, Vec<Choice>),
    Limit(String, Vec<Choice>),
    Publish(LocalShare),
    Reconnect(LocalShare, Note),
    Other,
    Preview {
        endpoint: String,
        code: String,
        role: String,
    },
    Grant {
        agent: bool,
        scope: Vec<(String, u64)>,
    },
    Review {
        path: String,
        draft: Draft,
        remote: Option<Note>,
    },
    History(String, Vec<Note>),
    Restore {
        path: String,
        revision: u64,
        version: Note,
        deleted: bool,
    },
    Revoke(String),
    Disconnect,
}

#[derive(Clone)]
pub(super) struct LocalShare {
    root: String,
    path: String,
    original: String,
    packed: String,
}

#[derive(Deserialize)]
struct Preview {
    #[serde(default, rename = "followsAll")]
    follows_all: bool,
    inviter: String,
    paths: Vec<String>,
    expires: u64,
    role: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Policy {
    revision: u64,
    editors_all: bool,
    agents_all: bool,
    agent_edits: bool,
    agent_capable: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Member {
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    follows_all: bool,
    #[serde(default)]
    selected_only: bool,
    #[serde(default)]
    can_restrict: bool,
    id: String,
    name: String,
    kind: String,
    role: String,
    paths: Vec<String>,
    expires: Option<u64>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Choice {
    path: String,
    rev: u64,
}

fn required(fields: &Fields, key: &str, label: &str) -> Result<String> {
    fields
        .get(key)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("Enter {label}."))
}

fn checked(fields: &Fields, key: &str) -> bool {
    fields.get(key).is_some_and(|v| v == "1")
}

fn back() -> crate::panel::Item {
    Button("home".into(), "Back".into())
}

fn access(role: &str) -> &'static str {
    if role == "edit" {
        "Can edit"
    } else {
        "Read only"
    }
}

fn details(note: &Note) -> String {
    format!(
        "Revision {} · {} ({} {}) · {}",
        note.rev,
        note.author,
        note.kind,
        note.author_id.chars().take(6).collect::<String>(),
        timestamp(note.at)
    )
}

const CHANGED: &str = "This note changed again. Go back and review the latest version.";

impl Worker {
    fn page(&mut self, screen: Screen, page: Page) {
        if self.open {
            self.screen = screen;
            self.emit(Event::Show(page));
        }
    }

    pub(super) fn hide(&mut self) {
        if self.open {
            self.open = false;
            self.screen = Screen::Home;
            self.emit(Event::Hide);
        }
    }

    pub(super) fn home(&mut self) {
        let Some(s) = &self.session else {
            self.join_page(String::new());
            return;
        };
        let snapshot = s.snapshot();
        let mut items = vec![Text(format!(
            "{} · {} · {}",
            s.endpoint,
            snapshot.name,
            access(&snapshot.role)
        ))];
        if !s.cache.first_sync {
            items.push(Primary("agent".into(), "Connect MCP agent".into()));
            if snapshot.kind == "owner" {
                items.push(Button("policy".into(), "Sharing permissions".into()));
            }
            items.push(Button("members".into(), "Manage access".into()));
        }
        if self.active {
            items.push(Label(self.status.clone()));
            for (path, draft) in &s.drafts {
                match snapshot.note(path) {
                    None => items.push(Danger(
                        format!("review:{path}"),
                        format!("Recover draft of {path}"),
                    )),
                    Some(n) if !draft.ready(n) => {
                        items.push(Danger(format!("review:{path}"), format!("Resolve {path}")))
                    }
                    _ => {}
                }
            }
            if snapshot.kind == "owner" {
                items.push(Primary("invite".into(), "Invite a friend".into()));
                items.push(Button("add".into(), "New shared note".into()));
                if snapshot.cursor.is_some() {
                    items.push(Button("trash".into(), "Deleted notes".into()));
                }
            }
            items.extend([
                Button("history".into(), "Revision history".into()),
                Button("sync".into(), "Sync now".into()),
                Button(
                    "pause".into(),
                    "Pause sync and return to local vault".into(),
                ),
            ]);
        } else {
            if !s.cache.paused {
                items.push(Text(self.status.clone()));
            }
            if s.cache.first_sync {
                items.push(Text(
                    "Invitation accepted. Your key is saved on this device.".into(),
                ));
            }
            items.push(Primary(
                "resume".into(),
                if s.cache.first_sync {
                    "Retry first sync"
                } else {
                    "Resume shared notes"
                }
                .into(),
            ));
        }
        if s.drafts.is_empty() {
            items.push(Button("disconnect".into(), "Disconnect".into()));
        } else {
            items.push(Text(
                "Resolve or sync pending drafts before removing this workspace.".into(),
            ));
        }
        self.page(Screen::Home, Page::new("Shared notes", items));
    }

    fn join_page(&mut self, link: String) {
        let scanned = !link.is_empty();
        let mut items = vec![
            Input("link".into(), "Invitation link".into(), link, false),
            Button("scan".into(), "Scan QR image".into()),
            Button("clipboard".into(), "Paste QR image".into()),
        ];
        if scanned {
            items.push(Text(
                "Review the scanned server address before continuing.".into(),
            ));
        }
        items.extend([
            Primary("preview".into(), "Review invitation".into()),
            Button("owner".into(), "Connect as owner".into()),
        ]);
        self.page(Screen::Other, Page::new("Join shared notes", items));
    }

    fn preview(&mut self, link: &str) -> Result<()> {
        let (endpoint, code) = invitation(link)?;
        let server = endpoint.clone();
        let body = json!({"code":code});
        let client = self.client.clone();
        self.spawn(
            Lane::Action,
            move || transport::request(client, &server, None, "preview", body),
            move |w, value| {
                let p: Preview = parse(value)?;
                if !matches!(p.role.as_str(), "read" | "edit") || p.paths.is_empty() || p.paths.iter().any(|p| !valid_note_name(p)) {
                    return Err("Invalid invitation scope.".into());
                }
                let page = Page::new(
                    format!("Invitation from {}", p.inviter),
                    vec![
                        Text(endpoint.clone()),
                        Label(format!("{} · {} notes", access(&p.role), p.paths.len())),
                        Text(if p.follows_all {"Includes current and future server notes.".into()} else {"Only the notes listed here are included.".into()}),
                        Code(p.paths.join("\n")),
                        Text(format!("Expires {}", timestamp(p.expires))),
                        Input("name".into(), "Your display name".into(), String::new(), false),
                        Text("Shared notes are cached on this device. Your local vault stays separate.".into()),
                        Primary("join".into(), "Join shared notes".into()),
                        back(),
                    ],
                );
                w.page(
                    Screen::Preview {
                        endpoint,
                        code,
                        role: p.role,
                    },
                    page,
                );
                Ok(())
            },
        )
    }

    fn join(&mut self, name: String) -> Result<()> {
        let Screen::Preview {
            endpoint,
            code,
            role,
        } = &self.screen
        else {
            return Err("Review the invitation first.".into());
        };
        let body = json!({"code":code,"name":name});
        let (endpoint, role) = (endpoint.clone(), role.clone());
        let (client, server) = (self.client.clone(), endpoint.clone());
        self.spawn(
            Lane::Action,
            move || transport::request(client, &server, None, "join", body),
            move |w, value| {
                let token = key(value["token"].as_str().unwrap_or_default())?;
                // Save a consumed invitation immediately, before fetching any notes.
                let snapshot = Snapshot {
                    id: parse(value["id"].clone())?,
                    name,
                    role,
                    kind: "friend".into(),
                    notes: Vec::new(),
                    allow_agent_edits: false,
                    editors_all: false,
                    agents_all: false,
                    cursor: None,
                };
                w.connect(Session::new(endpoint, token, snapshot, true)?)
            },
        )?;
        self.joining = true;
        Ok(())
    }

    fn owner(&mut self, values: &Fields) -> Result<()> {
        let endpoint = origin(&required(values, "endpoint", "your server address")?)?;
        let token = key(&required(values, "token", "the owner key")?)?;
        let (client, server, auth) = (self.client.clone(), endpoint.clone(), token.clone());
        self.spawn(
            Lane::Action,
            move || transport::request(client, &server, Some(&auth), "snapshot", json!({})),
            move |w, value| {
                let snapshot: Snapshot = parse(value)?;
                if snapshot.kind != "owner" {
                    return Err("This key does not belong to an owner.".into());
                }
                w.connect(Session::new(endpoint, token, snapshot, false)?)
            },
        )
    }

    // Fetch the revision that actually contains this saved edit. Never fall back
    // to sharing an older remote revision or a similarly named note.
    fn invite_synced(&mut self, path: String, text: String) -> Result<()> {
        let s = self.current()?;
        if !s.drafts.is_empty() || self.active {
            return Err("Finish pending shared edits and return to your vault first.".into());
        }
        let (client, server, auth) = (self.client.clone(), s.endpoint.clone(), s.token.clone());
        let target = path.clone();
        self.page(
            Screen::Other,
            Page::new(
                "Share this note",
                vec![Text("Checking the saved revision…".into()), back()],
            ),
        );
        self.spawn(
            Lane::Action,
            move || {
                for delay in [0, 180, 400, 750, 1200] {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                    let response = transport::request(
                        client.clone(),
                        &server,
                        Some(&auth),
                        "snapshot",
                        json!({}),
                    )?;
                    let snap: Snapshot = parse(response.clone()).map_err(Failure::invalid)?;
                    if snap.note(&target).is_some_and(|n| n.text == text) {
                        return Ok(response);
                    }
                }
                Err(Failure::invalid(
                    "This revision hasn’t synced yet. Check Vault sync, then choose Share again.",
                ))
            },
            move |w, response| {
                let snap: Snapshot = parse(response)?;
                snap.validate()?;
                if !w.current()?.snapshot().same_identity(&snap) {
                    return Err("Server identity changed.".into());
                }
                if w.open {
                    w.session
                        .as_mut()
                        .ok_or("Connect as owner first.")?
                        .reconcile(snap);
                    w.commit()?;
                    w.invite_note(&path)?;
                }
                Ok(())
            },
        )
    }

    fn link_original(&mut self, local: LocalShare, note: Note, invite: bool) -> Result<()> {
        let session = self.current()?;
        if self.active
            || !session.cache.paused
            || session.snapshot().kind != "owner"
            || !session.drafts.is_empty()
        {
            return Err("Finish shared edits and return to your project before linking.".into());
        }
        if self.open {
            self.emit(Event::LinkNote(Box::new(crate::sync::NoteLink {
                root: local.root,
                local: local.path,
                original: local.original,
                packed: local.packed,
                remote: note.path,
                server_text: note.text,
                rev: note.rev,
                invite,
                endpoint: session.endpoint.clone(),
                owner: session.snapshot().id.clone(),
                key: session.token.clone(),
            })));
        }
        Ok(())
    }

    fn publish(&mut self, local: LocalShare, path: String) -> Result<()> {
        if !valid_note_name(&path) {
            return Err("Enter a valid Markdown name.".into());
        }
        let s = self.current()?;
        if self.active || !s.cache.paused || !s.drafts.is_empty() || s.snapshot().kind != "owner" {
            return Err("Finish pending shared changes before linking this note.".into());
        }
        self.call(Lane::Action, "snapshot", json!({}), move |w, value| {
            let snap: Snapshot = parse(value)?;
            snap.validate()?;
            if !w.current()?.snapshot().same_identity(&snap) {return Err("Server identity changed.".into())}
            if !w.open {return Ok(())}
            if let Some(existing) = snap.note(&path) {
                let mut items = vec![
                    Text(format!("Reconnect {} to {}? Everyone with access will see your edits. No new invitation is needed.",local.path,path))
                ];
                if existing.text != local.packed {
                    items.extend([Label("Your note".into()),Code(local.packed.clone()),
                        Label("Shared note".into()),Code(existing.text.clone()),
                        Text("Your version will become the next revision. The previous version stays in history.".into())]);
                }
                items.extend([Primary("reconnect".into(),"Reconnect and sync my note".into()),back()]);
                w.page(Screen::Reconnect(local,existing.clone()),Page::new("Already shared",items));
                return Ok(())
            }
            w.call(Lane::Action,"add",json!({"path":path,"text":local.packed}),move |w, mut response|{
                let note: Note = parse(response["note"].take())?;
                if note.path!=path || note.rev!=1 || note.text!=local.packed {
                    return Err("Server did not confirm this note.".into());
                }
                w.link_original(local,note,true)
            })
        })
    }

    pub(super) fn create_on_server(
        &mut self,
        path: String,
        text: String,
        point: Option<(f32, f32)>,
    ) -> Result<()> {
        if self.current()?.snapshot().kind != "owner" || !valid_note_name(&path) {
            return Err("Choose a valid Markdown name in your own workspace.".into());
        }
        if self.created.is_some() {
            return Err("Please wait for the previous note.".into());
        }
        self.call(
            Lane::Action,
            "add",
            json!({"path":path,"text":text}),
            move |w, mut value| {
                let added: Note = parse(value["note"].take())?;
                if added.path != path || added.rev != 1 || added.text != text {
                    return Err("The server returned a different note. Check shared notes.".into());
                }
                if let Some(s) = w.session.as_mut() {
                    s.cache.paused = false;
                }
                w.created = Some((path, point));
                w.schedule(0);
                w.commit()?;
                w.hide();
                Ok(())
            },
        )
    }

    pub(super) fn invite_note(&mut self, path: &str) -> Result<()> {
        let s = self.current()?;
        if s.snapshot().kind != "owner" || s.snapshot().note(path).is_none() {
            return Err("Choose one of your own shared notes.".into());
        }
        self.grant_form(false, None, Some(path))
    }

    fn grant_page(&mut self, agent: bool, values: Option<&Fields>) -> Result<()> {
        self.grant_form(agent, values, None)
    }

    fn grant_form(
        &mut self,
        agent: bool,
        values: Option<&Fields>,
        single: Option<&str>,
    ) -> Result<()> {
        let snapshot = self.current()?.snapshot();
        if !agent && snapshot.kind != "owner" {
            return Err("Only the owner can invite friends.".into());
        }
        let scope = match (&self.screen, values) {
            (Screen::Grant { scope, .. }, Some(_)) => scope.clone(),
            _ => snapshot
                .notes
                .iter()
                .filter(|n| single.is_none_or(|path| path == n.path))
                .map(|n| (n.path.clone(), n.rev))
                .collect(),
        };
        if scope.is_empty() {
            return Err("There are no shared notes to select.".into());
        }
        let all = single.is_some()
            || values.is_some_and(|v| (0..scope.len()).any(|i| !checked(v, &format!("n{i}"))));
        let value = |k: &str, default: &str| {
            values
                .and_then(|v| v.get(k))
                .cloned()
                .unwrap_or_else(|| default.into())
        };
        let mut items = if agent {
            vec![Input(
                "name".into(),
                "Agent name".into(),
                value("name", "Stratacode"),
                false,
            )]
        } else {
            vec![
                Text("The invitation can be used once.".into()),
                Input(
                    "ttl".into(),
                    "Expires after 1 to 168 hours".into(),
                    value("ttl", "1"),
                    false,
                ),
            ]
        };
        if snapshot.can_edit()
            && (if agent {
                snapshot.agents_all && snapshot.allow_agent_edits
            } else {
                snapshot.editors_all
            })
        {
            items.push(Text(if agent {
                "Authorize editing across all your current and future shared notes.".into()
            } else {
                "Give this editor access to all current and future server notes.".into()
            }));
            items.push(Primary(
                "grant_all".into(),
                if agent {
                    "Connect editing agent to all notes".into()
                } else {
                    "Invite editor to all notes".into()
                },
            ));
            items.push(Label("Or choose specific notes".into()));
        } else if agent && !snapshot.allow_agent_edits {
            items.push(Text("Read only. Editing requires an editor account and agent writes enabled by the owner.".into()));
        }
        if snapshot.can_edit() && (!agent || snapshot.allow_agent_edits) {
            items.push(Check(
                "edit".into(),
                "Allow edits".into(),
                values.is_some_and(|v| checked(v, "edit")),
            ));
        }
        items.push(Text(
            "Selected notes include future revisions. Access is read only unless you allow edits."
                .into(),
        ));
        if single.is_none() {
            items.push(Button(
                "all".into(),
                if all { "Clear selection" } else { "Select all" }.into(),
            ));
        }
        items.extend(
            scope
                .iter()
                .enumerate()
                .map(|(i, (path, _))| Check(format!("n{i}"), path.clone(), all)),
        );
        items.push(Primary(
            "grant".into(),
            if agent {
                "Create agent configuration"
            } else {
                "Create invitation"
            }
            .into(),
        ));
        items.push(back());
        let title = if agent {
            "Connect MCP agent"
        } else {
            "Invite a friend"
        };
        self.page(Screen::Grant { agent, scope }, Page::new(title, items));
        Ok(())
    }

    fn grant(&mut self, values: &Fields, follow: bool) -> Result<()> {
        let Screen::Grant { agent, scope } = &self.screen else {
            return Err("Choose notes first.".into());
        };
        let s = self.current()?;
        let mut paths = Vec::new();
        let mut revisions = serde_json::Map::new();
        for (i, (path, rev)) in scope.iter().enumerate() {
            if !checked(values, &format!("n{i}")) {
                continue;
            }
            if s.drafts.contains_key(path) || s.snapshot().note(path).map(|n| n.rev) != Some(*rev) {
                return Err(
                    "The selection changed. Sync and review the current notes before sharing."
                        .into(),
                );
            }
            paths.push(path);
            revisions.insert(path.clone(), json!(rev));
        }
        if paths.is_empty() && !follow {
            return Err("Select at least one note.".into());
        }
        if follow
            && !(if *agent {
                s.snapshot().agents_all
            } else {
                s.snapshot().editors_all
            })
        {
            return Err("Reopen sharing to review access.".into());
        }
        let edit = follow || checked(values, "edit");
        if edit && (!s.snapshot().can_edit() || (*agent && !s.snapshot().allow_agent_edits)) {
            return Err("Edit access is unavailable.".into());
        }
        let mut body = json!({"paths":paths,"revisions":revisions,"followAll":follow,"role":if edit {"edit"} else {"read"}});
        if *agent {
            body["name"] = required(values, "name", "an agent name")?.into();
            let endpoint = s.endpoint.clone();
            self.call(Lane::Action, "grant", body, move |w, value| {
                let token = key(value["token"].as_str().unwrap_or_default())?;
                let id: String = parse(value["id"].clone())?;
                match super::agent::save(&endpoint, &id, &token) {
                    Ok(config) => w.agent_config(config),
                    Err(_) => {
                        return w.call(Lane::Action, "revoke", json!({"id":id}), |_, _| {
                            Err("Could not save setup. The unused grant was revoked.".into())
                        })
                    }
                }
                Ok(())
            })
        } else {
            let hours = required(values, "ttl", "an expiry in hours")?
                .parse::<u64>()
                .ok()
                .filter(|n| (1..=168).contains(n))
                .ok_or("Enter 1 to 168 hours.")?;
            body["ttl"] = json!(hours * 3600);
            self.call(Lane::Action, "invite", body, |w, value| {
                let link: String = parse(value["link"].clone())?;
                invitation(&link)?;
                w.page(
                    Screen::Other,
                    Page::new(
                        "Invitation link",
                        vec![
                            Text(
                                "Send this single-use link only to the intended recipient.".into(),
                            ),
                            Code(link.clone()),
                            Qr(link),
                            back(),
                        ],
                    ),
                );
                Ok(())
            })
        }
    }

    fn policy(&mut self, body: Value) -> Result<()> {
        if self.current()?.snapshot().kind != "owner" {
            return Err("Only the server owner can change sharing settings.".into());
        }
        let saved = body.get("revision").is_some();
        self.call(Lane::Action, "policy", body, move |w, value| {
            let p: Policy = parse(value)?;
            let mut items = vec![];
            if saved {
                items.push(Label("Saved · connected clients update automatically".into()));
            }
            items.push(Text("Applies to this server. Private folders stay on your device. Read-only invitations never gain edit rights.".into()));
            items.push(Check("editors".into(), "Editors can follow all server notes".into(), p.editors_all));
            items.push(Text("Includes existing editors and future notes. Selected-only invitations stay limited.".into()));
            if p.agent_capable {
                items.push(Check("writes".into(), "Allow agents with edit grants to write".into(), p.agent_edits));
            } else {
                items.push(Text("Agent writes are disabled by the server operator.".into()));
            }
            items.push(Check("agents".into(), "Agents can follow their editor’s notes".into(), p.agents_all));
            items.push(Text("Only agents authorized for all notes follow new ones. Turning a setting back on restores eligible grants.".into()));
            items.push(Primary("save_policy".into(), "Save sharing settings".into()));
            items.push(Button("members".into(), "Manage individual access".into()));
            items.push(back());
            w.page(Screen::Policy(p.revision),Page::new("Sharing permissions",items));
            Ok(())
        })
    }

    fn agent_config(&mut self, config: String) {
        self.page(Screen::Other, Page::new("Connect to Stratacode", vec![
            Text("Copy the setup below into Stratacode on this PC. The agent key stays protected by your Windows account.".into()),
            Code(format!("Add this local MCP server.\nKeep my other servers. Run list_notes.\n{config}")),
            Text("No token or Node.js setup needed. Find this setup again in Manage access.".into()),
            Button("members".into(), "Manage access".into()), back()]));
    }

    fn prepare_agent(&mut self) -> Result<()> {
        if self.active {
            return self.grant_page(true, None);
        }
        // A paused owner can authorize a client without leaving the local editor.
        self.call(Lane::Action, "snapshot", json!({}), |w, value| {
            let next: Snapshot = parse(value)?;
            next.validate()?;
            let s = w.session.as_mut().ok_or("Open shared notes first.")?;
            if !s.snapshot().same_identity(&next) {
                return Err("Server identity changed.".into());
            }
            s.reconcile(next);
            w.commit()?;
            w.grant_page(true, None)
        })
    }

    fn limit(&mut self, id: &str) -> Result<()> {
        let Screen::Members(members, choices) = &self.screen else {
            return Err("Reopen Manage access.".into());
        };
        let member = members
            .iter()
            .find(|m| m.id == id && m.can_restrict)
            .ok_or("Reopen Manage access.")?;
        let parent = members
            .iter()
            .find(|m| Some(&m.id) == member.parent_id.as_ref());
        let choices: Vec<_> = choices
            .iter()
            .filter(|n| parent.is_none_or(|p| p.paths.contains(&n.path)))
            .cloned()
            .collect();
        let mut items = vec![Text(format!(
            "Only checked notes will be available to {}. New notes will be excluded.",
            member.name
        ))];
        for (i, n) in choices.iter().enumerate() {
            items.push(Check(
                format!("n{i}"),
                n.path.clone(),
                member.paths.contains(&n.path),
            ));
        }
        items.push(Primary("save_limit".into(), "Save selected notes".into()));
        items.push(Button("members".into(), "Cancel".into()));
        self.page(
            Screen::Limit(id.to_owned(), choices),
            Page::new("Choose access", items),
        );
        Ok(())
    }

    fn members(&mut self) -> Result<()> {
        self.call(Lane::Action, "members", json!({}), |w, mut value| {
            let members: Vec<Member> = parse(value["members"].take())?;
            let choices: Vec<Choice> = if value["choices"].is_array() {
                parse(value["choices"].take())?
            } else {
                vec![]
            };
            let mut items = vec![back()];
            if members.is_empty() {
                items.push(Text("No active grants or invitations.".into()));
            }
            for m in &members {
                let short: String = m.id.chars().take(6).collect();
                items.push(Label(format!(
                    "{} · {} {} · {}",
                    m.name,
                    m.kind,
                    short,
                    access(&m.role)
                )));
                if let Some(expires) = m.expires {
                    items.push(Text(format!("Expires {}", timestamp(expires))));
                }
                if m.follows_all {
                    items.push(Text("Follows current and future notes".into()));
                }
                if m.kind == "agent" && super::agent::saved(&m.id) {
                    items.push(Button(format!("setup:{}", m.id), "Show MCP setup".into()));
                }
                if m.can_restrict && w.current()?.snapshot().kind == "owner" {
                    items.push(Button(
                        format!("restrict:{}", m.id),
                        "Choose specific notes".into(),
                    ));
                    if m.selected_only {
                        items.push(Button(
                            format!("follow:{}", m.id),
                            "Restore access to all eligible notes".into(),
                        ));
                    }
                }
                if m.paths.is_empty() {
                    items.push(Text("No notes available".into()));
                } else {
                    items.push(Code(m.paths.join("\n")));
                }
                items.push(Danger(
                    format!("revoke:{}:{} · {} {}", m.id, m.name, m.kind, short),
                    format!("Revoke access for {}", m.name),
                ));
            }
            w.page(
                Screen::Members(members, choices),
                Page::new("Manage access", items),
            );
            Ok(())
        })
    }

    fn history(&mut self, path: String, deleted: Option<u64>) -> Result<()> {
        self.call(
            Lane::Action,
            "history",
            json!({"path":path}),
            move |w, mut value| {
                let mut versions: Vec<Note> = parse(value["versions"].take())?;
                if versions.is_empty() || versions.iter().any(|n| n.path != path) {
                    return Err("No earlier revision available.".into());
                }
                if let Some(rev) = deleted {
                    let previous = versions.pop().ok_or("Missing revision.")?;
                    w.revision(path, rev, previous, true)?;
                } else {
                    let mut items = vec![Button("history".into(), "Back".into())];
                    items.extend(
                        versions
                            .iter()
                            .enumerate()
                            .rev()
                            .map(|(i, n)| Button(format!("revision:{i}"), details(n))),
                    );
                    w.page(
                        Screen::History(path.clone(), versions),
                        Page::new(path, items),
                    );
                }
                Ok(())
            },
        )
    }

    fn revision(
        &mut self,
        path: String,
        revision: u64,
        version: Note,
        deleted: bool,
    ) -> Result<()> {
        let mut items = vec![Label(details(&version)), Code(version.text.clone())];
        if deleted {
            items.push(Text(
                "Restoring creates a new revision visible to anyone with all-note access. Note-specific grants stay removed.".into(),
            ));
            items.push(Primary("restore".into(), "Restore note".into()));
            items.push(Button("trash".into(), "Back".into()));
        } else {
            if self.current()?.snapshot().can_edit() && version.rev < revision {
                items.push(Primary("restore".into(), "Restore this revision".into()));
            }
            items.push(Button(format!("versions:{path}"), "Back".into()));
        }
        let page = Page::new(path.clone(), items);
        self.page(
            Screen::Restore {
                path,
                revision,
                version,
                deleted,
            },
            page,
        );
        Ok(())
    }

    fn restore(&mut self) -> Result<()> {
        let Screen::Restore {
            path,
            revision,
            version,
            deleted,
        } = &self.screen
        else {
            return Err(CHANGED.into());
        };
        let s = self.current()?;
        if s.drafts.contains_key(path) {
            return Err("Sync or resolve your local changes first.".into());
        }
        if *deleted {
            let body = json!({"ownerId":s.snapshot().id,"changes":[{"path":path,"rev":revision,"text":version.text}]});
            self.call(Lane::Action, "reconcile", body, Self::changed)
        } else {
            let body = json!({"path":path,"rev":revision,"targetRev":version.rev});
            self.call(Lane::Action, "undo", body, Self::changed)
        }
    }

    fn changed(&mut self, _: Value) -> Result<()> {
        self.schedule(0);
        self.home();
        Ok(())
    }

    fn trash(&mut self) -> Result<()> {
        self.call(Lane::Action, "vault", json!({}), |w, value| {
            if value["id"].as_str() != Some(w.current()?.snapshot().id.as_str()) {
                return Err("Shared identity changed.".into());
            }
            let mut items = vec![back()];
            for note in value["notes"].as_array().ok_or("Invalid deleted notes.")? {
                if note.get("text") != Some(&Value::Null) {
                    continue;
                }
                let path = note["path"].as_str().ok_or("Missing deleted note path.")?;
                let rev = note["rev"]
                    .as_u64()
                    .ok_or("Missing deleted note revision.")?;
                if valid_note_name(path) {
                    items.push(Button(format!("deleted:{rev}:{path}"), path.into()));
                }
            }
            if items.len() == 1 {
                items.push(Text("No deleted notes.".into()));
            }
            w.page(Screen::Other, Page::new("Deleted notes", items));
            Ok(())
        })
    }

    fn review(&mut self, path: String) -> Result<()> {
        let s = self.current()?;
        let draft = s.drafts.get(&path).ok_or(CHANGED)?.clone();
        let remote = s.snapshot().note(&path).cloned();
        let page = if let Some(n) = &remote {
            Page::new(
                format!("Resolve {path}"),
                vec![
                    Label(details(n)),
                    Code(n.text.clone()),
                    Area(
                        "merge".into(),
                        "Your draft · edit to merge both versions".into(),
                        draft.text.clone(),
                    ),
                    Primary("merge".into(), "Save merged version".into()),
                    Danger(
                        "discard".into(),
                        "Discard draft and use server version".into(),
                    ),
                    back(),
                ],
            )
        } else {
            Page::new(
                format!("Draft of {path}"),
                vec![
                    Text("This shared note was removed. Copy your offline draft before discarding it.".into()),
                    Code(draft.text.clone()),
                    Danger("discard".into(), "Discard offline draft".into()),
                    back(),
                ],
            )
        };
        self.page(
            Screen::Review {
                path,
                draft,
                remote,
            },
            page,
        );
        Ok(())
    }

    fn resolve(&mut self, text: Option<String>) -> Result<()> {
        let Screen::Review {
            path,
            draft,
            remote,
        } = &self.screen
        else {
            return Err(CHANGED.into());
        };
        let s = self.session.as_mut().ok_or(CHANGED)?;
        if s.drafts.get(path) != Some(draft) || s.snapshot().note(path) != remote.as_ref() {
            return Err(CHANGED.into());
        }
        if let Some(text) = text {
            let n = remote.as_ref().ok_or(CHANGED)?;
            s.drafts.insert(
                path.clone(),
                Draft {
                    rev: n.rev,
                    base: n.text.clone(),
                    text,
                },
            );
        } else {
            s.drafts.remove(path);
        }
        if let Err(error) = self.store.save_drafts(s) {
            s.drafts.insert(path.clone(), draft.clone());
            return Err(error);
        }
        self.announce();
        self.schedule(0);
        self.home();
        Ok(())
    }

    pub(super) fn action(&mut self, id: &str, values: Fields) -> Result<()> {
        let (action, arg) = id.split_once(':').unwrap_or((id, ""));
        let invalid = "Reopen sharing to review current permissions.";
        match action {
            "home" => self.home(),
            "publish_local" => {
                let Some(s)=&self.session else {
                    self.page(Screen::Other,Page::new("Share this note",vec![
                        Text("Connect to your server, then choose Share on a local note to keep it in sync.".into()),
                        Primary("owner".into(),"Connect as owner".into()),back()
                    ]));
                    return Ok(());
                };
                if s.snapshot().kind!="owner"{return Err("Only the server owner can add notes.".into())}
                let path=required(&values,"path","a note")?;
                let text=values.get("text").ok_or("No note open.")?.clone();
                if let Some(owner)=values.get("owner"){
                    if owner != &s.snapshot().id || values.get("endpoint")!=Some(&s.endpoint) {
                        return Err("Your vault and sharing workspace use different servers or accounts.".into());
                    }
                    return self.invite_synced(path,text);
                }
                let name=path.rsplit('/').next().unwrap_or(&path);
                let root=required(&values,"root","the project")?;
                let packed=values.get("packed").cloned().unwrap_or_else(||text.clone());
                let items=vec![
                    Text(format!("Keep this note in sync with {}. Anyone with all-note access can see this note, its photos and future edits. Other project files stay private.",s.endpoint)),
                    Input("path".into(),"Shared note name".into(),name.into(),false),
                    Primary("publish".into(),"Share and keep in sync".into()),back()
                ];
                self.page(Screen::Publish(LocalShare{root,path,original:text,packed}),Page::new("Share this note",items));
            }
            "publish" => {
                let Screen::Publish(local)=&self.screen else{return Err(invalid.into())};
                let mut path=required(&values,"path","a note name")?;
                if !path.to_ascii_lowercase().ends_with(".md"){path.push_str(".md")}
                self.publish(local.clone(),path)?;
            }
            "reconnect" => {
                let Screen::Reconnect(local,note)=&self.screen else{return Err(invalid.into())};
                self.link_original(local.clone(),note.clone(),false)?;
            }
            "linked" => self.invite_synced(required(&values,"path","a note")?,values.get("text").ok_or(invalid)?.clone())?,
            "quick_invite" if self.active => self.invite_note(&required(&values,"path","a note")?)?,
            "owner" if self.session.is_none() => self.page(
                Screen::Other,
                Page::new(
                    "Connect as owner",
                    vec![
                        Text("Connect only to your own private server. Your local vault stays separate.".into()),
                        Input("endpoint".into(), "Server address".into(), String::new(), false),
                        Input("token".into(), "Owner key from owner.key".into(), String::new(), true),
                        Primary("connect".into(), "Open shared workspace".into()),
                        back(),
                    ],
                ),
            ),
            "connect" if self.session.is_none() => self.owner(&values)?,
            "scan" | "clipboard" if self.session.is_none() => {
                let clipboard = action == "clipboard";
                self.spawn(
                    Lane::Action,
                    move || {
                        let link = if clipboard {
                            transport::clipboard().map(Some)
                        } else {
                            transport::scan()
                        };
                        link.map(|result| json!(result)).map_err(Failure::invalid)
                    },
                    |w, value| {
                        if let Some(link) = value.as_str() {
                            w.join_page(link.into());
                        }
                        Ok(())
                    },
                )?;
            }
            "preview" if self.session.is_none() => self.preview(&required(&values, "link", "an invitation link")?)?,
            "join" if self.session.is_none() => self.join(required(&values, "name", "your display name")?)?,
            "resume" => {
                self.session.as_mut().ok_or(invalid)?.cache.paused = false;
                self.commit()?;
                self.schedule(0);
                self.hide();
            }
            "disconnect" => self.page(
                Screen::Disconnect,
                Page::new(
                    "Disconnect from shared notes?",
                    vec![
                        Text("This removes the cache and sign-in key from this device.".into()),
                        Text("Friends will need a new invitation. Agent access continues until revoked.".into()),
                        Danger("leave".into(), "Remove from this device".into()),
                        back(),
                    ],
                ),
            ),
            "leave" if matches!(self.screen, Screen::Disconnect) => self.leave(false)?,
            "policy" => self.policy(json!({}))?,
            "save_policy" => {
                let Screen::Policy(revision) = self.screen else { return Err(invalid.into()) };
                self.policy(json!({
                    "revision": revision,
                    "editorsAll": checked(&values, "editors"),
                    "agentsAll": checked(&values, "agents"),
                    "agentEdits": checked(&values, "writes")
                }))?;
            }
            "restrict" => self.limit(arg)?,
            "save_limit" => {
                let Screen::Limit(id, choices) = &self.screen else { return Err(invalid.into()) };
                let mut revisions = serde_json::Map::new();
                for (i, note) in choices.iter().enumerate() {
                    if checked(&values, &format!("n{i}")) {
                        revisions.insert(note.path.clone(), note.rev.into());
                    }
                }
                let paths: Vec<_> = revisions.keys().collect();
                let body = json!({"id":id, "selectedOnly":true, "paths":paths, "revisions":revisions});
                self.call(Lane::Action, "access", body, |w, _| w.members())?;
            }
            "follow" if self.current()?.snapshot().kind == "owner" => {
                let body = json!({"id":arg, "selectedOnly":false});
                self.call(Lane::Action, "access", body, |w, _| w.members())?;
            }
            "setup" => self.agent_config(super::agent::config(arg)?),
            "agent" => self.prepare_agent()?,
            "grant" | "grant_all" => self.grant(&values, action == "grant_all")?,
            _ if !self.active && !matches!(action,"members"|"all"|"revoke"|"confirm") => return Err(invalid.into()),
            "pause" => {
                self.session.as_mut().ok_or(invalid)?.cache.paused = true;
                self.commit()?;
                self.reset();
            }
            "sync" => {
                self.status("Synchronizing…");
                self.schedule(0);
            }
            "review" => self.review(arg.into())?,
            "discard" => self.resolve(None)?,
            "merge" => self.resolve(Some(values.get("merge").ok_or("Missing merged text.")?.clone()))?,
            "invite" => self.grant_page(false, None)?,
            "all" => {
                let Screen::Grant { agent, .. } = &self.screen else {
                    return Err(invalid.into());
                };
                self.grant_page(*agent, Some(&values))?;
            }
            "members" => self.members()?,
            "revoke" => {
                let (id, identity) = arg.split_once(':').ok_or(invalid)?;
                self.page(
                    Screen::Revoke(id.into()),
                    Page::new(
                        "Revoke access?",
                        vec![
                            Label(identity.into()),
                            Text("Access will end immediately, including dependent agent grants.".into()),
                            Danger("confirm".into(), "Revoke access".into()),
                            Button("members".into(), "Back".into()),
                        ],
                    ),
                );
            }
            "confirm" => {
                let Screen::Revoke(id) = &self.screen else {
                    return Err(invalid.into());
                };
                self.call(Lane::Action, "revoke", json!({"id":id}), |w, _| w.members())?;
            }
            "add" => self.page(
                Screen::Other,
                Page::new(
                    "New shared note",
                    vec![
                        Input("path".into(), "Shared note path".into(), String::new(), false),
                        Area("text".into(), "Markdown".into(), String::new()),
                        Primary("create".into(), "Create on server".into()),
                        back(),
                    ],
                ),
            ),
            "create" => {
                let mut path = required(&values, "path", "a shared note path")?;
                if !path.to_ascii_lowercase().ends_with(".md") {
                    path.push_str(".md");
                }
                if !valid_note_name(&path) {
                    return Err("Enter a relative Markdown path.".into());
                }
                let text = values.get("text").ok_or("Missing Markdown text.")?;
                self.create_on_server(path,text.clone(),None)?;
            }
            "history" => {
                let mut items = vec![back()];
                items.extend(
                    self.current()?
                        .snapshot()
                        .notes
                        .iter()
                        .map(|n| Button(format!("versions:{}", n.path), format!("{} · {}", n.path, details(n)))),
                );
                if items.len() == 1 {
                    items.push(Text("No shared notes.".into()));
                }
                self.page(Screen::Other, Page::new("Revision history", items));
            }
            "versions" => self.history(arg.into(), None)?,
            "revision" => {
                let Screen::History(path, versions) = &self.screen else {
                    return Err(CHANGED.into());
                };
                let i = arg.parse::<usize>().map_err(|_| CHANGED)?;
                let n = versions.get(i).ok_or(CHANGED)?;
                self.revision(path.clone(), versions.last().ok_or(CHANGED)?.rev, n.clone(), false)?;
            }
            "trash" => self.trash()?,
            "deleted" => {
                let (rev, path) = arg.split_once(':').ok_or(CHANGED)?;
                self.history(path.into(), Some(rev.parse().map_err(|_| CHANGED)?))?;
            }
            "restore" => self.restore()?,
            _ => return Err(invalid.into()),
        }
        Ok(())
    }
}
