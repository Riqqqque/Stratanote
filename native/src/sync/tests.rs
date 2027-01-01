use super::*;
use crate::panel::Item;
use plan::{reconcile, Baseline, Local, Revision, Snapshot};
use serde_json::json;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const FILE: &str = "Draft.md";
const OWNER: &str = "owner-test";

fn note(path: &str, text: Option<&str>, rev: u64) -> Revision {
    Revision {
        path: path.into(),
        text: text.map(str::to_owned),
        rev,
        born: None,
    }
}

fn vault(notes: Vec<Revision>) -> Snapshot {
    Snapshot {
        id: OWNER.into(),
        kind: "owner".into(),
        cursor: None,
        notes,
    }
}

fn local(text: &str) -> Local {
    Local::from([(FILE.into(), text.into())])
}

fn base() -> Baseline {
    reconcile(
        local("original"),
        vault(vec![note(FILE, Some("original"), 2)]),
        &Baseline::new(),
        None,
    )
    .unwrap()
    .next
}

#[test]
fn offline_edits_go_in_the_right_direction_and_require_acknowledgement() {
    let old = vault(vec![note(FILE, Some("original"), 2)]);
    let mut change = reconcile(local("new"), old, &base(), None).unwrap();
    assert_eq!(change.push, [note(FILE, Some("new"), 2)]);
    assert!(change.pull.is_empty());
    assert!(change.next.is_empty());
    for invalid in [
        vec![],
        vec![note(FILE, Some("wrong"), 3)],
        vec![note(FILE, Some("new"), 4)],
    ] {
        assert!(change.acknowledge(0..1, vault(invalid)).is_err());
    }
    change
        .acknowledge(0..1, vault(vec![note(FILE, Some("new"), 3)]))
        .unwrap();
    let bytes = serde_json::to_string(&change.next).unwrap();
    assert!(!bytes.contains("original") && !bytes.contains("new"));
    let later = vault(vec![note(FILE, Some("theirs"), 4)]);
    let result = reconcile(
        local("new"),
        later,
        &serde_json::from_str(&bytes).unwrap(),
        None,
    )
    .unwrap();
    assert!(result.push.is_empty());
    assert_eq!(result.pull[0].before.as_deref(), Some("new"));
    assert_eq!(result.pull[0].after.as_deref(), Some("theirs"));
}

#[test]
fn concurrent_changes_retain_both_texts_and_reject_stale_decisions() {
    let their = || vault(vec![note(FILE, Some("theirs"), 3)]);
    let preview = reconcile(local("mine"), their(), &base(), None).unwrap();
    assert!(preview.push.is_empty() && preview.pull.is_empty());
    let decision = |use_local| {
        Some(Decision {
            item: preview.review[0].clone(),
            use_local,
        })
    };
    let mine = reconcile(local("mine"), their(), &base(), decision(true)).unwrap();
    assert_eq!(mine.push, [note(FILE, Some("mine"), 3)]);
    let result = reconcile(local("mine"), their(), &base(), decision(false)).unwrap();
    assert_eq!(result.pull.len(), 2);
    assert!(result.copied && result.pull[0].path.contains("local copy"));
    assert_eq!(result.pull[0].after.as_deref(), Some("mine"));
    assert!(result.pull[0].before.is_none());
    assert_eq!(result.pull[1].before.as_deref(), Some("mine"));
    assert_eq!(result.pull[1].after.as_deref(), Some("theirs"));
    assert!(reconcile(local("newer"), their(), &base(), decision(false)).is_err());
    assert!(reconcile(
        local("mine"),
        vault(vec![note(FILE, Some("theirs"), 4)]),
        &base(),
        decision(true)
    )
    .is_err());
    assert!(reconcile(local("theirs"), their(), &base(), decision(true)).is_err());
}

