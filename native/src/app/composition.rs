use super::*;
use crate::graph::GraphAction;

impl App {
    fn link_text(&self, source: &str, target: &str, label: &str) -> Result<String> {
        if self.ws.partial || self.ws.readonly {
            return Err("Choose a writable notebook and wait for indexing.".into());
        }
        self.ws.index.wiki_link(source, target, label)
    }
    pub(super) fn insert_link(&mut self, source: &str, target: &str) -> Result<()> {
        let label = self
            .editors
            .get(source)
            .ok_or("Reopen the source note.")?
            .selected_for_link();
        let link = self.link_text(source, target, label)?;
        self.dismiss();
        self.focus = Focus::Editor;
        self.insert(&link);
        Ok(())
    }
    fn connect(&mut self, source: &str, target: &str) -> Result<()> {
        let link = self.link_text(source, target, "")?;
        if self.ws.index.backlinks(target).iter().any(|p| p == source) {
            return Ok(());
        }
        let before = &self.ws.index.notes[source];
        if !links::can_append_link(source, before, &link) {
            return Err(
                "Finish the open Markdown block in the first note before adding a link.".into(),
            );
        }
        let editor = self.editors.entry(source.into()).or_default();
        editor.load(before);
        editor.append_link(&link);
        self.changed_note(source)?;
        Ok(())
    }
    pub(super) fn graph_action(&mut self, action: GraphAction) {
        match action {
            GraphAction::Open(p) => self.node(p),
            GraphAction::New => {
                let full = self.mode == Mode::Graph;
                self.action("new", "");
                if full
                    && self.mode == Mode::Note
                    && self.dialog.is_none()
                    && !self.active.is_empty()
                {
                    self.graph_mode(true);
                }
            }
            GraphAction::Link(a, b) => {
                if let Err(e) = self.connect(&a, &b) {
                    self.error(e)
                }
            }
        }
    }
    pub fn drop_photos(&mut self, paths: Result<Vec<std::path::PathBuf>>, x: f32, y: f32) {
        if self.dialog.is_some() || self.settings || self.menu.is_some() {
            return;
        }
        if let Err(err) = self.import_drop(paths, x, y) {
            self.error(err)
        }
    }
    fn import_drop(
        &mut self,
        paths: Result<Vec<std::path::PathBuf>>,
        x: f32,
        y: f32,
    ) -> Result<()> {
        if self.ws.readonly {
            return Err("This note is read only.".into());
        }
        if self.mode == Mode::Graph || !self.layout.editor.contains(x, y) || self.active.is_empty()
        {
            return Err("Drop photos onto the open note where you want them to appear.".into());
        }
        let paths = paths?;
        if paths.is_empty() || paths.len() > 16 {
            return Err("Drop up to 16 photos at once.".into());
        }
        for path in &paths {
            let meta = fs::symlink_metadata(path).map_err(|_| "Could not read a dropped photo.")?;
            if !meta.is_file() || storage::reparse(&meta) || !path.is_absolute() {
                return Err(
                    "Drag photo files into the note. Folders and shortcuts cannot be added.".into(),
                );
            }
        }
        let root = if self.ws.shared || crate::sync::enabled(&self.ws.root) {
            ""
        } else {
            &self.ws.root
        };
        let editor = self
            .editors
            .get_mut(&self.active)
            .ok_or("Open a note to add photos.")?;
        let action = editor.drop_photos(root, &self.active, &paths, x, y)?;
        self.focus = Focus::Editor;
        self.graph.blur();
        self.reset_caret();
        self.editor_action(action);
        Ok(())
    }
    pub(super) fn photo(&mut self, paste: bool) -> Result<()> {
        if self.ws.readonly || self.active.is_empty() || self.mode == Mode::Graph {
            return Ok(());
        }
        let root = if self.ws.shared || crate::sync::enabled(&self.ws.root) {
            ""
        } else {
            &self.ws.root
        };
        let note = &self.active;
        let editor = self
            .editors
            .get_mut(note)
            .ok_or("Open a note to add a photo.")?;
        let action = if paste {
            let Some(image) = platform::clipboard_bitmap()? else {
                return Ok(());
            };
            editor.insert_bitmap(root, note, image)?
        } else {
            let Some(path) = rfd::FileDialog::new()
                .set_title("Insert photo")
                .add_filter("Photos", &["jpg", "jpeg", "png", "bmp", "webp"])
                .pick_file()
            else {
                return Ok(());
            };
            editor.insert_photo_file(root, note, &path)?
        };
        self.focus = Focus::Editor;
        self.editor_action(action);
        Ok(())
    }
}
