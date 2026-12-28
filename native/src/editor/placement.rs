//! Images occupy complete Markdown lines. A drag only becomes one undoable
//! edit on release. The original text stays in place while previewing.
use super::*;
use std::{path::PathBuf, sync::Arc};

pub(super) struct PhotoDrag {
    line: usize,
    image: Arc<photos::Preview>,
    start: (f32, f32),
    grab: (f32, f32),
    pointer: (f32, f32),
    moved: bool,
}

impl PhotoDrag {
    pub(super) fn motion(&mut self, x: f32, y: f32) {
        self.pointer = (x, y);
        self.moved |= (x - self.start.0).hypot(y - self.start.1) >= 4.;
    }
    fn position(&self, editor: &Editor) -> (Rect, f32) {
        let (w, h) = self.image.fit(editor.column);
        let free = (editor.column - w).max(0.);
        let left = (self.pointer.0 - self.grab.0 - editor.column_left).clamp(0., free);
        let fraction = if free > 1. {
            left / free
        } else {
            photos::offset(editor.line(self.line))
        };
        (
            Rect::new(
                editor.column_left + left,
                self.pointer.1 - self.grab.1,
                w,
                h,
            ),
            fraction,
        )
    }
}

struct Place {
    slot: usize,
    y: f32,
    padding: usize,
}

impl Editor {
    pub(super) fn photo_at(&self, x: f32, y: f32) -> Option<PhotoDrag> {
        let row = self.nearest(y)?;
        let image = self.lines[row.line].layout.as_ref()?.photo.as_ref()?;
        let (w, h) = image.fit(self.column);
        let bounds = Rect::new(row.rect.x, row.rect.y + (row.rect.h - h) * 0.5, w, h);
        bounds.contains(x, y).then(|| PhotoDrag {
            line: row.line,
            image: image.clone(),
            start: (x, y),
            pointer: (x, y),
            grab: (x - bounds.x, y - bounds.y),
            moved: false,
        })
    }

    pub fn photo_dragging(&self) -> bool {
        self.photo_drag.as_ref().is_some_and(|d| d.moved)
    }

    pub fn auto_scroll_photo(&mut self) -> bool {
        let Some(drag) = self.photo_drag.as_ref().filter(|d| d.moved) else {
            return false;
        };
        let (x, y) = drag.pointer;
        if self.pane.h <= 48. || !self.pane.contains(x, y) {
            return false;
        }
        let dy = y - y.clamp(self.pane.y + 24., self.pane.y + self.pane.h - 24.);
        let old = self.scroll;
        self.scroll(dy * 0.65);
        self.scroll != old
    }

    // Snap before/after the logical line so a drop cannot cut a link,
    // an image payload, or a grapheme in two. Never split a code fence.
    fn place(&self, x: f32, y: f32, drag: Option<&PhotoDrag>) -> Option<Place> {
        if self.pane.h <= 4. || !self.pane.contains(x, y) || self.readonly {
            return None;
        }
        let row = self.nearest(y)?;
        let line = row.line;
        let height = self.lines[line].height.max(row.rect.h);
        let top = row.rect.y - row.row as f32 * row.rect.h;
        let bottom = top + height;
        let last = line + 1 == self.lines.len();
        let final_blank = last && self.line(line).is_empty();
        // An image at the end of a note may be taller than the drag.
        // Let it travel through the empty page even while the mouse is
        // still over the original bitmap. Existing blank lines stay intact.
        if let Some(d) = drag.filter(|d| d.line == line) {
            let (_, image_h) = d.image.fit(self.column);
            let dy = y - d.grab.1 - top - (height - image_h) * 0.5;
            let steps = (dy / 10.4).round().clamp(-256., 256.) as isize;
            if steps < 0 {
                let blanks = (0..line)
                    .rev()
                    .take(steps.unsigned_abs())
                    .take_while(|i| self.line(*i).is_empty())
                    .count();
                return Some(Place {
                    slot: line - blanks,
                    y: top - blanks as f32 * 10.4,
                    padding: 0,
                });
            }
            let padding =
                if last || (line + 2 == self.lines.len() && self.line(line + 1).is_empty()) {
                    steps as usize
                } else {
                    0
                };
            return Some(Place {
                slot: line,
                y: top + padding as f32 * 10.4,
                padding,
            });
        }
        let after = !final_blank && y >= top + height * 0.5;
        let slot = line + usize::from(after);
        let flow = if slot < self.lines.len() {
            self.lines[slot].flow
        } else {
            self.lines[line].flow.next(self.line(line), line == 0)
        };
        if flow != Flow::Prose {
            return None;
        }
        let mut edge = if after { bottom } else { top };
        let mut padding = 0;
        if last && y > bottom {
            let step = if self.source { 21. } else { 10.4 };
            let gap = if let Some(d) = drag {
                let (_, image_h) = d.image.fit(self.column);
                let h = self.lines[d.line].height;
                edge -= h;
                y - d.grab.1 - edge - (h - image_h) * 0.5
            } else {
                y - edge
            };
            padding = (gap / step).round().clamp(0., 256.) as usize;
            edge += padding as f32 * step;
        }
        Some(Place {
            slot,
            y: edge,
            padding,
        })
    }

