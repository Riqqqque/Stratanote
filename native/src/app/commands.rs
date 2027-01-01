use super::*;
impl App {
    pub(super) fn show(&mut self, form: Form, title: &str, items: Vec<Item>) {
        self.menu = None;
        self.cancel_drag();
        self.dismiss();
        self.settings = false;
        self.expanded = false;
        self.dialog = Some(Dialog::new(Page::new(title, items)));
        self.form = form;
        self.reset_caret();
    }
    pub(super) fn dismiss(&mut self) {
        if let Form::Service(k) = self.form {
            let _ = self.send(k, Command::Close);
        }
        self.form = Form::Info;
        self.dialog = None;
    }
    pub(super) fn error(&mut self, e: String) {
        if let Some(d) = &mut self.dialog {
            d.error = e;
            return;
        }
        self.show(
            Form::Info,
            "Stratanote",
            vec![Item::Text(e), Item::Primary("__close".into(), "OK".into())],
        )
    }
    fn choose(&mut self, caption: &str, paths: Vec<String>) {
        self.show(
            Form::Switch(paths),
            caption,
            vec![Item::Input(
                "query".into(),
                "Type a note name…".into(),
                String::new(),
                false,
            )],
        );
        self.results()
    }
    fn results(&mut self) {
        if let (Form::Link(source), Some(d)) = (&self.form, &mut self.dialog) {
            let name = d.fields["query"].trim();
            let query = name.to_lowercase();
            let mut rows: Vec<_> = self
                .ws
                .paths
                .iter()
                .filter(|p| *p != source && p.to_lowercase().contains(&query))
                .take(100)
                .map(|p| (p.clone(), stem(p).to_owned()))
                .collect();
            if !self.ws.shared
                && !self.ws.root.is_empty()
                && !name.is_empty()
                && valid_name(name).is_ok_and(|path| {
                    !self
                        .ws
                        .paths
                        .iter()
                        .any(|p| p.to_lowercase() == path.to_lowercase())
                })
            {
                rows.push(("__create".into(), format!("Create and link “{name}”")));
            }
            d.set_results(rows)
        } else if let (Form::Switch(paths), Some(d)) = (&self.form, &mut self.dialog) {
            let q = d.fields["query"].to_lowercase();
            d.set_results(
                paths
                    .iter()
                    .filter(|p| p.to_lowercase().contains(&q))
                    .take(100)
                    .map(|p| (p.clone(), stem(p).to_owned()))
                    .collect(),
            )
        }
    }
    fn create(&mut self, p: &str) -> Result<()> {
        self.create_at(p, None)
    }
    fn create_at(&mut self, p: &str, position: Option<(f32, f32)>) -> Result<()> {
        let path = valid_name(p.trim())?;
        if self
            .ws
            .paths
            .iter()
            .any(|s| s.to_lowercase() == path.to_lowercase())
        {
            return Err("This note already exists.".into());
        }
        if self.ws.partial || !self.can_create() || self.ws.readonly {
            return Err("Wait for indexing or open a writable notebook.".into());
        }
        if let (true, Some((x, y))) = (self.ws.shared, position) {
            self.send(Service::Sharing, Command::GraphNote(path, x, y))?;
            self.dismiss();
            return Ok(());
        }
        self.ws
            .change([(path.clone(), Some(String::new()))].into())?;
        self.dismiss();
        self.tree.rebuild(&self.ws);
        if let Some((x, y)) = position {
            if self.active.is_empty() {
                self.load_tab(&path);
            }
            self.refresh_graph();
            self.graph.place(&path, x, y);
            self.focus = Focus::Graph;
        } else {
            self.open(&path);
        }
        self.notify_sync();
        Ok(())
    }
    pub(super) fn submit(&mut self, id: &str) {
        if id == "__close" {
            self.dismiss();
            return;
        }
        if let Err(e) = self.perform(id) {
            self.error(e)
        }
    }
    fn perform(&mut self, id: &str) -> Result<()> {
        let Some(dialog) = self.dialog.as_ref() else {
            return Ok(());
        };
        let fields = dialog.fields.clone();
        match self.form.clone() {
            Form::Info => self.dismiss(),
            Form::Projects(paths) => self.project_action(id, &paths)?,
            Form::CreateProject if id == "back" => self.projects()?,
            Form::CreateProject => self.create_project(&fields["name"])?,

            Form::Service(k) => {
                if !self.pending.is_empty() {
                    return Err("Please wait while shared changes are saved.".into());
                }
                self.send(k, Command::Action(id.into(), fields))?;
                if k == Service::Backup {
                    self.workers.get_mut(&k).unwrap().busy = true;
                    self.dialog.as_mut().unwrap().busy = true
                }
            }
            Form::Switch(_) => {
                self.dismiss();
                self.open(id)
            }
            Form::Link(source) => {
                if self.ws.readonly || self.ws.partial || source != self.active {
                    return Err("Reopen the note to add a link.".into());
                }
                let target = if id == "__create" && self.local() {
                    let path = valid_name(fields["query"].trim())?;
                    if self
                        .ws
                        .paths
                        .iter()
                        .any(|p| p.to_lowercase() == path.to_lowercase())
                    {
                        return Err("This note already exists.".into());
                    }
                    if !self.flush() {
                        return Ok(());
                    }
                    self.ws
                        .change([(path.clone(), Some(String::new()))].into())?;
                    self.tree.rebuild(&self.ws);
                    self.refresh_graph();
                    self.notify_sync();
                    path
                } else {
                    id.into()
                };
                self.insert_link(&source, &target)?;
            }
            Form::New => self.create(&fields["path"])?,
            Form::InFolder(folder) => {
                let name = fields["path"].trim();
                if name.contains(['/', '\\']) || name.is_empty() {
                    return Err("Enter a note name without slashes.".into());
                }
                self.create(&format!("{folder}/{name}"))?;
            }
            Form::GraphNote(x, y) => self.create_at(&fields["path"], Some((x, y)))?,
            Form::Options(p) => {
                self.dismiss();
                self.run(id, &p)?
            }
            Form::Trash => {
                let path = self
                    .ws
                    .vault
                    .trash()?
                    .into_iter()
                    .find(|r| r.id == id)
                    .ok_or("This note is no longer in the trash.")?
                    .path;
                self.ws.vault.restore(id)?;
                self.dismiss();
                self.reload()?;
                self.open(&path);
                self.notify_sync()
            }
            Form::Recover => {
                if id == "copies" {
                    let (path, warning) = self.ws.recover_copies()?;
                    self.dismiss();
                    self.refresh();
                    self.open(&path);
                    self.notify_sync();
                    if let Some(msg) = warning {
                        self.error(msg)
                    }
                } else {
                    self.dismiss();
                    self.flush();
                }
            }
            Form::Rename(path, before) | Form::Remove(path, before) => {
                if self.ws.index.notes.get(&path) != Some(&before) {
                    return Err("The note has changed. Reopen this dialog.".into());
                }
                if id == "rename" {
                    let new = valid_name(&fields["path"])?;
                    let delta = self.ws.index.rename(&path, &new)?;
                    if !delta.is_empty() {
                        self.change_note_path(&path, Some(&new), delta)?;
                        self.graph.rename_pin(&path, Some(&new));
                        if let Some(e) = self.editors.remove(&path) {
                            self.editors.insert(new.clone(), e);
                        }
                        for t in &mut self.tabs {
                            if t == &path {
                                *t = new.clone()
                            }
                        }
                    }
                    self.dismiss();
                    if self.active == path {
                        self.active = new.clone();
                        self.prefs.active.insert(self.ws.root.clone(), new.clone());
                    }
                    self.refresh();
                    if self.mode != Mode::Graph {
                        self.open(&new);
                    }
                } else {
                    self.change_note_path(&path, None, [(path.clone(), None)].into())?;
                    self.graph.rename_pin(&path, None);
                    self.dismiss();
                    self.close_tab(&path);
                    self.refresh();
                }
                self.notify_sync()
            }
        }
        Ok(())
    }
    fn change_note_path(
        &mut self,
        old: &str,
        new: Option<&str>,
        delta: std::collections::BTreeMap<String, Option<String>>,
    ) -> Result<()> {
        if !crate::sync::scoped(&self.ws.root) {
            return self.ws.change(delta);
        }
        self.workers.remove(&Service::Sync);
        let root = self.ws.root.clone();
        let changed = crate::sync::change_path(&root, old, new, || self.ws.change(delta));
        if crate::sync::enabled(&root) {
            self.ensure_worker(Service::Sync)?;
        }
        changed
    }
    pub(super) fn action(&mut self, cmd: &str, p: &str) {
        if let Err(e) = self.run(cmd, p) {
            self.error(e)
        }
    }
    fn run(&mut self, cmd: &str, p: &str) -> Result<()> {
        if self.ws.partial
            && (matches!(
                cmd,
                "rename"
                    | "remove"
                    | "follow"
                    | "link"
                    | "trash"
                    | "new"
                    | "named"
                    | "sync"
                    | "backup"
                    | "share-note"
            ) || (cmd == "reload" && self.ws.progress().is_some()))
        {
            return Err(if self.ws.progress().is_some(){"This action needs a complete index. You can keep editing notes while indexing finishes."}else{"Indexing stopped. Press F5 to retry."}.into());
        }
        match cmd {
            "link" if self.mode != Mode::Graph && !self.ws.readonly && !self.active.is_empty() => {
                if self
                    .editors
                    .get(&self.active)
                    .is_some_and(|e| e.selected_for_link().contains(['[', ']', '|', '\n', '\r']))
                {
                    return Err("Select plain text on one line or place the cursor where the link should go.".into());
                }
                self.show(
                    Form::Link(self.active.clone()),
                    "Link a note",
                    vec![Item::Input(
                        "query".into(),
                        if self.local() {
                            "Search notes or type a new name"
                        } else {
                            "Search shared notes"
                        }
                        .into(),
                        String::new(),
                        false,
                    )],
                );
                self.results();
            }
            "photo" if self.mode != Mode::Graph && !self.ws.readonly && !self.active.is_empty() => {
                self.photo(false)?
            }
            "sidebar" => self.collapsed = !self.collapsed,
            "files" | "search" => {
                self.collapsed = false;
                self.tree.search = cmd == "search";
                self.tree.scroll = 0.;
                self.tree.rebuild(&self.ws);
                self.focus = if self.tree.search {
                    Focus::Search
                } else if self.mode == Mode::Graph {
                    Focus::Graph
                } else {
                    Focus::Editor
                };
                self.graph.blur();
                self.reset_caret();
            }
            "clear" => {
                self.tree.query.clear();
                self.run("search", "")?
            }
            "graph" | "split" => self.graph_mode(cmd == "split"),
            "back" => self.back = !self.back,
            "source" if self.mode != Mode::Graph => {
                self.source = !self.source;
                self.focus = Focus::Editor;
            }
            "projects" => self.projects()?,
            "pick" if !self.ws.shared => self.pick_project()?,
            "example" if !self.ws.shared => self.select(cmd)?,
            "new" if self.ws.shared && self.can_create() => {
                self.send(
                    Service::Sharing,
                    Command::Action("quick_new".into(), Fields::new()),
                )?;
            }
            "share-note" if self.local() && !self.active.is_empty() => self.share_local_note()?,
            "share-note" if self.ws.shared && self.ws.owner && !self.active.is_empty() => {
                self.service(Service::Sharing)?;
                if matches!(self.form, Form::Service(Service::Sharing)) {
                    self.send(
                        Service::Sharing,
                        Command::Action(
                            "quick_invite".into(),
                            [("path".into(), self.active.clone())].into(),
                        ),
                    )?;
                }
            }
            "new" | "named" if !self.ws.shared => {
                if !self.local() {
                    self.select("default")?;
                }
                if !self.local() || !self.flush() {
                    return Ok(());
                }
                if cmd == "new" {
                    let path = self.ws.next_untitled()?;
                    self.create(&path)?;
                } else {
                    self.show(
                        Form::New,
                        "New note",
                        vec![
                            Item::Input(
                                "path".into(),
                                "Name or folder/name".into(),
                                String::new(),
                                false,
                            ),
                            Item::Primary("create".into(), "Create".into()),
                        ],
                    )
                }
            }
            "rename" | "remove" | "options" if self.local() && !p.is_empty() => {
                if !self.flush() {
                    return Ok(());
                }
                let before = self
                    .ws
                    .index
                    .notes
                    .get(p)
                    .ok_or("Note no longer exists.")?
                    .clone();
                match cmd {
                    "rename" => self.show(
                        Form::Rename(p.into(), before),
                        "Rename or move",
                        vec![
                            Item::Input(
                                "path".into(),
                                "Name or folder/name".into(),
                                stem(p).into(),
                                false,
                            ),
                            Item::Primary("rename".into(), "Rename".into()),
                        ],
                    ),
                    "remove" => self.show(
                        Form::Remove(p.into(), before),
                        "Move to trash?",
                        vec![
                            Item::Text(format!(
                                "You can restore {} from the vault’s trash.",
                                stem(p)
                            )),
                            Item::Primary("remove".into(), "Move to trash".into()),
                        ],
                    ),
                    _ => self.show(
                        Form::Options(p.into()),
                        title(p),
                        vec![
                            Item::Button("open".into(), "Open note".into()),
                            Item::Button("rename".into(), "Rename or move".into()),
                            Item::Danger("remove".into(), "Move to trash".into()),
                        ],
                    ),
                }
            }
            "trash" if self.local() && self.flush() => {
                let mut items: Vec<_> = self
                    .ws
                    .vault
                    .trash()?
                    .into_iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let label = format!("Restore {}", stem(&r.path));
                        if i == 0 {
                            Item::Primary(r.id, label)
                        } else {
                            Item::Button(r.id, label)
                        }
                    })
                    .collect();
                if items.is_empty() {
                    items.push(Item::Text("Trash is empty.".into()))
                }
                self.show(Form::Trash, "Trash", items)
            }
            "reload" if self.flush() => {
                self.reload()?;
                self.notify_sync();
            }
            "sort" => {
                self.tree.descending = !self.tree.descending;
                self.tree.rebuild(&self.ws)
            }
            "collapse" => {
                if self.tree.collapsed.is_empty() {
                    for p in &self.ws.paths {
                        if let Some((folder, _)) = p.split_once('/') {
                            self.tree.collapsed.insert(folder.into());
                        }
                    }
                } else {
                    self.tree.collapsed.clear()
                }
                self.tree.rebuild(&self.ws)
            }
            "folder" => {
                if !self.tree.collapsed.remove(p) {
                    self.tree.collapsed.insert(p.into());
                }
                self.tree.rebuild(&self.ws)
            }
            "open" => self.open(p),
            "close-tab" => self.close_tab(p),
            "switch" => self.choose("Quick switcher", self.ws.paths.clone()),
            "follow" => {
                let hits = self.ws.index.resolve(&self.active, p);
                match hits.len() {
                    0 if self.ws.shared => {
                        return Err("This link is outside the available shared notes.".into())
                    }
                    0 => {
                        let path =
                            links::creation_path(&self.active, p).ok_or("Invalid link target.")?;
                        if self.flush() {
                            self.create(&path)?
                        }
                    }
                    1 => self.open(&hits[0]),
                    _ => self.choose("Choose a matching note", hits),
                }
            }
            "settings" => {
                self.settings = true;
                self.expanded = false
            }
            "close" => {
                self.settings = false;
                self.expanded = false
            }
            "theme" => self.expanded = !self.expanded,
            "midnight" | "charcoal" | "paper" => {
                self.prefs.theme = match cmd {
                    "charcoal" => 1,
                    "paper" => 2,
                    _ => 0,
                };
                self.expanded = false;
                self.prefs.save()?;
            }
            "sync" => self.service(Service::Sync)?,
            "backup" => self.service(Service::Backup)?,
            "sharing" => self.service(Service::Sharing)?,
            "animations" => {
                self.prefs.reduce_motion = !self.prefs.reduce_motion;
                if let Err(e) = self.prefs.save() {
                    self.prefs.reduce_motion = !self.prefs.reduce_motion;
                    return Err(e);
                }
            }
            "auto" if updates::configured() => {
                self.prefs.auto = !self.prefs.auto;
                if let Err(error) = self.prefs.save() {
                    self.prefs.auto = !self.prefs.auto;
                    return Err(error);
                }
                if self.prefs.auto && self.updater.ready.is_none() {
                    self.updater.check()
                }
            }
            "check" => self.updater.check(),
            "install" if self.updater.ready.is_some() && self.save_on_exit() => {
                self.updater.manual = true;
                platform::quit()
            }
            _ => (),
        }
        Ok(())
    }
    pub(super) fn node(&mut self, p: String) {
        if let Some(name) = p.strip_prefix('?') {
            self.action("follow", name)
        } else {
            self.open(&p)
        }
    }
    pub fn key(&mut self, vk: u32, ctrl: bool, shift: bool, alt: bool) {
        self.reset_caret();
        if self.menu.is_some() {
            self.menu_key(vk);
            return;
        }
        if self.dragging_photo() {
            if vk == 27 {
                self.cancel_drag()
            }
            return;
        }
        if let Some(d) = &mut self.dialog {
            if let Some(id) = d.key(vk, ctrl, shift) {
                self.submit(&id)
            } else {
                self.results()
            }
            return;
        }
        if self.settings {
            match vk {
                27 => {
                    if self.expanded {
                        self.expanded = false
                    } else {
                        self.settings = false
                    }
                }
                13 | 32 => self.expanded = !self.expanded,
                38 | 40 => {
                    let n = (self.theme().id + if vk == 38 { 2 } else { 1 }) % 3;
                    self.action(["midnight", "charcoal", "paper"][n as usize], "")
                }
                _ => (),
            }
            return;
        }
        if vk == 27 && self.graph.linking() && self.mode != Mode::Note {
            self.graph.stop_link();
            return;
        }
        let cmd = match (vk, ctrl) {
            (80, true) if shift => "projects",
            (75, true) if !shift => "link",
            (73, true) if shift => "photo",
            (188, true) => "settings",
            (78, true) if shift && !self.ws.shared => "named",
            (78, true) => "new",
            (79, true) => "switch",
            (70, true) if shift => "search",
            (71, true) if shift => "split",
            (71, true) => "graph",
            (66, true) if alt => "back",
            (83, true) => {
                self.flush();
                return;
            }
            (87, true) if self.mode == Mode::Graph => "graph",
            (87, true) => "close-tab",
            (220, true) => "sidebar",
            (69, true) => "source",
            (46, true) => "remove",
            (113, false) => "rename",
            (116, false) => "reload",
            _ => "",
        };
        if !cmd.is_empty() {
            self.action(cmd, &self.active.clone());
            return;
        }
        match self.focus {
            Focus::Search => match vk {
                8 => {
                    if ctrl {
                        self.tree.query.clear()
                    } else {
                        self.tree.query.pop();
                    }
                    self.run_search()
                }
                27 => self.action("files", ""),
                13 => {
                    if let Some(row) = self.tree.rows.first() {
                        self.open(&row.path.clone())
                    }
                }
                86 if ctrl => self.insert(&platform::clipboard()),
                67 if ctrl => platform::copy(&self.tree.query),
                _ => (),
            },
            Focus::Graph => {
                if ctrl && matches!(vk, 67 | 88) && self.graph.filtering() {
                    let s = self.graph.selected_text();
                    if !s.is_empty() {
                        platform::copy(&s)
                    }
                }
                if ctrl && vk == 86 {
                    self.graph.insert(&platform::clipboard());
                    return;
                }
                if let Some(p) = self.graph.key(vk, ctrl, shift) {
                    self.graph_action(p)
                }
            }
            Focus::Editor => {
                if self.mode == Mode::Graph {
                    return;
                }
                if let Some(e) = self.editors.get_mut(&self.active) {
                    let a = e.key(vk, ctrl, shift, self.ws.readonly);
                    self.editor_action(a)
                }
            }
        }
    }
    fn run_search(&mut self) {
        self.tree.scroll = 0.;
        self.tree.rebuild(&self.ws)
    }
    pub fn insert(&mut self, s: &str) {
        if self.menu.is_some() || self.dragging_photo() {
            return;
        }
        self.reset_caret();
        if let Some(d) = &mut self.dialog {
            d.insert(s);
            self.results();
            return;
        }
        if self.settings {
            return;
        }
        match self.focus {
            Focus::Search => {
                self.tree
                    .query
                    .extend(s.chars().filter(|c| !c.is_control()));
                self.run_search()
            }
            Focus::Graph => self.graph.insert(s),
            Focus::Editor if self.mode != Mode::Graph && !self.ws.readonly => {
                if let Some(e) = self.editors.get_mut(&self.active) {
                    let a = e.insert(s);
                    self.editor_action(a)
                }
            }
            _ => (),
        }
    }
}
fn valid_name(p: &str) -> Result<String> {
    if p.contains(['#', '|', '[', ']']) {
        return Err("Use a valid note name or folder/name.".into());
    }
    links::creation_path("", p).ok_or_else(|| "Use a valid note name or folder/name.".into())
}