#[test]
fn no_automatic_deletes_and_no_offline_writes_to_reused_paths() {
    let old = || vault(vec![note(FILE, Some("original"), 2)]);
    let review = reconcile(Local::new(), old(), &base(), None).unwrap();
    assert!(review.push.is_empty() && review.pull.is_empty());
    let remove = Decision {
        item: review.review[0].clone(),
        use_local: true,
    };
    let result = reconcile(Local::new(), old(), &base(), Some(remove)).unwrap();
    assert_eq!(result.push, [note(FILE, None, 2)]);
    let tombstone = || vault(vec![note(FILE, None, 3)]);
    let review = reconcile(local(""), tombstone(), &base(), None).unwrap();
    assert!(review.push.is_empty() && review.pull.is_empty());
    let remove = Decision {
        item: review.review[0].clone(),
        use_local: false,
    };
    let result = reconcile(local(""), tombstone(), &base(), Some(remove)).unwrap();
    assert_eq!(result.pull[0].before.as_deref(), Some(""));
    assert!(result.pull[0].after.is_none());
    let reused = Revision {
        born: Some(4),
        ..note(FILE, Some("original"), 4)
    };
    let result = reconcile(local("private edit"), vault(vec![reused]), &base(), None).unwrap();
    assert!(result.push.is_empty() && result.review.len() == 1);
}

#[test]
fn reject_history_regression_duplicate_paths_and_malformed_snapshots() {
    for notes in [
        vec![],
        vec![note(FILE, Some("original"), 1)],
        vec![note(FILE, Some("changed"), 2)],
    ] {
        assert!(reconcile(local("changed"), vault(notes), &base(), None).is_err());
    }
    assert!(reconcile(
        local("draft"),
        vault(vec![note("draft.md", Some("x"), 2)]),
        &Baseline::new(),
        None
    )
    .is_err());
    assert!(
        vault(vec![note(FILE, Some(""), 1), note("draft.md", Some(""), 1)])
            .check(None)
            .is_err()
    );
    for path in ["../file.md", "CON.md", ".hidden/Note.md", "a.txt"] {
        assert!(vault(vec![note(path, Some("x"), 1)]).check(None).is_err());
    }
    assert!(vault(vec![]).check(Some("other")).is_err());
    let mut friend = vault(vec![]);
    friend.kind = "friend".into();
    assert!(friend.check(None).is_err());
    assert!(serde_json::from_value::<Revision>(json!({"path": FILE, "rev": 3})).is_err());
}

#[test]
fn owner_binding_and_request_size_checks() {
    for address in [
        "http://notes.invalid",
        "https://a@notes.invalid",
        "https://notes.invalid/api",
        "https://notes.invalid/stratanote/api",
        "https://notes.invalid/stratanote/..",
        "https://notes.invalid?key=secret",
        "https://notes.invalid#x",
        "file:///folder",
    ] {
        assert!(Server::new(address, "test").is_err());
    }
    for address in [
        "http://[::1]:5555",
        "http://127.0.0.1",
        "http://localhost",
        "https://notes.invalid/",
    ] {
        assert!(Server::new(address, "test").is_ok());
    }
    assert_eq!(
        Server::new("https://NOTES.invalid/stratanote/", "test")
            .unwrap()
            .endpoint,
        "https://notes.invalid/stratanote"
    );
    let cfg = Config {
        root: "first".into(),
        server: Server::new("https://notes.invalid", "test").unwrap(),
        id: OWNER.into(),
        paused: false,
        links: None,
        base: base(),
    };
    assert!(cfg.check_binding("second").is_err());
    let n = note(FILE, Some("🌌\n\""), 0);
    let length = serde_json::to_vec(&json!({"ownerId": OWNER, "changes": [&n]}))
        .unwrap()
        .len();
    let changes = [n.clone(), n];
    assert!(remote::batches(OWNER, &changes, length - 1).is_err());
    assert_eq!(
        remote::batches(OWNER, &changes, length).ok().unwrap(),
        vec![0..1, 1..2]
    );
}

// Exercise the actual HTTP client, panel commands, pinned Vault and DPAPI
// without a configured account, a public listener, or a Node dependency.
struct Fixture {
    folder: PathBuf,
    server: std::net::SocketAddr,
    thread: Option<thread::JoinHandle<()>>,
    notes: Arc<Mutex<Vec<Revision>>>,
}

