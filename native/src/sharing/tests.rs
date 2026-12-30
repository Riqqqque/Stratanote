use super::{
    model::{merge_lines, Note, Session, Snapshot, Store},
    transport::{decode, decode_bitmap, invitation, origin},
};
use std::fs;

fn snapshot(text: &str, rev: u64) -> Snapshot {
    Snapshot {
        id: "friend-id".into(),
        name: "Guest".into(),
        role: "edit".into(),
        kind: "friend".into(),
        allow_agent_edits: false,
        notes: vec![Note {
            path: "Shared.md".into(),
            text: text.into(),
            rev,
            born: None,
            author: "Guest".into(),
            author_id: "friend-id".into(),
            kind: "friend".into(),
            at: 0,
        }],
        cursor: Some("cursor".into()),
    }
}

fn session(text: &str) -> Session {
    Session::new(
        "https://example.org".into(),
        "a".repeat(43),
        snapshot(text, 1),
        false,
    )
    .unwrap()
}

const PATH: &str = "Shared.md";

#[test]
fn disjoint_lines_preserve_line_endings_and_unicode() {
    for (base, left, right, want) in [
        ("a\r\nb\r\n", "α\r\nb\r\n", "a\r\nβ\r\n", "α\r\nβ\r\n"),
        ("a\nb\nc", "a\nb\nz", "x\na\nb\nc", "x\na\nb\nz"),
        ("a\nb\nc", "b\nc", "a\nb\nz", "b\nz"),
        ("a\nb", "z\nb", "a\nb\n", "z\nb\n"),
    ] {
        assert_eq!(merge_lines(base, left, right).as_deref(), Some(want));
        assert_eq!(merge_lines(base, right, left).as_deref(), Some(want));
    }
    assert_eq!(merge_lines("a", "local", "remote"), None);
    assert_eq!(merge_lines("a\n", "b\na\n", "c\na\n"), None);
    assert_eq!(merge_lines("a\na\nc\n", "a\nc\n", "a\na\nz\n"), None);
}

#[test]
fn concurrent_keystrokes_survive_late_write_acknowledgement() {
    let mut s = session("before");
    s.edit(PATH, "before".into(), "one".into()).unwrap();
    let (_, sent) = s.next_write().unwrap();
    s.edit(PATH, "one".into(), "two".into()).unwrap();
    s.acknowledge(PATH, &sent, snapshot("one", 2).notes.remove(0))
        .unwrap();
    let (_, pending) = s.next_write().unwrap();
    assert_eq!(
        (pending.rev, pending.text.as_str(), pending.base.as_str()),
        (2, "two", "one")
    );
    s.reconcile(snapshot("two", 3));
    assert!(s.drafts.is_empty());
    assert_eq!(s.visible()[PATH], "two");
}

#[test]
fn review_on_overlapping_reused_or_deleted_revision() {
    let mut restored = snapshot("a\nB", 2);
    restored.notes[0].born = Some(2);
    for next in [restored, snapshot("a\nB", 1), snapshot("Other\nb", 2)] {
        let mut s = session("a\nb");
        s.edit(PATH, "a\nb".into(), "A\nb".into()).unwrap();
        s.reconcile(next);
        assert_eq!(s.visible()[PATH], "A\nb");
        assert!(s.next_write().is_none());
        assert_eq!(s.status(), "Conflict · open sharing");
    }
    let mut s = session("base");
    s.edit(PATH, "base".into(), "draft".into()).unwrap();
    let mut empty = snapshot("base", 1);
    empty.notes.clear();
    s.reconcile(empty);
    assert!(s.visible().is_empty());
    assert_eq!(s.drafts[PATH].text, "draft");
    s.reconcile(snapshot("base", 1));
    assert!(s.next_write().is_none());
}

#[test]
fn disjoint_remote_change_rebases_pending_write() {
    let mut s = session("a\nb");
    s.edit(PATH, "a\nb".into(), "A\nb".into()).unwrap();
    s.reconcile(snapshot("a\nB", 2));
    let (_, draft) = s.next_write().unwrap();
    assert_eq!(
        (draft.rev, draft.base.as_str(), draft.text.as_str()),
        (2, "a\nB", "A\nB")
    );
}