    pub(super) fn paint_photo_drag(&self, c: &Canvas, t: Theme) {
        let Some(d) = self.photo_drag.as_ref().filter(|d| d.moved) else {
            return;
        };
        let Some(place) = self.place(d.pointer.0, d.pointer.1, Some(d)) else {
            return;
        };
        let (ghost, _) = d.position(self);
        c.round(ghost, 3., t.panel);
        d.image.paint(c, ghost);
        c.overlay(ghost, t.panel, 0.19);
        c.border(ghost, 3., t.accent, 2.);
        let y = place
            .y
            .clamp(self.pane.y + 2., self.pane.y + self.pane.h - 2.);
        c.line(
            self.column_left,
            y,
            self.column_left + self.column,
            y,
            t.accent,
            2.,
        );
        c.circle(self.column_left, y, 3., t.accent);
    }

    pub fn up(&mut self, x: f32, y: f32, readonly: bool) -> Action {
        let drag = self.photo_drag.take();
        self.cancel_drag();
        let Some(mut drag) = drag else {
            return Action::None;
        };
        if readonly || self.readonly || self.source || !self.pane.contains(x, y) {
            return Action::None;
        }
        drag.motion(x, y);
        let Some(range) = self.photo_range(drag.line) else {
            return Action::None;
        };
        if !drag.moved {
            self.move_to(range.start, false);
            self.move_to(range.end, true);
            return Action::None;
        }
        let Some(place) = self.place(x, y, Some(&drag)) else {
            return Action::None;
        };
        let (_, fraction) = drag.position(self);
        self.move_photo(drag.line, place, fraction)
    }

    fn move_photo(&mut self, source: usize, place: Place, fraction: f32) -> Action {
        let original = self.lines[source].start..self.line_end(source);
        let line = photos::positioned(self.line(source), fraction);
        let mut block = "\n".repeat(place.padding);
        block.push_str(&line);
        // Replace exactly the interval crossed by the image, retaining the
        // separators between all intervening lines, including empty lines.
        let (range, input, caret) = if place.slot < source {
            let start = self.lines[place.slot].start;
            let caret = start + block.len();
            block.push('\n');
            block.push_str(&self.doc[start..original.start - 1]);
            (start..original.end, block, caret)
        } else if place.slot > source + 1 {
            let end = self.line_end(place.slot - 1);
            let input = format!("{}\n{block}", &self.doc[original.end + 1..end]);
            let caret = original.start + input.len();
            (original.start..end, input, caret)
        } else {
            let caret = original.start + block.len();
            (original, block, caret)
        };
        self.replace(range, &input, Selection::at(caret), Operation::Separate)
    }