impl Fixture {
    fn new() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let folder =
            std::env::temp_dir().join(format!("stratanote-sync-{}-{now}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let folder = fs::canonicalize(&folder).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = listener.local_addr().unwrap();
        let notes = Arc::new(Mutex::new(vec![note("Server.md", Some("download"), 1)]));
        let state = notes.clone();
        let thread = Some(thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                let mut first = String::new();
                if reader.read_line(&mut first).unwrap() == 0 {
                    break;
                }
                let mut length = None;
                let mut authorized = false;
                for line in reader.by_ref().lines() {
                    let line = line.unwrap().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if line == "authorization: bearer synthetic-key" {
                        authorized = true;
                    }
                    if let Some(value) = line.strip_prefix("content-length: ") {
                        length = Some(value.parse::<usize>().unwrap());
                    }
                }
                assert!(authorized);
                let mut bytes = vec![0; length.unwrap()];
                reader.read_exact(&mut bytes).unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                let mut notes = state.lock().unwrap();
                let reply = if first.starts_with("POST /api/members ") {
                    json!({"members":[{"id":"guest","kind":"friend","role":"read","name":"Fixture","paths":["Server.md"],"secret":"do not forward"}]})
                } else if first.starts_with("POST /api/revoke ") {
                    assert_eq!(body["id"],"guest");
                    json!({})
                } else if first.starts_with("POST /api/invite ") {
                    assert_eq!(body,json!({"paths":["Server.md"],"role":"read","ttl":86400,"revisions":{"Server.md":1}}));
                    json!({"id":"invite","link":format!("http://{server}/#invite=synthetic"),"expires":1234})
                } else if first.starts_with("POST /api/wait ") {
                    assert_eq!(body["vault"], true);
                    json!({"changed": false})
                } else {
                    if first.starts_with("POST /api/reconcile ") {
                        assert_eq!(body["ownerId"], OWNER);
                        for mut n in
                            serde_json::from_value::<Vec<Revision>>(body["changes"].clone())
                                .unwrap()
                        {
                            let rev = notes.iter().find(|r| r.path == n.path).map_or(0, |r| r.rev);
                            assert_eq!(n.rev, rev);
                            notes.retain(|r| r.path != n.path);
                            n.rev += 1;
                            notes.push(n);
                        }
                    } else {
                        assert!(first.starts_with("POST /api/vault "));
                        assert_eq!(body, json!({}));
                    }
                    json!({"kind":"owner","id":OWNER,"notes":&*notes,"cursor":"v1"})
                }
                .to_string();
                drop(notes);
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{reply}", reply.len());
            }
        }));
        Self {
            folder,
            server,
            thread,
            notes,
        }
    }

    fn root(&self) -> &str {
        self.folder.to_str().unwrap()
    }

    fn device(&self) -> Device {
        let (tx, rx) = mpsc::channel();
        let (out, events) = crate::panel::Out::channel();
        let root = self.root().to_owned();
        let vault = Arc::new(Vault::pinned(&root).unwrap());
        let thread = Some(thread::spawn(move || run(root, vault, rx, out)));
        Device { tx, events, thread }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = TcpStream::connect(self.server);
        let _ = self.thread.take().unwrap().join();
        let _ = config::forget(self.root());
        let owned = self.folder.parent() == fs::canonicalize(std::env::temp_dir()).ok().as_deref();
        if owned
            && self.folder.ancestors().all(|p| {
                fs::symlink_metadata(p).is_ok_and(|m| {
                    use std::os::windows::fs::MetadataExt;
                    m.is_dir() && m.file_attributes() & 0x400 == 0
                })
            })
        {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }
}

