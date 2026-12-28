use super::*;

fn loaded(text: &str) -> Editor {
    let mut e = Editor::default();
    e.load(text);
    e
}

#[test]
fn linking_another_note_appends_a_paragraph_and_restores_selection_on_undo() {
    for (text, expected) in [
        ("", "[[A]]"),
        ("title", "title\n\n[[A]]"),
        ("title\n", "title\n\n[[A]]"),
        ("title\n\n", "title\n\n[[A]]"),
    ] {
        let mut e = loaded(text);
        e.key(65, true, false, false);
        assert_eq!(e.selected_for_link(), text);
        assert_eq!(e.append_link("[[A]]"), Action::Changed);
        assert_eq!(e.text(), expected);
        assert_eq!(e.selection.cursor, expected.len());
        e.history(false);
        assert_eq!(e.selected_for_link(), text);
    }
}

#[test]
fn inline_photos_are_undoable_atomic_blocks_in_a_shared_note() {
    let mut e = loaded("before\r\nafter");
    e.move_to(6, false);
    let bitmap = image::DynamicImage::new_rgb8(60, 35);
    assert_eq!(
        e.insert_bitmap("", "Shared.md", bitmap).unwrap(),
        Action::Changed
    );
    assert_eq!(e.line(0), "before");
    assert!(e.line(1).starts_with("![Photo](data:image/png;base64,"));
    assert_eq!(e.line(2), "after");
    assert_eq!(e.index(e.selection.cursor), 2);
    let text = e.text();
    e.history(false);
    assert_eq!(e.text(), "before\r\nafter");
    e.history(true);
    assert_eq!(e.text(), text);
    e.key(37, false, false, false);
    e.key(37, false, true, false);
    assert_eq!(e.selected_for_link(), e.line(1));
    e.key(46, false, false, false);
    assert_eq!(e.text(), "before\r\n\r\nafter");
    e.history(false);
    assert_eq!(e.text(), text);
    let mut code = loaded("\x60\x60\x60\n\n\x60\x60\x60");
    code.move_to(4, false);
    assert!(code
        .insert_bitmap("", "Code.md", image::DynamicImage::new_rgb8(2, 2))
        .is_err());
}

#[test]
fn undo_redo_and_fresh_input_after_undo() {
    let mut e = loaded("ready\n");
    for ch in ["a", "é", "木"] {
        assert_eq!(e.insert(ch), Action::Changed);
        // Grouping is time-based. Keep this test independent of host load.
        e.group = Some(Instant::now());
    }
    assert_eq!(e.undo.len(), 1);
    e.key(90, true, false, false);
    assert_eq!(e.text(), "ready\n");
    e.key(90, true, true, false);
    assert_eq!(e.text(), "aé木ready\n");
    e.key(8, false, false, false);
    e.key(8, false, false, false);
    assert_eq!(e.text(), "aready\n");
    e.key(90, true, false, false);
    assert_eq!(e.text(), "aé木ready\n");
    assert_eq!(e.insert("!"), Action::Changed);
    assert_eq!(e.key(89, true, false, false), Action::None);
    assert_eq!(e.text(), "aé木!ready\n")
}

#[test]
fn clipboard_and_read_only() {
    let mut e = loaded("one\r\ntwo\r\n");
    e.key(65, true, false, false);
    for key in [8, 9, 13, 46] {
        assert_eq!(e.key(key, false, false, true), Action::None)
    }
    for key in [66, 73, 86, 89, 90] {
        assert_eq!(e.key(key, true, false, true), Action::None)
    }
    let text = "one\r\ntwo\r\n";
    assert_eq!(e.key(88, true, false, true), Action::Copy(text.into()));
    assert_eq!(e.text(), text);
    assert_eq!(e.key(88, true, false, false), Action::Cut(text.into()));
    assert_eq!(e.text(), "");
    assert_eq!(e.key(86, true, false, false), Action::Paste);
    e.insert("a\nb\r\nc\rd");
    assert_eq!(e.text(), "a\r\nb\r\nc\r\nd");
    e.history(false);
    e.history(false);
    assert_eq!(e.text(), text);
    assert_eq!(e.selection.range(), 0..e.doc.len());
}