    pub fn drop_photos(
        &mut self,
        root: &str,
        note: &str,
        paths: &[PathBuf],
        x: f32,
        y: f32,
    ) -> Result<Action, String> {
        if paths.is_empty() {
            return Ok(Action::None);
        }
        self.cancel_drag();
        let place = self
            .place(x, y, None)
            .ok_or("Drop photos on a writable paragraph outside code or properties.")?;
        let lines = photos::import_drop(root, note, paths, self.column, x - self.column_left)?;
        let mut insertion = "\n".repeat(place.padding);
        let pos = if place.slot < self.lines.len() {
            self.lines[place.slot].start
        } else {
            insertion.push('\n');
            self.doc.len()
        };
        insertion.push_str(&lines);
        insertion.push('\n');
        let caret = pos + insertion.len();
        Ok(self.replace(
            pos..pos,
            &insertion,
            Selection::at(caret),
            Operation::Separate,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Editor {
        let mut e = Editor::default();
        e.load(text);
        e.pane = Rect::new(0., 0., 800., 600.);
        e.column = 700.;
        e.column_left = 50.;
        for (i, line) in e.lines.iter_mut().enumerate() {
            line.height = 24.;
            e.rows.push(ScreenRow {
                line: i,
                row: 0,
                rect: Rect::new(50., 20. + 24. * i as f32, 700., 24.),
            });
        }
        e
    }

    fn sample() -> String {
        photos::markdown("", "Example.md", image::DynamicImage::new_rgba8(100, 48)).unwrap()
    }

    #[test]
    fn photo_reorders_across_blank_lines_in_both_directions_without_touching_prose() {
        let image = sample();
        let original = format!("α\r\n\r\n{image}\r\n[[B|β]]\r\n🌲");
        for (slot, expected) in [
            (0, format!("{image}\r\nα\r\n\r\n[[B|β]]\r\n🌲")),
            (1, format!("α\r\n{image}\r\n\r\n[[B|β]]\r\n🌲")),
            (2, original.clone()),
            (3, original.clone()),
            (4, format!("α\r\n\r\n[[B|β]]\r\n{image}\r\n🌲")),
            (5, format!("α\r\n\r\n[[B|β]]\r\n🌲\r\n{image}")),
        ] {
            let mut e = rows(&original);
            e.move_photo(
                2,
                Place {
                    slot,
                    padding: 0,
                    y: 0.,
                },
                0.,
            );
            assert_eq!(e.text(), expected, "slot {slot}");
            assert_eq!(e.undo.len(), usize::from(original != expected));
            if original != expected {
                e.history(false);
                assert_eq!(e.text(), original);
                e.history(true);
                assert_eq!(e.text(), expected);
            }
        }
    }

    #[test]
    fn release_outside_cancel_and_permission_change_leave_the_photo_untouched() {
        let image = sample();
        let original = format!("{image}\nZ");
        let mut e = rows(&original);
        let d = PhotoDrag {
            line: 0,
            image: Arc::new(photos::Preview::load("", &image).unwrap()),
            start: (100., 34.),
            pointer: (100., 34.),
            grab: (50., 14.),
            moved: false,
        };
        for (x, y, readonly, cancel) in [
            (800., 70., false, false),
            (450., 24., true, false),
            (200., 30., false, true),
        ] {
            e.photo_drag = Some(PhotoDrag {
                image: d.image.clone(),
                ..d
            });
            e.drag(x, y);
            assert!(e.photo_dragging());
            if cancel {
                e.cancel_drag()
            }
            assert_eq!(e.up(x, y, readonly), Action::None);
            assert_eq!(e.text(), original);
            assert!(e.undo.is_empty());
        }
        e.photo_drag = Some(d);
        e.extent = 100.;
        e.drag(400., 596.);
        assert!(e.auto_scroll_photo());
        assert!(e.scroll > 0.);
        e.drag(400., 34.);
        assert_eq!(e.up(400., 34., false), Action::Changed);
        assert_eq!(photos::offset(e.line(0)), 0.5);
        assert_eq!(photos::positioned(e.line(0), 0.), image);
        assert!(!e.auto_scroll_photo());
        e.history(false);
        assert_eq!(e.text(), original);
    }

    #[test]
    fn multi_file_drop_is_one_edit_and_mixed_invalid_batch_does_not_write_assets() {
        let folder = std::env::temp_dir().join(format!(
            "stratanote-drop-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&folder).unwrap();
        let folder = std::fs::canonicalize(folder).unwrap();
        let a = folder.join("first.png");
        let b = folder.join("second.png");
        image::DynamicImage::new_rgb8(21, 19).save(&a).unwrap();
        std::fs::write(&b, b"bad").unwrap();
        let paths = vec![a, b];
        let mut e = rows("[[Old]]\nEnd");
        e.selection = Selection {
            anchor: 0,
            cursor: 7,
        };
        assert!(e
            .drop_photos(folder.to_str().unwrap(), "A.md", &paths, 400., 48.)
            .is_err());
        assert!(!folder.join("Attachments").exists());
        assert!(e.undo.is_empty());
        image::DynamicImage::new_rgb8(20, 24)
            .save(&paths[1])
            .unwrap();
        assert_eq!(
            e.drop_photos("", "A.md", &paths, 400., 48.).unwrap(),
            Action::Changed
        );
        assert_eq!(e.line(0), "[[Old]]");
        assert_eq!(e.line(3), "End");
        assert_eq!(photos::offset(e.line(1)), 0.5);
        assert_eq!(
            photos::Preview::load("", e.line(1)).unwrap().fit(100.),
            (21., 19.)
        );
        assert_eq!(
            photos::Preview::load("", e.line(2)).unwrap().fit(100.),
            (20., 24.)
        );
        assert_eq!(e.undo.len(), 1);
        e.history(false);
        assert_eq!(e.text(), "[[Old]]\nEnd");
        assert_eq!(e.selected_for_link(), "[[Old]]");
        for p in &paths {
            std::fs::remove_file(p).unwrap();
        }
        std::fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn drop_slots_protect_fences_and_frontmatter_and_allow_blank_space() {
        let mut e = rows("---\nkey: true\n---\n~~~\ncode\n~~~\n");
        for y in [21., 51., 71., 125., 145.] {
            assert!(e.place(100., y, None).is_none(), "{y}");
        }
        let p = e.place(100., 350., None).unwrap();
        assert_eq!(p.slot, 6);
        assert!(p.padding > 0 && p.padding <= 256);
        e.readonly = true;
        assert!(e.place(100., 350., None).is_none());
    }
}
