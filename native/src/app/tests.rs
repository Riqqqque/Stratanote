use super::*;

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
