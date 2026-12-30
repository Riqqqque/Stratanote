use super::*;

#[test]
fn charcoal_is_default_without_changing_existing_themes() {
    assert_eq!(Preferences::default().theme, 1);
    let missing: Preferences = serde_json::from_str(r#"{"auto":true}"#).unwrap();
    assert_eq!(missing.theme, 1);
    assert!(missing.auto);
    for id in 0..=2 {
        let prefs: Preferences = serde_json::from_value(serde_json::json!({"theme":id})).unwrap();
        assert_eq!(prefs.theme, id);
    }
}

fn notes() -> App {
    let mut ws = Workspace::default();
    ws.shared = true;
    ws.readonly = true;
    ws.root = "Shared example".into();
    for (p, text) in [
        ("Field notes.md", "[[Track]] [[Hill]] [[Private]]"),
        ("A/Track.md", ""),
        ("B/Track.md", ""),
        ("Hill.md", "[[Field notes]]"),
    ] {
        ws.index.set(p, text)
    }
    ws.rebuild();
    let mut app = App::default();
    app.reset(ws);
    app
}

#[test]
fn new_note_types_immediately_and_switches_out_of_graph_without_losing_edits() {
    let dir = std::env::temp_dir().join(format!(
        "stratanote-new-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let mut ws = Workspace::default();
    ws.root = dir.canonicalize().unwrap().to_str().unwrap().to_owned();
    ws.vault = storage::Vault::pinned(&ws.root).unwrap();
    let mut app = App::default();
    app.reset(ws);
    app.action("new", "");
    assert!(app.dialog.is_none() && app.focus == Focus::Editor);
    assert_eq!(app.active, "Untitled.md");
    app.insert("First line");
    app.graph_mode(false);
    app.key(78, true, false, false);
    assert!(app.dialog.is_none() && app.mode == Mode::Note && app.focus == Focus::Editor);
    assert_eq!(app.active, "Untitled 2.md");
    app.insert("[[Untitled]]");
    assert!(app.flush());
    assert_eq!(
        fs::read_to_string(dir.join("Untitled.md")).unwrap(),
        "First line"
    );
    assert_eq!(
        fs::read_to_string(dir.join("Untitled 2.md")).unwrap(),
        "[[Untitled]]"
    );
    app.graph_mode(true);
    assert_eq!(app.graph.counts(), (2, 1));
    app.key(78, true, true, false);
    assert!(matches!(app.form, Form::New));
    drop(app);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn graph_links_are_scoped_persistent_and_undoable_from_the_source() {
    use crate::graph::GraphAction;
    let dir = std::env::temp_dir().join(format!(
        "stratanote-edges-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let mut ws = Workspace::default();
    ws.root = dir.canonicalize().unwrap().to_str().unwrap().to_owned();
    ws.vault = storage::Vault::pinned(&ws.root).unwrap();
    ws.change(
        [
            ("A.md".into(), Some("One".into())),
            ("B.md".into(), Some("Two".into())),
            ("Folder/B.md".into(), Some("Three".into())),
            ("Fence.md".into(), Some("~~~\ncode".into())),
        ]
        .into(),
    )
    .unwrap();
    let mut a = App::default();
    a.reset(ws);
    a.open("Folder/B.md");
    a.graph_mode(false);
    for _ in 0..2 {
        a.graph_action(GraphAction::Link("A.md".into(), "B.md".into()));
    }
    assert!(a.mode == Mode::Graph && a.dialog.is_none());
    assert_eq!(a.active, "Folder/B.md");
    assert_eq!(a.graph.counts(), (4, 1));
    assert!(a.flush());
    assert_eq!(
        fs::read_to_string(dir.join("A.md")).unwrap(),
        "One\n\n[[/B.md]]"
    );
    assert_eq!(a.ws.index.backlinks("B.md"), ["A.md"]);
    a.graph_action(GraphAction::Link("Fence.md".into(), "B.md".into()));
    assert!(a.dialog.is_some());
    a.dismiss();
    a.open("A.md");
    a.key(90, true, false, false);
    assert!(a.flush());
    assert_eq!(fs::read_to_string(dir.join("A.md")).unwrap(), "One");
    a.graph_mode(false);
    a.graph_action(GraphAction::New);
    assert!(a.mode == Mode::Split && a.focus == Focus::Editor);
    a.insert("Fresh");
    assert!(a.flush());
    assert_eq!(
        fs::read_to_string(dir.join("Untitled.md")).unwrap(),
        "Fresh"
    );
    drop(a);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn graph_creation_rechecks_permissions_and_routes_shared_notes_only_to_the_owner_worker() {
    let mut a = notes();
    a.graph_mode(false);
    let attempt = |app: &mut App, name: &str| {
        app.show(
            Form::GraphNote(350., 320.),
            "Graph",
            vec![
                Item::Input("path".into(), "Name".into(), name.into(), false),
                Item::Primary("create".into(), "Add".into()),
            ],
        );
        app.submit("create");
        assert!(!app.dialog.as_ref().unwrap().error.is_empty());
        assert_eq!(app.ws.paths.len(), 4);
        assert!(app.mode == Mode::Graph);
    };
    attempt(&mut a, "Read only");
    a.ws.readonly = false;
    attempt(&mut a, "Editor");
    a.ws.owner = true;
    attempt(&mut a, "Hill");
    attempt(&mut a, "Unsafe#name");
    // A missing service must not create a local substitute.
    attempt(&mut a, "Offline");
}

#[test]
fn readonly_graph_and_link_picker_cannot_edit() {
    let mut a = notes();
    a.action("link", "");
    assert!(a.dialog.is_none());
    a.graph_action(crate::graph::GraphAction::Link(
        "Hill.md".into(),
        "B/Track.md".into(),
    ));
    assert!(a.dialog.is_some());
    assert!(a.pending.is_empty());
    assert!(a.ws.index.backlinks("B/Track.md").is_empty());
}

#[test]
fn a_friend_cannot_create_outside_their_shared_notes() {
    let mut app = notes();
    for readonly in [true, false] {
        app.ws.readonly = readonly;
        assert!(!app.can_create());
        app.key(78, true, false, false);
        assert!(app.dialog.is_none() && app.ws.shared);
        assert_eq!(app.count(), 4);
    }
    app.ws.owner = true;
    assert!(app.can_create());
}

#[test]
fn inaccessible_notes_stay_out_of_graph_and_choices_require_selection() {
    let mut a = notes();
    a.graph_mode(true);
    // Both directions of the Hill link share one visible line.
    assert_eq!(a.graph.counts(), (4, 1));
    assert_eq!(a.ws.index.backlinks("Hill.md"), ["Field notes.md"]);
    a.action("follow", "Track");
    assert_eq!(a.active, "Field notes.md");
    assert!(matches!(a.form, Form::Switch(_)));
    a.insert("B/");
    a.key(13, false, false, false);
    assert_eq!(a.active, "B/Track.md");
    a.action("follow", "Private");
    assert!(a.dialog.is_some());
    assert_eq!(a.count(), 4);
}
#[test]
fn graph_has_no_timer_when_hidden_or_at_rest() {
    let mut a = notes();
    assert_eq!(a.interval(), None);
    a.graph_mode(false);
    assert!(a.interval().is_some());
    a.hidden = true;
    assert_eq!(a.interval(), None);
    a.hidden = false;
    a.graph_mode(false);
    assert_eq!(a.interval(), None);
    a.graph_mode(true);
    for _ in 0..100 {
        a.tick();
    }
    assert_eq!(a.interval(), None);
    assert!(!a.graph.moving());
}
#[test]
fn editor_input_cannot_leak_across_readonly_and_graph_views() {
    let mut a = notes();
    let target = a.active.clone();
    let initial = a.ws.index.notes[&target].clone();
    for graph in [false, true] {
        if graph {
            a.graph_mode(false);
            a.ws.readonly = false;
        }
        a.key(69, true, false, false);
        a.key(65, true, false, false);
        a.key(8, false, false, false);
        a.insert("do not change");
        assert!(a.pending.is_empty());
        assert_eq!(a.editors[&target].text(), initial);
    }
}
#[test]
fn opening_a_node_preserves_split_and_exits_a_full_graph() {
    let mut a = notes();
    a.graph_mode(true);
    a.node("Hill.md".into());
    assert!(a.mode == Mode::Split);
    a.graph_mode(false);
    a.node("Field notes.md".into());
    assert!(a.mode == Mode::Note);
    assert_eq!(a.tabs, ["Field notes.md", "Hill.md"]);
    a.close_tab("Field notes.md");
    assert_eq!(a.active, "Hill.md");
}

#[test]
fn focused_caret_sleeps_visible_then_restarts_without_delaying_work() {
    let mut a = notes();
    a.ws.readonly = false;
    a.focus_window(true);
    for remaining in (0..10).rev() {
        assert_eq!(a.interval(), Some(500));
        a.blink = Some(Instant::now() - Duration::from_millis(510));
        assert!(a.tick());
        assert_eq!(a.blink_steps, remaining);
        assert_eq!(a.caret_on, remaining % 2 == 0);
    }
    assert_eq!(a.interval(), None);
    assert!(!a.tick());
    assert!(a.caret_on);
    a.save_due = Some(Instant::now() + Duration::from_millis(300));
    assert_eq!(a.interval(), Some(45));
    a.save_due = None;
    a.key(39, false, false, false);
    assert_eq!(a.interval(), Some(500));
    assert!(a.caret_on);
    a.graph_mode(true);
    a.focus = Focus::Graph;
    for _ in 0..100 {
        a.tick();
    }
    assert_eq!(a.interval(), None);
    a.focus_window(false);
    assert_eq!(a.interval(), None);
}

#[test]
fn reopening_graph_reads_changes_made_while_hidden() {
    let mut a = notes();
    a.graph_mode(true);
    assert_eq!(a.graph.counts(), (4, 1));
    a.graph_mode(true);
    a.ws.index.set("B/Track.md", "[[Hill]]");
    a.refresh_graph();
    a.graph_mode(true);
    assert_eq!(a.graph.counts(), (4, 2));
    a.reset(notes().ws);
    a.graph_mode(true);
    assert_eq!(a.graph.counts(), (4, 1));
}