#[test]
fn reject_wrong_scopes_and_stale_editor_preimages() {
    let mut s = session("first");
    s.reconcile(snapshot("new remote", 2));
    s.edit(PATH, "first".into(), "local".into()).unwrap();
    assert!(s.next_write().is_none());
    let mut other = snapshot("read", 3);
    other.role = "read".into();
    assert!(!s.snapshot().same_identity(&other));
    s.reconcile(other);
    assert!(s.edit(PATH, "read".into(), "edit".into()).is_err());
    assert!(s.next_write().is_none());
    let mut invalid = snapshot("x", 1);
    invalid.notes.push(invalid.notes[0].clone());
    assert!(invalid.validate().is_err());
    invalid.notes.remove(1);
    invalid.notes[0].path = "../personal.md".into();
    assert!(invalid.validate().is_err());
}

fn temporary_store() -> Store {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let store = Store(
        std::env::temp_dir().join(format!("stratanote-sharing-{}-{stamp}", std::process::id())),
    );
    fs::create_dir(&store.0).unwrap();
    store
}

#[test]
fn protected_cache_replays_only_the_same_accounts_drafts() {
    let store = temporary_store();
    let mut s = session("base");
    store.commit(&s).unwrap();
    let data = fs::read_to_string(store.cache_path()).unwrap();
    assert!(!data.contains(&s.token));
    s.edit(PATH, "base".into(), "pending".into()).unwrap();
    store.save_drafts(&s).unwrap();
    let mut restored = store.load().unwrap().unwrap();
    assert_eq!(restored.visible()[PATH], "pending");
    assert_eq!(restored.token, s.token);
    restored.cache.paused = true;
    store.commit(&restored).unwrap();
    assert!(store.load().unwrap().unwrap().cache.paused);
    s.cache.snapshot.id = "different-id".into();
    store.save_drafts(&s).unwrap();
    assert!(store.load().is_err());
    restored.reconcile(snapshot("pending", 2));
    store.commit(&restored).unwrap();
    assert!(store.load().unwrap().unwrap().drafts.is_empty());
    store.clear().unwrap();
    assert!(store.load().unwrap().is_none());
    fs::remove_dir(store.0).unwrap();
}

#[test]
fn offline_worker_journals_before_ack_and_refuses_stale_conflict_decisions() {
    use super::{Failure, Lane, Packet, Worker};
    use crate::panel::{Command, Event, Fields};
    let store = temporary_store();
    store.commit(&session("base")).unwrap();
    let (out, events) = crate::panel::Out::channel();
    let mut w = Worker::with_store(out.clone(), Store(store.0.clone())).unwrap();
    assert!(Worker::with_store(out, Store(store.0.clone())).is_err());
    let failed = |status| Packet {
        generation: 0,
        lane: Lane::Sync,
        response: Err(Failure {
            status,
            message: String::new(),
        }),
        done: Box::new(|_, _| panic!("Network error should not call success callback")),
    };
    w.finish(failed(0)).unwrap();
    assert!(
        matches!(events.try_recv(),Ok(Event::Shared(_,true,false,notes,_)) if notes[PATH]=="base")
    );
    w.command(Command::Edit(PATH.into(), "base".into(), "mine".into()))
        .unwrap();
    assert!(events
        .try_iter()
        .any(|e| matches!(e,Event::Acknowledged(path,text) if path==PATH && text=="mine")));
    assert_eq!(store.load().unwrap().unwrap().visible()[PATH], "mine");
    // No live socket in these tests. Feed responses in the order a stale
    // editor and two successive remote updates would produce.
    w.waiting = true;
    w.receive(snapshot("theirs", 2)).unwrap();
    w.command(Command::Open).unwrap();
    w.command(Command::Action(format!("review:{PATH}"), Fields::new()))
        .unwrap();
    w.receive(snapshot("newer", 3)).unwrap();
    assert!(w
        .command(Command::Action("discard".into(), Fields::new()))
        .is_err());
    assert_eq!(store.load().unwrap().unwrap().visible()[PATH], "mine");
    w.command(Command::Action(format!("review:{PATH}"), Fields::new()))
        .unwrap();
    w.command(Command::Action(
        "merge".into(),
        Fields::from([("merge".into(), "both".into())]),
    ))
    .unwrap();
    assert_eq!(
        store.load().unwrap().unwrap().next_write().unwrap().1.rev,
        3
    );
    assert!(w.leave(false).is_err());
    w.finish(failed(401)).unwrap();
    assert!(events.try_iter().any(|e| matches!(e, Event::Local)));
    assert!(!w.active);
    assert!(store.load().unwrap().is_none());
    drop(w);
    fs::remove_file(store.0.join("shared.lock")).unwrap();
    fs::remove_dir(store.0).unwrap();
}