#[test]
fn unicode_and_format_shortcuts() {
    let s = "a👩‍💻e\u{301}";
    let mut e = loaded(s);
    e.key(35, true, false, false);
    e.key(37, false, true, false);
    assert_eq!(&e.doc[e.selection.range()], "e\u{301}");
    e.key(8, false, false, false);
    assert_eq!(e.text(), "a👩‍💻");
    e.key(8, false, false, false);
    assert_eq!(e.text(), "a");
    e.history(false);
    e.history(false);
    e.key(65, true, false, false);
    for (vk, delim) in [(66, "**"), (73, "*")] {
        assert_eq!(e.key(vk, true, false, false), Action::Changed);
        assert_eq!(e.text(), format!("{delim}{s}{delim}"));
        assert_eq!(&e.doc[e.selection.range()], s);
        assert_eq!(e.key(vk, true, false, false), Action::Changed);
        assert_eq!(e.text(), s);
    }
}

#[test]
fn task_and_numbered_list_continuation() {
    let mut e = loaded("- [ ] Write");
    assert_eq!(e.toggle_task(2), Action::Changed);
    assert_eq!(e.text(), "- [x] Write");
    e.key(35, true, false, false);
    e.key(13, false, false, false);
    assert_eq!(e.text(), "- [x] Write\n- [ ] ");
    e.key(13, false, false, false);
    assert_eq!(e.text(), "- [x] Write\n");
    e.insert("19. Go");
    e.key(13, false, false, false);
    assert_eq!(e.text(), "- [x] Write\n19. Go\n20. ");
}

#[test]
fn completion_preserves_alias_and_disambiguates_paths() {
    let paths = [
        "Target.md".into(),
        "Place/Target.md".into(),
        "Else.md".into(),
    ];
    for suffix in ["", "]", "]]", "|Alias]]", "#Heading|Alias]]"] {
        let mut e = loaded(&format!("α [[Tar{suffix}"));
        e.move_to("α [[Tar".len(), false);
        let from = e.completion().unwrap();
        e.menu
            .prepare(from, &e.doc[from..e.selection.cursor], &paths);
        assert_eq!(e.menu.options, ["Place/Target", "/Target"]);
        assert_eq!(e.key(40, false, false, false), Action::None);
        assert_eq!(e.key(9, false, false, false), Action::Changed);
        let tail = if suffix.starts_with(['#', '|']) {
            suffix
        } else {
            "]]"
        };
        assert_eq!(e.text(), format!("α [[/Target{tail}"));
        let target = if suffix.starts_with('#') {
            "/Target#Heading"
        } else {
            "/Target"
        };
        assert_eq!(e.key(13, true, false, false), Action::Follow(target.into()));
        e.history(false);
        assert_eq!(e.text(), format!("α [[Tar{suffix}"));
    }
}

#[test]
fn literal_markdown_extension_in_a_name() {
    let mut e = loaded("[[");
    e.move_to(2, false);
    e.menu.prepare(2, "", &["Title.md.md".into()]);
    assert_eq!(e.key(13, false, false, false), Action::Changed);
    assert_eq!(e.text(), "[[Title.md.md]]");
}

#[test]
fn ignored_ranges_are_not_clickable_or_completable() {
    for doc in [
        "---\nname: [[A]]\n---",
        "```rust\n[[A]]\n```",
        "~~~\n[[A]]\n~~~",
        "<!--\n[[A]]\n-->",
        "<div>\n[[A]]\n</div>",
        "<PRE>\n[[A]]\n</PRE>",
        "    [[A]]",
        "`[[A]]`",
        "\\[[A]]",
    ] {
        let mut e = loaded(doc);
        e.move_to(doc.find('A').unwrap() + 1, false);
        assert_eq!(e.completion(), None, "{doc}");
        assert_eq!(e.link(), Action::None, "{doc}");
    }
}

