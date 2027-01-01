use super::*;
use std::{
    sync::{
        mpsc::{channel, Receiver, Sender, TryRecvError},
        Arc,
    },
    thread::{self, JoinHandle},
};

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub(super) enum Service {
    Sync,
    Sharing,
    Backup,
}
pub(super) struct Worker {
    pub tx: Sender<Command>,
    rx: Receiver<Event>,
    handle: Option<JoinHandle<()>>,
    pub busy: bool,
    pub status: String,
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Stop);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
#[derive(Default)]
pub(super) struct Updater {
    pub message: String,
    pub ready: Option<updates::Update>,
    pub manual: bool,
    rx: Option<Receiver<Result<Option<updates::Update>>>>,
    last: Option<Instant>,
}
impl Updater {
    pub fn running(&self) -> bool {
        self.rx.is_some()
    }
    pub fn check(&mut self) {
        if self.running() || !updates::configured() {
            return;
        }
        // Rechecking supersedes the previous offer, including on automatic exit.
        self.ready = None;
        self.manual = false;
        self.last = Some(Instant::now());
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.message = "Checking for updates…".into();
        thread::spawn(move || {
            let _ = tx.send(updates::check());
        });
    }
    fn poll(&mut self, auto: bool) -> bool {
        let expired = self.ready.as_ref().is_some_and(updates::Update::expired);
        if expired {
            self.ready = None;
            self.message = "Update expired. Check again.".into()
        }
        if auto
            && updates::configured()
            && self.ready.is_none()
            && !self.running()
            && self.last.is_none_or(|t| t.elapsed().as_secs() >= 21600)
        {
            self.check();
            return true;
        }
        let Some(rx) = &self.rx else { return expired };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return expired,
            Err(_) => Err("The update check was interrupted.".into()),
        };
        self.rx = None;
        self.message = match result {
            Ok(Some(u)) => {
                let msg = format!("Version {} is ready.", u.version);
                self.ready = Some(u);
                msg
            }
            Ok(None) => "You’re up to date.".into(),
            Err(e) => e,
        };
        true
    }
}
impl App {
    pub(super) fn ensure_worker(&mut self, key: Service) -> Result<()> {
        if self.workers.contains_key(&key) {
            return Ok(());
        }
        let (tx, rx) = channel();
        let (out, events) = crate::panel::Out::channel();
        let root = self.local().then(|| self.ws.root.clone());
        let handle = match key {
            Service::Backup => thread::spawn(move || crate::backups::run(root, rx, out)),
            Service::Sharing => thread::spawn(move || crate::sharing::run(rx, out)),
            Service::Sync => {
                let root = root.ok_or("Open a local folder first.")?;
                let pinned = Arc::new(storage::Vault::pinned(&root)?);
                thread::spawn(move || crate::sync::run(root, pinned, rx, out))
            }
        };
        self.workers.insert(
            key,
            Worker {
                tx,
                rx: events,
                handle: Some(handle),
                busy: false,
                status: String::new(),
            },
        );
        Ok(())
    }
    pub(super) fn send(&self, key: Service, cmd: Command) -> Result<()> {
        self.workers
            .get(&key)
            .ok_or("This service is unavailable.")?
            .tx
            .send(cmd)
            .map_err(|_| "This service has stopped.".into())
    }
    pub(super) fn service(&mut self, key: Service) -> Result<()> {
        if !self.flush() {
            return Ok(());
        }
        if !self.pending.is_empty() {
            return Err("Please wait for shared drafts to save.".into());
        }
        self.ensure_worker(key)?;
        self.send(key, Command::Open)?;
        self.show(
            Form::Service(key),
            "Stratanote",
            vec![Item::Text("Opening…".into())],
        );
        Ok(())
    }
    pub(super) fn share_local_note(&mut self) -> Result<()> {
        self.service(Service::Sharing)?;
        if matches!(self.form, Form::Service(Service::Sharing)) && self.local() {
            let path = self.active.clone();
            let text = self
                .ws
                .index
                .notes
                .get(&path)
                .ok_or("Open a note first.")?
                .clone();
            let mut fields = Fields::from([("path".into(), path.clone()), ("text".into(), text)]);
            if let Some((endpoint, owner, remote)) =
                crate::sync::connected_owner(&self.ws.root, &path)?
            {
                fields.insert("path".into(), remote);
                fields.insert("endpoint".into(), endpoint);
                fields.insert("owner".into(), owner);
            } else {
                fields.insert("root".into(), self.ws.root.clone());
                if fields["text"].contains("Attachments/") {
                    let copy = crate::photos::share_copy(&self.ws.root, &fields["text"])?;
                    fields.insert("packed".into(), copy);
                }
            }
            self.send(
                Service::Sharing,
                Command::Action("publish_local".into(), fields),
            )?;
        }
        Ok(())
    }
    pub(crate) fn poll(&mut self) -> bool {
        let mut redraw = self.updater.poll(self.scene.is_empty() && self.prefs.auto);
        for key in [Service::Sync, Service::Backup, Service::Sharing] {
            for i in 0..128 {
                let Some(w) = self.workers.get(&key) else {
                    break;
                };
                let event = match w.rx.try_recv() {
                    Ok(e) => e,
                    Err(TryRecvError::Empty) => break,
                    Err(_) => {
                        self.workers.remove(&key);
                        self.notice = "A background service stopped.".into();
                        redraw = true;
                        break;
                    }
                };
                redraw = true;
                if let Err(e) = self.event(key, event) {
                    self.error(e)
                }
                if i == 127 {
                    platform::notify_service();
                }
            }
        }
        if !matches!(self.form, Form::Service(Service::Backup))
            && self.workers.get(&Service::Backup).is_some_and(|w| !w.busy)
        {
            self.workers.remove(&Service::Backup);
        }
        redraw
    }
    fn event(&mut self, k: Service, event: Event) -> Result<()> {
        let visible = matches!(self.form,Form::Service(kind) if kind==k) && self.dialog.is_some();
        match event {
            Event::BrowseProjects if !self.ws.shared => self.projects()?,
            Event::Error(e)
                if k == Service::Sharing
                    && self.ws.shared
                    && matches!(self.form, Form::Projects(_)) =>
            {
                if let Some(d) = &mut self.dialog {
                    d.busy = false;
                    d.error = e;
                }
            }
            Event::Working(on) => {
                self.workers.get_mut(&k).unwrap().busy = on;
                if visible {
                    self.dialog.as_mut().unwrap().busy = on;
                }
            }
            Event::Show(page) if visible => {
                let mut d = Dialog::new(page);
                d.busy = self.workers[&k].busy;
                self.dialog = Some(d)
            }
            Event::Hide if visible => self.dismiss(),
            Event::Error(e) if visible => self.dialog.as_mut().unwrap().error = e,
            Event::Error(e) if k == Service::Backup => self.notice = e,
            Event::Error(e) => self.workers.get_mut(&k).unwrap().status = e,
            Event::Status(s) if k == Service::Backup && self.local() => {
                self.prefs.backups.insert(self.ws.root.clone(), s);
                self.prefs.save()?;
            }
            Event::Status(s) => self.workers.get_mut(&k).unwrap().status = s,
            Event::LinkNote(link)
                if k == Service::Sharing
                    && visible
                    && self.local()
                    && self.ws.root == link.root =>
            {
                if !self.flush() {
                    return Ok(());
                }
                let vault = storage::Vault::pinned(&link.root)?;
                // Retire the old writer before changing its persisted scope.
                self.workers.remove(&Service::Sync);
                let result = link.install(&vault);
                if crate::sync::enabled(&link.root) {
                    self.ensure_worker(Service::Sync)?;
                }
                result?;
                if link.original != link.packed {
                    self.reload()?;
                }
                if link.invite {
                    self.send(
                        Service::Sharing,
                        Command::Action(
                            "linked".into(),
                            Fields::from([
                                ("path".into(), link.remote),
                                ("text".into(), link.packed),
                            ]),
                        ),
                    )?;
                } else {
                    self.dismiss();
                    self.notice = "Reconnected · existing invitations still work".into();
                }
            }
            Event::Rescan => self.reload()?,
            Event::FocusShared(path, Some((x, y))) if self.ws.shared && self.mode != Mode::Note => {
                self.refresh_graph();
                self.graph.place(&path, x, y);
            }
            Event::FocusShared(path, None) if self.ws.shared => self.open(&path),
            Event::Shared(name, editable, owner, mut notes, scope) => {
                if !self.ws.shared || self.ws.root != name || !self.graph.matches_scope(&scope) {
                    if !self.flush() {
                        return Ok(());
                    }
                    if !self.pending.is_empty() {
                        return Err("Wait for the pending shared changes.".into());
                    }
                    self.graph.save_layout()?;
                    let mut ws = Workspace::default();
                    ws.shared = true;
                    ws.owner = owner;
                    ws.readonly = !editable;
                    ws.root = name;
                    for (p, text) in notes {
                        ws.index.set_owned(&p, text)
                    }
                    ws.rebuild();
                    self.reset(ws);
                    self.graph.set_scope(&scope);
                } else {
                    // Pending drafts belong only to the current shared workspace.
                    for (p, text) in &self.pending {
                        if let Some(existing) = notes.get_mut(p) {
                            existing.clone_from(text)
                        }
                    }
                    self.ws.owner = owner;
                    self.ws.readonly = !editable;
                    for p in &self.ws.paths {
                        if !notes.contains_key(p) {
                            self.ws.index.remove(p)
                        }
                    }
                    for (p, text) in notes {
                        self.ws.index.set_owned(&p, text)
                    }
                    self.ws.rebuild();
                    self.refresh();
                }
            }
            Event::Acknowledged(p, text) => {
                if self.pending.get(&p) == Some(&text) {
                    self.pending.remove(&p);
                }
            }
            Event::Local if self.ws.shared => {
                self.graph.save_layout()?;
                self.pending.clear();
                self.reset(Workspace::default());
                self.select(if self.scene.is_empty() {
                    "last"
                } else {
                    "test"
                })?;
            }
            _ => (),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dormant_worker_needs_no_timer_and_bursts_drain_in_order() {
        let mut app = App::default();
        let (tx, _commands) = channel();
        let (events, rx) = crate::panel::Out::channel();
        app.workers.insert(
            Service::Sharing,
            Worker {
                tx,
                rx,
                handle: None,
                busy: false,
                status: String::new(),
            },
        );
        assert_eq!(app.interval(), None);
        for i in 0..257 {
            events.send(Event::Status(i.to_string())).unwrap();
        }
        for expected in ["127", "255", "256"] {
            assert!(app.poll());
            assert_eq!(app.workers[&Service::Sharing].status, expected);
        }
        assert!(!app.poll());
        assert_eq!(app.interval(), None);
        drop(events);
        assert!(app.poll());
        assert!(app.workers.is_empty());
    }
}