#[test]
fn projects_pause_before_returning_to_local_notes_and_keep_shared_drafts() {
    use crate::panel::{Command, Event, Fields};
    let store = temporary_store();
    store.commit(&session("original")).unwrap();
    let (out, events) = crate::panel::Out::channel();
    let mut w = super::Worker::with_store(out, Store(store.0.clone())).unwrap();
    w.announce();
    w.command(Command::Edit(
        PATH.into(),
        "original".into(),
        "offline".into(),
    ))
    .unwrap();
    w.command(Command::Action("browse_projects".into(), Fields::new()))
        .unwrap();
    let mut local = false;
    let mut opened = false;
    for event in events.try_iter() {
        match event {
            Event::Local => local = true,
            Event::BrowseProjects => {
                assert!(local);
                opened = true
            }
            _ => {}
        }
    }
    assert!(opened && !w.active && w.due.is_none());
    let persisted = store.load().unwrap().unwrap();
    assert!(persisted.cache.paused);
    assert_eq!(persisted.visible()[PATH], "offline");
    drop(w);
    store.clear().unwrap();
    fs::remove_file(store.0.join("shared.lock")).unwrap();
    fs::remove_dir(store.0).unwrap();
}

#[test]
fn new_shared_notes_skip_deleted_names_and_check_the_owner() {
    let vault = serde_json::json!({"id":"owner-id","kind":"owner","notes":[
        {"path":"Untitled.md","text":null},
        {"path":"Folder/untitled 2.md","text":"current"}
    ]});
    assert_eq!(
        super::next_server_note(&vault, "owner-id").unwrap(),
        "Untitled 3.md"
    );
    assert!(super::next_server_note(&vault, "different").is_err());
    assert!(super::next_server_note(
        &serde_json::json!({"id":"owner-id","kind":"owner"}),
        "owner-id"
    )
    .is_err());
}

#[test]
fn quick_share_selects_only_the_open_note_and_checks_the_revision() {
    use super::Worker;
    use crate::panel::{Command, Event, Fields, Item};
    let store = temporary_store();
    let mut snap = snapshot("saved", 3);
    snap.kind = "owner".into();
    let mut second = snap.notes[0].clone();
    second.path = "Private.md".into();
    snap.notes.insert(0, second);
    let mut s = Session::new(
        "https://example.org".into(),
        "x".repeat(43),
        snap.clone(),
        false,
    )
    .unwrap();
    s.cache.paused = true;
    store.commit(&s).unwrap();
    let (out, events) = crate::panel::Out::channel();
    let mut w = Worker::with_store(out, Store(store.0.clone())).unwrap();
    w.command(Command::Open).unwrap();
    w.invite_note(PATH).unwrap();
    let page = events
        .try_iter()
        .filter_map(|e| {
            if let Event::Show(p) = e {
                Some(p)
            } else {
                None
            }
        })
        .last()
        .unwrap();
    assert!(page
        .items
        .iter()
        .any(|i| matches!(i,Item::Check(id,name,true) if id=="n0" && name==PATH)));
    assert!(page
        .items
        .iter()
        .any(|i| matches!(i,Item::Check(id,_,false) if id=="edit")));
    assert!(!page
        .items
        .iter()
        .any(|i| matches!(i,Item::Check(_,name,_) if name=="Private.md")));
    snap.notes[1].rev += 1;
    w.session.as_mut().unwrap().reconcile(snap);
    let fields = Fields::from([("n0".into(), "1".into())]);
    assert!(w
        .command(Command::Action("grant".into(), fields))
        .unwrap_err()
        .contains("selection changed"));
    assert!(!w.active);
    w.leave(false).unwrap();
    drop(w);
    fs::remove_file(store.0.join("shared.lock")).unwrap();
    fs::remove_dir(store.0).unwrap();
}