#[test]
fn mcp_sharing_checks_owner_revisions_and_filters_results() {
    let f = Fixture::new();
    let mut cfg = Config {
        root: f.root().into(),
        server: Server::new(&format!("http://{}", f.server), "synthetic-key").unwrap(),
        id: OWNER.into(),
        paused: false,
        links: None,
        base: Default::default(),
    };
    cfg.save().unwrap();
    let mut notes = Local::from([("Server.md".into(), "download".into())]);
    let call =
        |action: &str, id: &str, n: &Local| manage(f.root(), action, "Server.md", "read", id, n);
    assert_eq!(call("sync_status", "", &notes).unwrap()["inSync"], true);
    let members = call("list_access", "", &notes).unwrap();
    assert_eq!(members["members"][0]["id"], "guest");
    assert!(members["members"][0].get("secret").is_none());
    assert!(call("revoke_access", OWNER, &notes).is_err());
    assert!(call("revoke_access", "guest", &notes).is_ok());
    let invite = call("invite_friend", "", &notes).unwrap();
    assert_eq!(invite["id"], "invite");
    assert!(invite.get("link").is_none());
    notes.insert("Server.md".into(), "pending edit".into());
    assert!(call("invite_friend", "", &notes).is_err());
    cfg.id = "changed".into();
    cfg.save().unwrap();
    assert!(call("list_access", "", &notes).is_err());
    cfg.paused = true;
    cfg.save().unwrap();
    assert!(call("sync_status", "", &notes).is_err());
}

struct Device {
    tx: mpsc::Sender<Command>,
    events: Receiver<Event>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Device {
    fn action(&self, id: &str) {
        self.tx
            .send(Command::Action(id.into(), Fields::new()))
            .unwrap();
    }

    fn wait(&self, test: impl Fn(&Event) -> bool) {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            let event = self
                .events
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .expect("sync event");
            if let Event::Error(error) = &event {
                panic!("{error}");
            }
            if test(&event) {
                return;
            }
        }
    }

    fn status(&self, text: &str) {
        self.wait(|event| matches!(event, Event::Status(s) if s == text));
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Stop);
        let _ = self.thread.take().unwrap().join();
    }
}

#[test]
fn automatic_names_reserve_previous_paths_even_while_paused() {
    let fixture = Fixture::new();
    let mut ws = crate::workspace::Workspace::default();
    ws.root = fixture.root().into();
    ws.vault = Vault::pinned(&ws.root).unwrap();
    let server = Server::new(&format!("http://{}", fixture.server), "synthetic-key").unwrap();
    let base = serde_json::from_value(json!({
        "Untitled.md":{"rev":1,"hash":"previous"},
        "Untitled 2.md":{"rev":2,"hash":null}
    }))
    .unwrap();
    Config {
        root: ws.root.clone(),
        server,
        id: OWNER.into(),
        paused: true,
        links: None,
        base,
    }
    .save()
    .unwrap();
    let candidate = fixture.folder.join("Stratanote Projects").join("Lab");
    assert!(configured_in_path(&candidate).unwrap());
    assert!(configured_in_path(&fixture.folder).unwrap());
    assert_eq!(ws.next_untitled().unwrap(), "Untitled 3.md");
    let path = "Untitled 3.md".to_owned();
    ws.change([(path.clone(), Some("pending".into()))].into())
        .unwrap();
    ws.change([(path, None)].into()).unwrap();
    assert_eq!(ws.next_untitled().unwrap(), "Untitled 4.md");
    config::forget(&ws.root).unwrap();
    assert!(!configured_in_path(&candidate).unwrap());
    assert_eq!(ws.next_untitled().unwrap(), "Untitled.md");
}

