//! Per-project display preferences. Never write layout metadata into a note.
use super::{Graph, Point};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Default, Serialize, Deserialize, PartialEq)]
struct LayoutFile {
    pins: HashMap<String, [f64; 2]>,
    camera: Option<[f64; 3]>,
}

#[derive(Default)]
pub(super) struct Store {
    scope: String,
    data: Option<LayoutFile>,
    dirty: bool,
    due: Option<Instant>,
}

fn key(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

impl Store {
    fn path(&self) -> Result<PathBuf, String> {
        Ok(crate::storage::config_dir()?
            .join("graph-layouts")
            .join(format!("{}.json", self.scope)))
    }

    pub(super) fn load(&mut self) {
        if self.data.is_some() || self.scope.is_empty() {
            return;
        }
        let mut data: LayoutFile = self
            .path()
            .ok()
            .and_then(|p| fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        data.pins.retain(|_, p| p.iter().all(|v| v.abs() < 1e12));
        data.camera = data
            .camera
            .filter(|[x, y, z]| x.abs() < 1e12 && y.abs() < 1e12 && *z > 1e-12 && *z <= 6.);
        self.data = Some(data);
    }

    pub(super) fn point(&self, path: &str) -> Option<Point> {
        let data = self.data.as_ref()?;
        if data.pins.is_empty() {
            return None;
        }
        let &[x, y] = data.pins.get(&key(path))?;
        Some(Point {
            x,
            y,
            pinned: true,
            ..Default::default()
        })
    }

    fn changed(&mut self) {
        self.dirty = true;
        self.due = Some(Instant::now() + Duration::from_millis(250));
    }
}

impl Graph {
    pub(crate) fn stored_layout<'a>(
        &mut self,
        paths: impl Iterator<Item = &'a String>,
    ) -> (HashMap<&'a str, [f64; 2]>, Option<[f64; 3]>) {
        self.saved.load();
        let pins = paths
            .filter_map(|p| self.saved.point(p).map(|pt| (p.as_str(), [pt.x, pt.y])))
            .collect();
        (pins, self.saved.data.as_ref().and_then(|d| d.camera))
    }
    pub(crate) fn change_layout(
        &mut self,
        path: &str,
        point: Option<(f64, f64)>,
        zoom: Option<f64>,
    ) -> Result<(), String> {
        self.saved.load();
        let d = self.saved.data.as_mut().ok_or("Missing layout scope.")?;
        if path.is_empty() {
            d.camera = point.zip(zoom).map(|((x, y), z)| [x, y, z]);
        } else if let Some((x, y)) = point {
            d.pins.insert(key(path), [x, y]);
        } else {
            d.pins.remove(&key(path));
        }
        self.saved.changed();
        self.save_layout()
    }
    // Refresh external pins on F5/refocus, without polling the filesystem.
    pub(crate) fn reload_layout(&mut self) {
        if self.saved.dirty || self.saved.data.is_none() {
            return;
        }
        let old = self.saved.data.take();
        self.saved.load();
        if self.saved.data == old {
            return;
        }
        self.hidden.clear();
        self.nodes.clear();
        self.layout.points.clear();
        self.rebuild(true);
    }
    pub fn set_scope(&mut self, scope: &str) {
        self.saved = Store {
            scope: key(scope),
            ..Default::default()
        };
    }
    pub fn matches_scope(&self, scope: &str) -> bool {
        self.saved.scope == key(scope)
    }

    pub(super) fn restore_camera(&mut self) {
        if !self.local && self.filter.text.is_empty() {
            if let Some([x, y, zoom]) = self.saved.data.as_ref().and_then(|d| d.camera) {
                self.view.cx = x;
                self.view.cy = y;
                self.view.zoom = zoom;
                self.view.fitting = false;
            }
        }
    }

    pub(super) fn clear_camera(&mut self) {
        if !self.local
            && self.filter.text.is_empty()
            && self
                .saved
                .data
                .as_mut()
                .is_some_and(|d| d.camera.take().is_some())
        {
            self.saved.changed();
        }
    }

    pub(super) fn remember_view(&mut self, index: Option<usize>) {
        self.saved.load();
        let Some(data) = &mut self.saved.data else {
            return;
        };
        if let Some(i) = index {
            let p = self.layout.points[i];
            data.pins.insert(key(&self.nodes[i].path), [p.x, p.y]);
        }
        if !self.local && self.filter.text.is_empty() {
            data.camera = Some([self.view.cx, self.view.cy, self.view.zoom]);
        } else if index.is_none() {
            return;
        }
        self.saved.changed();
    }

    pub fn rename_pin(&mut self, from: &str, to: Option<&str>) {
        self.saved.load();
        let Some(data) = &mut self.saved.data else {
            return;
        };
        if let Some(point) = data.pins.remove(&key(from)) {
            if let Some(to) = to {
                data.pins.insert(key(to), point);
            }
            self.saved.changed();
        }
        if let Some(i) = self.nodes.iter().position(|n| n.path == from) {
            if let Some(to) = to {
                self.nodes[i].path = to.to_owned();
            } else {
                self.layout.points[i].pinned = false;
            }
        }
        if let Some(p) = self.hidden.remove(from) {
            if let Some(to) = to {
                self.hidden.insert(to.to_owned(), p);
            }
        }
    }

    pub fn save_pending(&self) -> bool {
        self.saved.due.is_some()
    }
    pub fn save_ready(&self) -> bool {
        self.saved.due.is_some_and(|t| Instant::now() >= t)
    }

    pub fn save_layout(&mut self) -> Result<(), String> {
        self.saved.due = None;
        if !self.saved.dirty {
            return Ok(());
        }
        let path = self.saved.path()?;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec(&self.saved.data).map_err(|e| e.to_string())?;
        fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| fs::write(&temp, bytes))
            .and_then(|_| fs::rename(&temp, &path))
            .map_err(|e| format!("Could not save graph layout. {e}"))?;
        self.saved.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{draw::Rect, graph::Topology};

    fn open(scope: &str, note: &str) -> Graph {
        let mut graph = Graph::default();
        graph.set_scope(scope);
        graph.permissions(true, true);
        graph.view.area = Rect::new(270., 80., 1090., 715.);
        graph.update(
            Some(Topology {
                paths: vec![note.into(), "Other.md".into()],
                edges: vec![(0, 1)],
            }),
            note,
        );
        graph
    }

    fn unique_scope() -> String {
        format!(
            "layout-test-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        )
    }

    #[test]
    fn restart_keeps_exact_screen_positions_across_filters_and_rename() {
        let scope = unique_scope();
        let mut g = open(&scope, "Folder/Peak.md");
        let file = g.saved.path().unwrap();
        assert!(!file.exists());
        g.place("Folder/Peak.md", 480., 220.);
        g.wheel(440., 260., 120.);
        g.key(0x27, false, false);
        let expected = g.view.screen(&g.layout.points[0]);
        assert!(g.save_pending());
        g.save_layout().unwrap();
        assert!(!g.save_pending());
        assert!(!fs::read_to_string(&file).unwrap().contains("Peak"));
        let other = open(&unique_scope(), "Folder/Peak.md");
        assert!(!other.layout.points[0].pinned);
        assert!(!other.matches_scope(&scope));
        let mut restored = open(&scope, "Folder/Peak.md");
        for _ in 0..100 {
            restored.tick();
        }
        assert!(restored.layout.points[0].pinned);
        assert_eq!(restored.view.screen(&restored.layout.points[0]), expected);
        restored.filter.text = "Other".into();
        restored.rebuild(true);
        restored.wheel(520., 400., 120.);
        assert!(!restored.save_pending());
        restored.filter.text.clear();
        restored.rebuild(true);
        assert_eq!(restored.view.screen(&restored.layout.points[0]), expected);

        // Rename from the editor before opening the graph.
        let mut hidden = Graph::default();
        hidden.set_scope(&scope);
        hidden.rename_pin("Folder/Peak.md", Some("Hill.md"));
        hidden.save_layout().unwrap();
        let mut renamed = open(&scope, "Hill.md");
        assert!(renamed.layout.points[0].pinned);
        assert_eq!(renamed.view.screen(&renamed.layout.points[0]), expected);
        assert!(!open(&scope, "Folder/Peak.md").layout.points[0].pinned);
        renamed.fit();
        renamed.save_layout().unwrap();
        let mut fitted = open(&scope, "Hill.md");
        assert!(fitted.view.fitting && fitted.layout.points[0].pinned);
        fitted.rename_pin("Hill.md", None);
        fitted.save_layout().unwrap();
        assert!(!open(&scope, "Hill.md").layout.points[0].pinned);
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn external_layout_applies_on_refresh() {
        let scope = unique_scope();
        let mut desktop = open(&scope, "A.md");
        let mut client = open(&scope, "A.md");
        client
            .change_layout("A.md", Some((4., -16.)), None)
            .unwrap();
        client
            .change_layout("", Some((16., -4.)), Some(1.25))
            .unwrap();
        desktop.reload_layout();
        assert!(desktop.layout.points[0].pinned);
        assert_eq!(desktop.layout.points[0].y, -16.);
        assert_eq!(desktop.view.zoom, 1.25);
        client.change_layout("A.md", None, None).unwrap();
        desktop.reload_layout();
        assert!(!desktop.layout.points[0].pinned);
        fs::remove_file(client.saved.path().unwrap()).unwrap();
    }

    #[test]
    fn malformed_layout_is_ignored_until_a_manual_change() {
        let scope = unique_scope();
        let file = open(&scope, "A.md").saved.path().unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let invalid = serde_json::json!({"pins":{(key("A.md")):[1e30,0]},"camera":[0,0,0]});
        for bytes in [invalid.to_string(), "{".to_owned()] {
            fs::write(&file, &bytes).unwrap();
            let mut g = open(&scope, "A.md");
            assert!(g.view.fitting && !g.layout.points[0].pinned);
            g.save_layout().unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), bytes);
        }
        fs::remove_file(file).unwrap();
    }
}