#[test]
fn scoped_grants_default_to_read_only_and_reject_changes_since_review() {
    use super::Worker;
    use crate::panel::{Command, Event, Fields, Item};
    let store = temporary_store();
    store.commit(&session("reviewed")).unwrap();
    let (out, events) = crate::panel::Out::channel();
    let mut w = Worker::with_store(out, Store(store.0.clone())).unwrap();
    w.announce();
    w.command(Command::Open).unwrap();
    assert!(w
        .command(Command::Action("invite".into(), Fields::new()))
        .is_err());
    w.command(Command::Action("agent".into(), Fields::new()))
        .unwrap();
    let page = events
        .try_iter()
        .filter_map(|event| {
            if let Event::Show(page) = event {
                Some(page)
            } else {
                None
            }
        })
        .last()
        .unwrap();
    assert!(page
        .items
        .iter()
        .any(|i| matches!(i, Item::Check(id,path,false) if id=="n0" && path==PATH)));
    assert!(!page
        .items
        .iter()
        .any(|i| matches!(i, Item::Check(id,..) if id=="edit")));
    let mut fields = Fields::from([("n0".into(), "1".into()), ("edit".into(), "1".into())]);
    assert_eq!(
        w.command(Command::Action("grant".into(), fields.clone()))
            .unwrap_err(),
        "Edit access is unavailable."
    );
    fields.remove("edit");
    w.session
        .as_mut()
        .unwrap()
        .reconcile(snapshot("updated", 2));
    assert!(w
        .command(Command::Action("grant".into(), fields))
        .unwrap_err()
        .contains("selection changed"));
    assert!(!w.working);
    w.leave(false).unwrap();
    drop(w);
    fs::remove_file(store.0.join("shared.lock")).unwrap();
    fs::remove_dir(store.0).unwrap();
}

#[test]
fn reverse_proxy_prefix_survives_invites_and_endpoint_validation() {
    let expected = "https://notes.example.org/stratanote";
    for input in [
        "https://NOTES.example.org:443/stratanote",
        "https://notes.example.org/stratanote/",
    ] {
        assert_eq!(origin(input).unwrap(), expected);
        let code = "x".repeat(43);
        let link = format!("{input}#invite={code}");
        assert_eq!(invitation(&link).unwrap(), (expected.into(), code));
    }
    for bad in [
        "https://notes.example.org/stratanote/..",
        "https://notes.example.org/x/%2E%2e/stratanote",
        "https://notes.example.org/stratanote/api",
        "https://notes.example.org//stratanote",
        "https://notes.example.org/stratanote//",
        "https://notes.example.org/Stratanote",
        "https://notes.example.org/stratanote?",
        "https://notes.example.org/stratanote#",
        "https://notes.example.org\\stratanote",
        "https://a:private@notes.example.org/stratanote",
        "https://@notes.example.org/stratanote",
        "https://notes.example.org/\tstratanote",
        "http://notes.example.org/stratanote",
    ] {
        assert!(origin(bad).is_err());
        assert!(invitation(&format!("{bad}#invite={}", "x".repeat(43))).is_err());
    }
}

#[test]
fn invitations_and_origins_are_reviewable_before_contact() {
    for invalid in [
        "http://example.org",
        "https://user@example.org",
        "https://example.org/path",
        "https://example.org/?x=1",
        "https://example.org/#secret",
        "file:///notes",
        "http://127.0.0.2",
    ] {
        assert!(origin(invalid).is_err(), "{invalid}");
    }
    assert_eq!(origin("http://[::1]:4386/").unwrap(), "http://[::1]:4386");
    assert_eq!(
        origin("https://NOTES.example.org/").unwrap(),
        "https://notes.example.org"
    );
    assert!(invitation("https://example.org/#invite=short").is_err());
    let link = format!("https://example.org/#invite={}", "x".repeat(43));
    assert_eq!(invitation(&link).unwrap().1, "x".repeat(43));
    let code = qrcode::QrCode::new(link.as_bytes()).unwrap();
    let side = (code.width() + 8) as u32 * 8;
    let img = image::GrayImage::from_fn(side, side, |x, y| {
        let x = (x / 8) as usize;
        let y = (y / 8) as usize;
        let ink = (4..code.width() + 4).contains(&x)
            && (4..code.width() + 4).contains(&y)
            && code[(x - 4, y - 4)] == qrcode::Color::Dark;
        image::Luma([if ink { 0 } else { 255 }])
    });
    let mut bmp = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageLuma8(img.clone())
        .to_rgb8()
        .write_to(&mut bmp, image::ImageFormat::Bmp)
        .unwrap();
    // The clipboard exposes the DIB without the 14-byte BMP file header.
    assert_eq!(decode_bitmap(&bmp.get_ref()[14..]).unwrap(), link);
    assert!(decode_bitmap(&[]).is_err());
    assert_eq!(decode(img).unwrap(), link);
}
