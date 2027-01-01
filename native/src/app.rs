mod commands;
mod composition;
mod context;
mod projects;
mod services;
#[cfg(test)]
mod tests;
mod view;

use crate::{
    dialog::Dialog,
    draw::{Canvas, Rect, Theme},
    editor::{Action, Editor},
    graph::Graph,
    icons::{self, Icon},
    links,
    panel::{Command, Event, Fields, Item, Page},
    platform, storage, updates,
    workspace::{stem, title, Tree, Workspace},
};
use serde::{Deserialize, Serialize};
use services::{Service, Updater, Worker};
use std::{
    collections::HashMap,
    fs,
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, String>;

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    theme: u8,
    auto: bool,
    reduce_motion: bool,
    active: Fields,
    backups: Fields,
    projects: Vec<String>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: Theme::default().id,
            auto: false,
            reduce_motion: false,
            active: Fields::new(),
            backups: Fields::new(),
            projects: Vec::new(),
        }
    }
}
impl Preferences {
    fn load() -> Self {
        storage::config_dir()
            .ok()
            .and_then(|p| fs::read(p.join("desktop.json")).ok())
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default()
    }
    fn save(&self) -> Result<()> {
        let base = storage::config_dir()?;
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let path = base.join("desktop.json");
        let tmp = base.join("desktop.json.tmp");
        fs::create_dir_all(&base)
            .and_then(|_| fs::write(&tmp, bytes))
            .and_then(|_| fs::rename(tmp, path))
            .map_err(|e| e.to_string())
    }
}
#[derive(Default, PartialEq, Copy, Clone)]
enum Mode {
    #[default]
    Note,
    Graph,
    Split,
}
#[derive(Default, PartialEq, Copy, Clone)]
enum Focus {
    #[default]
    Editor,
    Search,
    Graph,
}
#[derive(Default, PartialEq, Copy, Clone)]
enum Drag {
    #[default]
    None,
    Tree,
    Split,
    Back,
    Editor,
    Graph,
    Scroll,
}
#[derive(Clone, Default)]
enum Form {
    #[default]
    Info,
    New,
    GraphNote(f32, f32),
    InFolder(String),
    Rename(String, String),
    Remove(String, String),
    Options(String),
    Projects(Vec<String>),
    CreateProject,
    Recover,
    Trash,
    Switch(Vec<String>),
    Link(String),
    Service(Service),
}
pub enum Cursor {
    Hand,
    Text,
    Resize,
    Arrow,
}
#[derive(Default)]
struct Layout {
    editor: Rect,
    graph: Rect,
    tree: Rect,
    back: Rect,
    tabs: Rect,
    thumb: Rect,
}
struct Hit {
    rect: Rect,
    cmd: &'static str,
    value: String,
    hint: &'static str,
}
#[derive(Default)]
pub struct App {
    pub scene: String,
    pub hidden: bool,
    pub graph: Graph,
    graph_revision: Option<u64>,
    prefs: Preferences,
    ws: Workspace,
    tree: Tree,
    active: String,
    tabs: Vec<String>,
    editors: HashMap<String, Editor>,
    mode: Mode,
    source: bool,
    back: bool,
    collapsed: bool,
    focus: Focus,
    drag: Drag,
    focused: bool,
    had_focus: bool,
    mx: f32,
    my: f32,
    w: f32,
    h: f32,
    side_width: f32,
    back_width: f32,
    ratio: f32,
    back_y: f32,
    back_max: f32,
    tab_x: f32,
    show_tab: bool,
    grip: f32,
    layout: Layout,
    hits: Vec<Hit>,
    menu: Option<context::Menu>,
    hover: Option<Instant>,
    blink: Option<Instant>,
    blink_steps: u8,
    caret_on: bool,
    save_due: Option<Instant>,
    words: usize,
    settings: bool,
    expanded: bool,
    setting_hits: Vec<(Rect, &'static str)>,
    form: Form,
    dialog: Option<Dialog>,
    workers: HashMap<Service, Worker>,
    pending: Fields,
    updater: Updater,
    notice: String,
}
impl App {
    pub fn new(test: bool) -> Self {
        let scene = if test {
            std::env::var("STRATANOTE_SCENE").unwrap_or_else(|_| "test".into())
        } else {
            String::new()
        };
        let mut a = Self {
            prefs: Preferences::load(),
            scene: scene.clone(),
            ratio: 0.51,
            mx: -100.,
            my: -100.,
            ..Default::default()
        };
        if scene != "welcome" {
            if let Err(e) = a.select(if test && scene != "project-resume" {
                "test"
            } else {
                "last"
            }) {
                a.error(e)
            }
        }
        if test {
            a.focused = scene == "test";
            if scene.contains("midnight") {
                a.prefs.theme = 0;
            }
            if scene.contains("charcoal") {
                a.prefs.theme = 1
            }
            if scene.contains("paper") {
                a.prefs.theme = 2
            }
            if scene.contains("split") {
                a.graph_mode(true)
            }
            if scene == "graph" {
                a.graph_mode(false)
            }
            a.back = scene.contains("back") && scene != "backup";
            a.source = scene == "source";
            a.settings = scene == "settings";
            let cmd = if scene == "vault-sync" {
                "sync"
            } else {
                scene.as_str()
            };
            if matches!(cmd, "sync" | "backup" | "sharing") {
                a.action(cmd, "")
            }
        } else {
            // Switching back to a project explicitly pauses sharing. An active
            // invitation must resume even if the prior folder was private.
            if crate::sharing::enabled() {
                if let Err(e) = a.ensure_worker(Service::Sharing) {
                    a.error(e)
                }
            }
            if a.prefs.auto && updates::configured() {
                a.updater.check()
            }
        }
        a
    }
    pub fn size(&mut self, w: f32, h: f32) {
        if self.w != w || self.h != h {
            self.menu = None;
        }
        self.w = w;
        self.h = h;
    }
    pub fn theme(&self) -> Theme {
        Theme::new(self.prefs.theme)
    }
    pub fn indexing(&self) -> bool {
        self.ws.partial
    }
    pub fn count(&self) -> usize {
        self.ws.paths.len()
    }
    pub fn bench_search(&self) -> String {
        let mut times = Vec::new();
        for i in 0..101 {
            let q = format!("canyon {}", i % 10);
            let start = Instant::now();
            std::hint::black_box(self.ws.index.search(&q));
            times.push(start.elapsed().as_secs_f64() * 1000.);
        }
        times.sort_by(f64::total_cmp);
        format!("search median/p95 {:.3}/{:.3}", times[50], times[95])
    }
    fn ready_to_switch(&mut self) -> Result<bool> {
        if !self.flush() {
            return Ok(false);
        }
        self.graph.save_layout()?;
        if !self.pending.is_empty() || self.workers.values().any(|w| w.busy) {
            return Err("Wait for the current operation to finish.".into());
        }
        Ok(true)
    }
    fn select(&mut self, mode: &str) -> Result<()> {
        if !self.ready_to_switch()? {
            return Ok(());
        }
        if let Some(ws) = Workspace::open(mode, &self.prefs.active)? {
            self.activate_workspace(ws)?;
        }
        Ok(())
    }
    fn activate_workspace(&mut self, ws: Workspace) -> Result<()> {
        self.reset(ws);
        self.remember_project();
        if self.flush()
            && !self.ws.partial
            && self.scene.is_empty()
            && crate::sync::enabled(&self.ws.root)
        {
            self.ensure_worker(Service::Sync)?;
        }
        Ok(())
    }
    fn reset(&mut self, ws: Workspace) {
        self.cancel_drag();
        if !matches!(self.form, Form::Service(Service::Sharing)) {
            self.dismiss();
        }
        let _ = self.send(Service::Sync, Command::FinishSync);
        self.menu = None;
        self.layout = Layout::default();
        self.hits.clear();
        self.workers.remove(&Service::Backup);
        self.workers.remove(&Service::Sync);
        self.tabs.clear();
        self.editors.clear();
        self.active.clear();
        self.ws = ws;
        self.graph = Graph::default();
        if !self.ws.shared && !self.ws.root.is_empty() {
            self.graph
                .set_scope(&format!("local:{}", self.ws.root.to_lowercase()));
        }
        self.graph_revision = None;
        self.mode = Mode::Note;
        self.tree = Tree::default();
        self.back_y = 0.;
        self.tab_x = 0.;
        self.focus = Focus::Editor;
        self.notice.clear();
        if self.local() && self.ws.live.is_none() {
            self.notice = "Live refresh unavailable · F5 to rescan".into();
        }
        self.source = false;
        self.save_due = None;
        self.refresh()
    }
    fn refresh(&mut self) {
        self.tabs.retain(|p| self.ws.index.notes.contains_key(p));
        self.editors
            .retain(|p, _| self.ws.index.notes.contains_key(p));
        self.tree.rebuild(&self.ws);
        let path = if self.ws.index.notes.contains_key(&self.active) {
            Some(self.active.clone())
        } else {
            self.tabs
                .last()
                .cloned()
                .or_else(|| {
                    self.prefs
                        .active
                        .get(&self.ws.root)
                        .filter(|s| self.ws.index.notes.contains_key(*s))
                        .cloned()
                })
                .or_else(|| {
                    self.ws
                        .paths
                        .iter()
                        .find(|p| p.as_str() == "Field notes.md")
                        .cloned()
                })
                .or_else(|| {
                    if self.ws.partial {
                        self.ws.index.notes.keys().next().cloned()
                    } else {
                        self.ws.paths.first().cloned()
                    }
                })
        };
        if let Some(path) = path {
            self.load_tab(&path);
        } else {
            self.active.clear();
            self.words = 0;
        }
        self.refresh_graph()
    }
    fn local(&self) -> bool {
        !self.ws.root.is_empty() && !self.ws.shared
    }
    fn can_create(&self) -> bool {
        !self.ws.shared || (self.ws.owner && !self.ws.readonly)
    }
    fn refresh_graph(&mut self) {
        if self.ws.partial || self.mode == Mode::Note {
            return;
        }
        let revision = self.ws.index.topology;
        let structure = (self.graph_revision != Some(revision))
            .then(|| crate::graph::Topology::read(&self.ws.paths, &self.ws.index, self.ws.shared));
        self.graph.update(structure, &self.active);
        self.graph_revision = Some(revision);
    }
    pub fn graph_mode(&mut self, split: bool) {
        self.mode = if split && !self.active.is_empty() {
            if self.mode == Mode::Split {
                Mode::Note
            } else {
                Mode::Split
            }
        } else if self.mode == Mode::Graph {
            Mode::Note
        } else {
            Mode::Graph
        };
        self.focus = if self.mode == Mode::Graph {
            Focus::Graph
        } else {
            Focus::Editor
        };
        if self.mode == Mode::Note {
            self.graph.stop_link();
        }
        self.graph.blur();
        self.refresh_graph();
    }
    // Refreshing a tab in the background must not close the graph or end linking.
    fn load_tab(&mut self, p: &str) -> bool {
        if let Err(e) = self.ws.load_visible(p) {
            self.error(e);
            return false;
        }
        let Some(text) = self.ws.index.notes.get(p) else {
            return false;
        };
        self.words = text.split_whitespace().count();
        if !self.tabs.iter().any(|s| s == p) {
            self.tabs.push(p.into())
        }
        if p != self.active {
            self.back_y = 0.;
            self.active = p.into();
            self.show_tab = true;
        }
        self.editors.entry(p.into()).or_default().load(text);
        if !self.ws.shared {
            self.prefs.active.insert(self.ws.root.clone(), p.into());
        }
        true
    }
    fn open(&mut self, p: &str) {
        if !self.load_tab(p) {
            return;
        }
        if self.mode == Mode::Graph {
            self.mode = Mode::Note;
            self.graph.stop_link();
        }
        self.focus = Focus::Editor;
        self.graph.blur();
        self.refresh_graph();
        self.reset_caret()
    }
    fn close_tab(&mut self, p: &str) {
        if !self.flush() {
            return;
        }
        self.tabs.retain(|s| s != p);
        self.editors.remove(p);
        if self.active == p {
            self.active.clear();
            self.words = 0;
            if let Some(last) = self.tabs.last().cloned() {
                if self.mode == Mode::Graph {
                    self.load_tab(&last);
                } else {
                    self.open(&last);
                }
            } else if self.mode == Mode::Split {
                self.mode = Mode::Graph;
                self.focus = Focus::Graph;
            }
            self.refresh_graph();
        }
    }
    fn notify_sync(&self) {
        if let Some(w) = self.workers.get(&Service::Sync) {
            let _ = w.tx.send(Command::Changed);
        }
    }
    fn flush(&mut self) -> bool {
        self.save_due = None;
        match self.ws.flush() {
            Ok(changed) => {
                if changed {
                    self.notify_sync()
                }
                true
            }
            Err(e) if self.ws.dirty.is_empty() => {
                self.notify_sync();
                self.error(e);
                false
            }
            Err(e) => {
                self.show(Form::Recover,"Could not save changes",vec![Item::Text(e),Item::Text("The drafts are still here. Keep them in separate notes to preserve both versions.".into()),Item::Primary("copies".into(),"Keep drafts as copies".into()),Item::Button("retry".into(),"Retry save".into())]);
                false
            }
        }
    }
    fn reload(&mut self) -> Result<()> {
        if self.local() {
            self.ws.reload()?;
            self.graph.reload_layout();
            self.refresh()
        }
        Ok(())
    }
    fn changed(&mut self) -> Result<()> {
        self.changed_note(&self.active.clone())
    }
    fn changed_note(&mut self, p: &str) -> Result<()> {
        let topology = self.ws.index.topology;
        let text = self.editors[p].text();
        if p == self.active {
            self.words = text.split_whitespace().count();
        }
        if self.ws.shared {
            let old = self.ws.index.notes[p].clone();
            self.pending.insert(p.into(), text.clone());
            self.ws.index.set(p, &text);
            self.send(Service::Sharing, Command::Edit(p.into(), old, text))?;
        } else {
            self.ws.edit(p, text)?;
            self.save_due = Some(Instant::now() + Duration::from_millis(320));
        }
        if self.tree.search {
            self.tree.rebuild(&self.ws)
        }
        if self.ws.index.topology != topology {
            self.refresh_graph();
        }
        Ok(())
    }
    fn editor_action(&mut self, action: Action) {
        match action {
            Action::None => (),
            Action::Copy(s) => platform::copy(&s),
            Action::Cut(s) => {
                platform::copy(&s);
                self.editor_action(Action::Changed)
            }
            Action::Paste => {
                let s = platform::clipboard();
                if !s.is_empty() {
                    self.insert(&s)
                } else if !self.ws.readonly {
                    if let Err(e) = self.photo(true) {
                        self.error(e)
                    }
                }
            }
            Action::Rename => self.action("rename", &self.active.clone()),
            Action::Follow(target) => self.action("follow", &target),
            Action::Changed => {
                if let Err(e) = self.changed() {
                    self.error(e)
                }
            }
        }
    }
    fn reset_caret(&mut self) {
        self.caret_on = true;
        // Five blink cycles, then keep the caret visible until the next input.
        // An even count leaves the last painted frame in the visible state.
        self.blink_steps = 10;
        self.blink = Some(Instant::now())
    }
    pub fn caret(&self) -> Rect {
        self.editors
            .get(&self.active)
            .map(Editor::caret_rect)
            .unwrap_or_default()
    }
    pub fn focus_window(&mut self, on: bool) {
        self.focused = on;
        if !on {
            self.menu = None;
            self.cancel_drag();
            self.hover = None;
            if self.save_due.is_some() {
                self.flush();
            }
        } else if self.scene.is_empty()
            && self.dialog.is_none()
            && self.ws.dirty.is_empty()
            && !self.ws.partial
            && self.had_focus
        {
            if let Err(e) = self.reload() {
                self.error(e)
            } else {
                self.notify_sync()
            }
        }
        self.had_focus |= on;
        self.reset_caret()
    }
    fn animate(&self) -> bool {
        !self.hidden
            && self.mode != Mode::Note
            && self.menu.is_none()
            && !matches!(self.form, Form::GraphNote(..))
            && self.graph.moving()
    }
    fn blinking(&self) -> bool {
        self.blink_steps != 0
            && self.focused
            && !self.hidden
            && !self.settings
            && (self.dialog.is_some()
                || self.focus == Focus::Search
                || (self.focus == Focus::Editor
                    && self.mode != Mode::Graph
                    && !self.active.is_empty()
                    && !self.ws.readonly))
    }
    fn dragging_photo(&self) -> bool {
        self.drag == Drag::Editor
            && self
                .editors
                .get(&self.active)
                .is_some_and(Editor::photo_dragging)
    }
    pub fn interval(&self) -> Option<u32> {
        if self.animate() {
            Some(10)
        } else if !self.hidden && self.dragging_photo() {
            Some(25)
        } else if self.save_due.is_some()
            || (!self.ws.partial
                && self
                    .ws
                    .live
                    .as_ref()
                    .is_some_and(crate::watch::Live::pending))
            || self.graph.save_pending()
            || self.updater.running()
            || self.workers.values().any(|w| w.busy)
            || !self.pending.is_empty()
        {
            Some(45)
        } else if self.ws.progress().is_some() {
            Some(75)
        } else if self.hover.is_some() {
            Some(120)
        } else if self.blinking() {
            Some(500)
        } else if self.prefs.auto && updates::configured() {
            Some(60000)
        } else {
            None
        }
    }
    pub fn tick(&mut self) -> bool {
        let mut redraw = self.animate();
        if redraw {
            self.graph.tick()
        }
        if !self.hidden && self.dragging_photo() {
            redraw |= self
                .editors
                .get_mut(&self.active)
                .is_some_and(Editor::auto_scroll_photo);
        }
        if self.graph.save_ready() {
            if let Err(e) = self.graph.save_layout() {
                self.error(e);
                redraw = true;
            }
        }
        if self.save_due.is_some_and(|t| Instant::now() >= t) {
            self.flush();
            redraw = true
        }
        if self.blinking() && self.blink.is_none_or(|t| t.elapsed().as_millis() >= 490) {
            self.blink = Some(Instant::now());
            self.blink_steps -= 1;
            self.caret_on = !self.caret_on;
            redraw = true
        }
        if self.hover.is_some_and(|t| t.elapsed().as_millis() >= 500) {
            self.hover = None;
            redraw = true
        }
        if self.ws.progress().is_some() {
            redraw = true;
            match self.ws.finish_scan() {
                Err(e) => self.error(format!("Indexing stopped. Press F5 to retry. {e}")),
                Ok(true) => {
                    self.refresh();
                    if self.scene.is_empty() && crate::sync::enabled(&self.ws.root) {
                        if let Err(e) = self.ensure_worker(Service::Sync) {
                            self.error(e)
                        }
                    }
                }
                _ => (),
            }
        }
        if !self.ws.partial {
            if let Some(batch) = self.ws.live.as_ref().and_then(crate::watch::Live::ready) {
                match self.ws.external_changes(&batch) {
                    Ok(true) => {
                        self.graph.reload_layout();
                        self.refresh();
                        self.notify_sync();
                        redraw = true;
                    }
                    Ok(false) => (),
                    Err(_) => {
                        if !self.ws.live.as_ref().is_some_and(|w| w.retry(batch)) {
                            self.notice = "Could not refresh folder · F5 to retry".into();
                            redraw = true;
                        }
                    }
                }
            }
        }
        redraw | self.poll()
    }
    pub fn save_on_exit(&mut self) -> bool {
        if !self.flush() {
            return false;
        }
        if !self.pending.is_empty() || self.workers.values().any(|w| w.busy) {
            self.error("Please wait for the current operation to finish before closing.".into());
            return false;
        }
        if let Err(e) = self.graph.save_layout().and_then(|_| self.prefs.save()) {
            self.error(e);
            return false;
        }
        true
    }
    pub fn close(&mut self) -> bool {
        if !self.save_on_exit() {
            return false;
        }
        if self.prefs.auto || self.updater.manual {
            if let Some(pkg) = self.updater.ready.take().filter(|p| !p.expired()) {
                if let Err(e) = pkg.install(self.updater.manual) {
                    self.updater.manual = false;
                    self.error(e);
                    return false;
                }
            }
        }
        let _ = self.send(Service::Sync, Command::FinishSync);
        let _ = self.send(Service::Sharing, Command::FinishSync);
        self.workers.clear();
        true
    }
}