#[test]
fn loopback_review_sync_pause_restart_and_disconnect() {
    let fixture = Fixture::new();
    let draft = fixture.folder.join(FILE);
    let downloaded = fixture.folder.join("Server.md");
    fs::write(&draft, "upload").unwrap();
    let first = fixture.device();
    first.tx.send(Command::Open).unwrap();
    first.wait(|e| matches!(e, Event::Show(p) if p.items.iter().any(|i| matches!(i, Item::Input(_,_,_,true)))));
    let fields = Fields::from([
        ("endpoint".into(), format!("http://{}", fixture.server)),
        ("key".into(), "synthetic-key".into()),
    ]);
    first
        .tx
        .send(Command::Action("preview".into(), fields))
        .unwrap();
    first.wait(|e| matches!(e, Event::Show(p) if p.items.iter().any(|i| matches!(i, Item::Code(s) if s.contains(FILE) && s.contains("Server.md")))));
    assert!(!enabled(fixture.root()) && !downloaded.exists());
    assert_eq!(fixture.notes.lock().unwrap().len(), 1);
    first.action("enable");
    first.wait(|event| matches!(event, Event::Rescan));
    first.status("Vault synchronized");
    assert!(enabled(fixture.root()));
    assert_eq!(fs::read_to_string(&downloaded).unwrap(), "download");
    assert_eq!(
        fixture.notes.lock().unwrap()[1].text.as_deref(),
        Some("upload")
    );
    let settings = fs::read_to_string(config::location(fixture.root()).unwrap()).unwrap();
    for secret in ["upload", "download", "synthetic-key", fixture.root()] {
        assert!(!settings.contains(secret));
    }
    first.action("pause");
    first.status("Vault sync paused");
    drop(first);

    fs::write(&draft, "offline").unwrap();
    let second = fixture.device();
    second.status("Vault sync paused");
    assert_eq!(
        fixture.notes.lock().unwrap()[1].text.as_deref(),
        Some("upload")
    );
    second.tx.send(Command::Open).unwrap();
    second.action("resume");
    second.status("Vault synchronized");
    assert_eq!(
        fixture.notes.lock().unwrap()[1].text.as_deref(),
        Some("offline")
    );
    fs::write(&draft, "last edit").unwrap();
    second.tx.send(Command::Changed).unwrap();
    second.tx.send(Command::FinishSync).unwrap();
    drop(second);
    assert_eq!(
        fixture.notes.lock().unwrap()[1].text.as_deref(),
        Some("last edit")
    );
    let third = fixture.device();
    third.status("Vault synchronized");
    third.tx.send(Command::Open).unwrap();
    third.action("disconnect");
    third.action("forget");
    third.status("");
    assert!(!enabled(fixture.root()));
    assert_eq!(fs::read_to_string(&draft).unwrap(), "last edit");
    assert_eq!(fixture.notes.lock().unwrap().len(), 2);
}

#[test]
fn selective_sync_follows_renames_and_detaches_on_trash() {
    let f = Fixture::new();
    let vault = Vault::pinned(f.root()).unwrap();
    fs::write(f.folder.join(FILE), "download").unwrap();
    fs::write(f.folder.join("Private.md"), "private").unwrap();
    let link = NoteLink {
        root: f.root().into(),
        local: FILE.into(),
        remote: "Server.md".into(),
        original: "download".into(),
        packed: "download".into(),
        server_text: "download".into(),
        rev: 1,
        endpoint: format!("http://{}", f.server),
        owner: OWNER.into(),
        key: "synthetic-key".into(),
        invite: false,
    };
    link.install(&vault).unwrap();
    assert!(!config::location(f.root()).unwrap().exists());
    assert!(scoped(f.root()));
    assert!(connected_owner(f.root(), "Private.md").unwrap().is_none());
    assert!(change_path(f.root(), FILE, None, || Err("failed".into())).is_err());
    assert!(connected_owner(f.root(), FILE).unwrap().is_some());
    change_path(f.root(), FILE, Some("Next.md"), || {
        fs::rename(f.folder.join(FILE), f.folder.join("Next.md")).unwrap();
        Ok(())
    })
    .unwrap();
    fs::write(f.folder.join(FILE), "do not send").unwrap();
    let cfg = Config::load(f.root()).unwrap().unwrap();
    assert_eq!(
        cfg.input(&vault).unwrap(),
        Local::from([("Server.md".into(), "download".into())])
    );
    change_path(f.root(), "Next.md", None, || Ok(())).unwrap();
    assert!(!enabled(f.root()));
}