#[test]
fn preview_source_and_active_line_keep_original_offsets() {
    use markdown::*;
    let s = "# **Bold** `code` [[Folder/Z|α]]";
    let visible = |m: &Markup| {
        m.runs
            .iter()
            .map(|(r, _)| &s[r.clone()])
            .collect::<String>()
    };
    let m = parse(s, Flow::Prose, false, false);
    assert_eq!(m.heading, 1);
    assert_eq!(visible(&m), "Bold code α");
    assert_eq!(&s[m.wiki[0].target.clone()], "Folder/Z");
    assert!(m
        .runs
        .iter()
        .any(|(r, k)| k.has(WIKI) && &s[r.clone()] == "α"));
    assert!(m
        .runs
        .iter()
        .any(|(r, k)| k.has(STRONG) && &s[r.clone()] == "Bold"));
    assert_eq!(visible(&parse(s, Flow::Prose, true, false)), s);
    assert_eq!(visible(&parse(s, Flow::Prose, false, true)), s);
    let marker = parse("- [x] done", Flow::Prose, false, false);
    assert!(marker.runs.iter().any(|(r, k)| k.has(TASK) && *r == (2..5)));
}

#[test]
fn incremental_line_and_flow_index_matches_a_full_rebuild_after_each_edit() {
    let initial = "---\ntitle: α\n---\n\n# A\n```markdown\n[[A]]\n```\n";
    let mut e = loaded(initial);
    let mut state = 6_321_135u32;
    let mut choose = |len: usize| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state as usize % len
    };
    let fragments = [
        "\n",
        "α",
        "```\n",
        "-->\n",
        "x\r\n---\r\n",
        "<!--",
        "~~~",
        "⛵",
        "",
        "a\nb\nc\n",
        "[[A|B]]",
    ];
    for step in 0..1024 {
        let a = e.doc.floor_char_boundary(choose(e.doc.len() + 1));
        let b = if step % 3 == 0 {
            e.doc.floor_char_boundary(choose(e.doc.len() + 1))
        } else {
            a
        };
        e.move_to(a, false);
        e.move_to(b, true);
        let before = e.doc.clone();
        let input = fragments[choose(fragments.len())];
        let mut want = before.clone();
        want.replace_range(e.selection.range(), &normalize(input));
        if e.insert(input) == Action::Changed && step % 4 == 0 {
            e.history(false);
            assert_eq!(e.doc, before);
            e.history(true);
        }
        assert_eq!(e.doc, want);
        let full = loaded(&want);
        let index = |editor: &Editor| {
            editor
                .lines
                .iter()
                .map(|l| (l.start, l.flow))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            index(&e),
            index(&full),
            "step {step} after {before:?} -> {want:?}"
        );
    }
}

#[test]
fn code_sample_of_html_and_closed_html_do_not_mask_following_links() {
    for doc in [
        "`<!--`\n[[A]]",
        "<pre>\ncode\n</pre>\n[[A]]",
        "<div>\ntext\n</div>\n\n[[A]]",
        "<!-- hidden -->\n[[A]]",
    ] {
        let mut e = loaded(doc);
        e.move_to(doc.find('A').unwrap() + 1, false);
        assert_eq!(e.link(), Action::Follow("A".into()), "{doc}");
    }
}

#[test]
fn block_shortcuts_preserve_selection_and_undo() {
    let mut e = loaded("α\nβ\nγ");
    e.move_to("α\nβ\n".len(), true);
    assert_eq!(e.key(221, true, false, false), Action::Changed);
    assert_eq!(e.text(), "  α\n  β\nγ");
    assert_eq!(&e.doc[e.selection.range()], "α\n  β\n");
    assert_eq!(e.key(9, false, true, false), Action::Changed);
    assert_eq!(e.text(), "α\nβ\nγ");
    assert_eq!(&e.doc[e.selection.range()], "α\nβ\n");
    e.key(75, true, true, false);
    assert_eq!(e.text(), "γ");
    e.history(false);
    assert_eq!(e.text(), "α\nβ\nγ");
    e.key(191, true, false, false);
    assert_eq!(e.text(), "<!-- α\nβ\n -->γ");
    e.key(191, true, false, false);
    assert_eq!(e.text(), "α\nβ\nγ");
    e.key(13, true, false, false);
    assert_eq!(e.text(), "α\nβ\nγ\n");
}
