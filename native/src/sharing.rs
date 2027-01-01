//! An optional shared workspace. Only the scoped server snapshot reaches the
//! editor. Neither the HTTP workers nor the outbox have a local vault handle.
pub(crate) mod agent;
mod model;
#[cfg(test)]
mod tests;
mod transport;
mod ui;
pub(crate) use transport::origin;

use crate::{
    panel::{Command, Event, Fields, Out},
    storage::config_dir,
};
use model::{Result, Session, Snapshot, Store};
use serde_json::{json, Value};
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};
use transport::{parse, Failure};
use ui::Screen;

pub fn enabled() -> bool {
    config_dir().is_ok_and(|path| Store(path).cache_path().is_file())
}

pub fn run(rx: Receiver<Command>, out: Out) {
    let mut worker = match Worker::new(out.clone()) {
        Ok(worker) => worker,
        Err(error) => {
            let _ = out.send(Event::Error(error));
            return;
        }
    };
    let mut stopping = false;
    loop {
        while let Ok(packet) = worker.incoming.try_recv() {
            if let Err(error) = worker.finish(packet) {
                worker.error(error);
            }
        }
        if stopping && !worker.joining {
            break;
        }
        if !stopping {
            if let Err(error) = worker.advance() {
                worker.schedule(2500);
                worker.error(error);
            }
        }
        let delay = if worker.syncing || worker.working {
            Some(Duration::from_millis(35))
        } else if let Some(due) = worker.due {
            Some(
                due.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(150)),
            )
        } else if worker.waiting {
            Some(Duration::from_millis(150))
        } else {
            None
        };
        let next = match delay {
            Some(timeout) => rx.recv_timeout(timeout),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(Command::FinishSync) if !worker.joining => {
                if let Err(error) = worker.finish_sync() {
                    worker.error(error);
                }
                break;
            }
            Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => {
                // A consumed single-use invite must have its issued credential
                // journaled even if the user closed during the join request.
                if !worker.joining {
                    break;
                }
                stopping = true;
                if let Ok(packet) = worker.incoming.recv_timeout(Duration::from_millis(100)) {
                    if let Err(error) = worker.finish(packet) {
                        worker.error(error);
                    }
                }
            }
            Ok(command) if !stopping => {
                if let Err(error) = worker.command(command) {
                    worker.error(error);
                }
            }
            _ => {}
        }
    }
    if worker.dirty {
        if let Err(error) = worker.commit() {
            worker.error(error);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Lane {
    Watch,
    Sync,
    Action,
}

type Callback = Box<dyn FnOnce(&mut Worker, Value) -> Result<()> + Send>;
struct Packet {
    generation: u64,
    lane: Lane,
    response: std::result::Result<Value, Failure>,
    done: Callback,
}

fn next_server_note(vault: &Value, owner: &str) -> Result<String> {
    if vault["id"].as_str() != Some(owner) || vault["kind"] != "owner" {
        return Err("Shared identity changed.".into());
    }
    let paths = vault["notes"]
        .as_array()
        .ok_or("Missing server notes.")?
        .iter()
        .map(|n| {
            n["path"]
                .as_str()
                .map(String::from)
                .ok_or("Missing note path.")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(crate::workspace::untitled_name(&paths))
}

struct Worker {
    out: Out,
    client: reqwest::blocking::Client,
    send: Sender<Packet>,
    incoming: Receiver<Packet>,
    generation: u64,
    store: Store,
    _lease: std::fs::File,
    session: Option<Session>,
    unacknowledged: Fields,
    active: bool,
    dirty: bool,
    waiting: bool,
    syncing: bool,
    working: bool,
    joining: bool,
    open: bool,
    due: Option<Instant>,
    status: String,
    screen: Screen,
    created: Option<(String, Option<(f32, f32)>)>,
}

impl Worker {
    fn new(out: Out) -> Result<Self> {
        Self::with_store(out, Store(config_dir()?))
    }

    fn with_store(out: Out, store: Store) -> Result<Self> {
        // A second desktop process must not replace this profile's outbox.
        std::fs::create_dir_all(&store.0).map_err(|e| e.to_string())?;
        let lease = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(store.0.join("shared.lock"))
            .map_err(|e| e.to_string())?;
        lease
            .try_lock()
            .map_err(|_| "Shared notes are already open in another Stratanote window.")?;
        let session = store
            .load()
            .map_err(|e| format!("Cannot open shared cache. {e}"))?;
        let due = session
            .as_ref()
            .filter(|s| !s.cache.paused)
            .map(|_| Instant::now());
        let (send, incoming) = mpsc::channel();
        Ok(Self {
            out,
            client: transport::client()?,
            send,
            incoming,
            generation: 0,
            store,
            _lease: lease,
            session,
            unacknowledged: Fields::new(),
            active: false,
            dirty: false,
            waiting: false,
            syncing: false,
            working: false,
            joining: false,
            open: false,
            due,
            status: "Connecting…".into(),
            screen: Screen::Home,
            created: None,
        })
    }

    fn command(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Open => {
                self.open = true;
                self.home();
                if self.working {
                    self.emit(Event::Working(true));
                }
            }
            Command::Close => {
                self.open = false;
                self.screen = Screen::Home;
            }
            Command::Action(id, _) if id == "browse_projects" => {
                if self.working || !self.active {
                    return Err("Wait for the shared workspace to finish updating.".into());
                }
                self.action("pause", Fields::new())?;
                self.emit(Event::BrowseProjects);
            }
            Command::GraphNote(path, x, y) => {
                if self.working || !self.active {
                    return Err("Wait for the shared workspace to finish updating.".into());
                }
                self.create_on_server(path, String::new(), Some((x, y)))?;
            }
            Command::Action(id, _) if id == "quick_new" => {
                if self.working || self.created.is_some() {
                    return Err("Please wait for the current request.".into());
                }
                if !self.active || self.current()?.snapshot().kind != "owner" {
                    return Err("Only the owner can create shared notes.".into());
                }
                // The normal snapshot omits deleted names. The owner-only vault
                // includes them, and add still rejects simultaneous collisions.
                self.call(Lane::Action, "vault", json!({}), |w, vault| {
                    let path = next_server_note(&vault, &w.current()?.snapshot().id)?;
                    w.create_on_server(path, String::new(), None)
                })?;
            }
            Command::Action(id, fields) if self.open && !self.working => {
                self.action(&id, fields)?
            }
            Command::Edit(path, before, text) if self.active => {
                let s = self.session.as_mut().ok_or("No shared workspace.")?;
                s.edit(&path, before, text.clone())?;
                self.schedule(250);
                if let Err(error) = self.store.save_drafts(self.current()?) {
                    self.unacknowledged.insert(path, text);
                    self.dirty = true;
                    self.status("Draft not saved · check disk space");
                    return Err(error);
                }
                self.unacknowledged.remove(&path);
                self.emit(Event::Acknowledged(path, text));
                self.status(self.current()?.status());
            }
            _ => {}
        }
        Ok(())
    }

    fn current(&self) -> Result<&Session> {
        self.session
            .as_ref()
            .ok_or_else(|| "Open shared notes first.".into())
    }

    fn emit(&self, event: Event) {
        let _ = self.out.send(event);
    }

    fn error(&self, message: String) {
        self.emit(Event::Error(message));
    }

    fn status(&mut self, value: &str) {
        if self.status == value {
            return;
        }
        self.status = value.into();
        if self.active {
            self.emit(Event::Status(value.into()));
        }
        self.refresh_home();
    }

    fn refresh_home(&mut self) {
        if self.open && matches!(self.screen, Screen::Home) {
            self.home();
        }
    }

    fn announce(&mut self) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        self.active = true;
        self.emit(Event::Shared(
            format!("{} · Shared", s.snapshot().name),
            s.snapshot().can_edit(),
            s.snapshot().kind == "owner",
            s.visible(),
            format!("shared:{}\0{}", s.endpoint, s.snapshot().id),
        ));
        self.refresh_home();
    }

    fn commit(&mut self) -> Result<()> {
        self.dirty = true;
        self.store.commit(self.current()?)?;
        self.dirty = false;
        for (path, text) in std::mem::take(&mut self.unacknowledged) {
            self.emit(Event::Acknowledged(path, text));
        }
        Ok(())
    }

    fn schedule(&mut self, millis: u64) {
        let due = Instant::now() + Duration::from_millis(millis);
        if self.due.is_none_or(|old| old > due) {
            self.due = Some(due);
        }
    }

    fn reset(&mut self) {
        // Late responses from a previous identity cannot alter the next one.
        self.generation += 1;
        self.created = None;
        self.waiting = false;
        self.syncing = false;
        self.joining = false;
        self.due = None;
        self.working = false;
        self.status.clear();
        self.unacknowledged.clear();
        self.emit(Event::Working(false));
        if self.active {
            self.active = false;
            self.emit(Event::Local);
        }
        self.hide();
    }

    fn leave(&mut self, revoked: bool) -> Result<()> {
        if !revoked && !self.current()?.drafts.is_empty() {
            return Err("Sync or resolve outstanding drafts before leaving.".into());
        }
        let cleared = self.store.clear();
        if !revoked {
            cleared.as_ref().map_err(Clone::clone)?;
        }
        self.reset();
        self.session = None;
        self.dirty = false;
        if revoked {
            self.error("Shared access revoked.".into());
        }
        cleared
    }

    fn connect(&mut self, s: Session) -> Result<()> {
        if self.session.is_some() {
            return Err("A shared workspace is already connected.".into());
        }
        let pending = s.cache.first_sync;
        self.session = Some(s);
        self.schedule(0);
        self.commit()?;
        if pending {
            self.status("Fetching shared notes…");
            self.home();
        } else {
            self.announce();
            self.status("Synchronized");
            self.hide();
        }
        Ok(())
    }

    fn spawn(
        &mut self,
        lane: Lane,
        task: impl FnOnce() -> std::result::Result<Value, Failure> + Send + 'static,
        done: impl FnOnce(&mut Self, Value) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let sender = self.send.clone();
        let generation = self.generation;
        thread::Builder::new()
            .name("sharing-request".into())
            .spawn(move || {
                let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
                    .unwrap_or_else(|_| Err(Failure::invalid("Sharing request interrupted.")));
                let _ = sender.send(Packet {
                    generation,
                    lane,
                    response,
                    done: Box::new(done),
                });
            })
            .map_err(|e| e.to_string())?;
        match lane {
            Lane::Watch => self.waiting = true,
            Lane::Sync => self.syncing = true,
            Lane::Action => {
                self.working = true;
                self.emit(Event::Working(true));
            }
        }
        Ok(())
    }

    fn call(
        &mut self,
        lane: Lane,
        action: &'static str,
        body: Value,
        done: impl FnOnce(&mut Self, Value) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let session = self.current()?;
        let (client, endpoint, token) = (
            self.client.clone(),
            session.endpoint.clone(),
            session.token.clone(),
        );
        self.spawn(
            lane,
            move || transport::request(client, &endpoint, Some(&token), action, body),
            done,
        )
    }

    fn finish(&mut self, packet: Packet) -> Result<()> {
        if packet.generation != self.generation {
            return Ok(());
        }
        match packet.lane {
            Lane::Watch => self.waiting = false,
            Lane::Sync => self.syncing = false,
            Lane::Action => {
                self.working = false;
                self.joining = false;
                self.emit(Event::Working(false));
            }
        }
        match packet.response {
            Ok(value) => {
                let result = (packet.done)(self, value);
                if let Err(error) = &result {
                    if packet.lane != Lane::Action {
                        self.status(&format!("Sync paused · {error}"));
                        self.schedule(3000);
                        return Ok(());
                    }
                }
                result
            }
            Err(error) if error.status == 401 && self.session.is_some() => self.leave(true),
            Err(error) if packet.lane == Lane::Action => Err(error.message),
            Err(error) if error.status == 409 || error.status == 403 => {
                // Read the latest scope before retrying a stale write.
                self.schedule(350);
                self.status("Checking shared changes…");
                Ok(())
            }
            Err(error) => {
                self.schedule(1800);
                if error.status == 0 {
                    if self.current()?.cache.first_sync {
                        self.status("Offline · waiting for first sync");
                        return Ok(());
                    }
                    if !self.active {
                        self.announce();
                    }
                    self.status(if self.current()?.drafts.is_empty() {
                        "Offline · cached notes"
                    } else {
                        "Offline · saved locally"
                    });
                } else {
                    self.status(&format!("Sync paused · {}", error.message));
                }
                Ok(())
            }
        }
    }

    fn advance(&mut self) -> Result<()> {
        if self.syncing || !self.due.is_some_and(|due| due <= Instant::now()) {
            return Ok(());
        }
        self.due = None;
        if self.dirty {
            self.commit()?;
            if self.active {
                self.announce();
            }
        }
        self.call(Lane::Sync, "snapshot", json!({}), |w, value| {
            w.receive(parse(value)?)
        })
    }

    fn receive(&mut self, next: Snapshot) -> Result<()> {
        next.validate()?;
        let s = self.session.as_mut().ok_or("No shared workspace.")?;
        if !s.snapshot().same_identity(&next) {
            return self.leave(true);
        }
        let first = s.cache.first_sync;
        let changed = s.snapshot() != &next || first;
        if changed || !s.drafts.is_empty() {
            let old = self.active.then(|| s.visible());
            let old_name = s.snapshot().name.clone();
            s.reconcile(next);
            let notify = old.is_none_or(|old| old != s.visible()) || old_name != s.snapshot().name;
            self.commit()?;
            if first && matches!(self.screen, Screen::Home) {
                self.hide();
            }
            if notify {
                self.announce();
            }
            if changed {
                self.refresh_home();
            }
        } else if !self.active {
            self.announce();
        }
        if let Some((path, point)) = self.created.take() {
            if self.current()?.snapshot().note(&path).is_some() {
                self.emit(Event::FocusShared(path.clone(), point));
            } else {
                // A snapshot requested before the add can arrive after it.
                if self.due.is_some() {
                    self.created = Some((path, point));
                } else {
                    self.error("The new shared note is no longer available.".into());
                }
            }
        }
        self.status(self.current()?.status());
        if let Some((path, draft)) = self.current()?.next_write() {
            let body = json!({"path":path,"rev":draft.rev,"text":draft.text});
            self.call(Lane::Sync, "write", body, move |w, mut response| {
                let note = parse(response["note"].take())?;
                w.session
                    .as_mut()
                    .ok_or("No shared workspace.")?
                    .acknowledge(&path, &draft, note)?;
                w.commit()?;
                w.status(w.current()?.status());
                w.schedule(0);
                Ok(())
            })?;
        } else {
            self.watch()?;
        }
        Ok(())
    }

    fn finish_sync(&mut self) -> Result<()> {
        // Skip the typing debounce on exit. A timeout leaves the durable outbox for next launch.
        let deadline = Instant::now() + Duration::from_secs(2);
        if !self.syncing {
            self.schedule(0);
        }
        while self.active && Instant::now() < deadline && self.current()?.next_write().is_some() {
            self.advance()?;
            if !self.syncing {
                break; // No request left, or the next attempt requires a retry delay.
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok(packet) = self.incoming.recv_timeout(remaining) else {
                break;
            };
            self.finish(packet)?;
        }
        Ok(())
    }

    fn watch(&mut self) -> Result<()> {
        if self.waiting || self.due.is_some() {
            return Ok(());
        }
        let Some(cursor) = &self.current()?.snapshot().cursor else {
            self.schedule(1400);
            return Ok(());
        };
        let body = json!({"cursor":cursor});
        self.call(Lane::Watch, "wait", body, |w, value| {
            if value["changed"].as_bool().ok_or("Missing change cursor.")? {
                w.schedule(0);
            } else if !w.syncing {
                w.watch()?;
            }
            Ok(())
        })
    }
}
