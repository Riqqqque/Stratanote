//! Optional two-way owner sync. This worker stays bound to a single local vault.
//! All local writes happen here, never in a network thread.
mod config;
mod links;
pub(crate) use links::{change_path, NoteLink};
mod plan;
mod remote;
pub(crate) use remote::manage;
mod ui;

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) fn forget_test_links(root: &str) {
    config::forget(root).unwrap()
}

use crate::{
    panel::{Command, Event, Fields, Out},
    storage::Vault,
};
use config::{Config, Server};
use plan::{local_notes, Decision, Review};
use remote::{Failure, Preview, Remote, Update};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub fn enabled(root: &str) -> bool {
    !root.is_empty()
        && [config::location(root), config::selected(root)]
            .into_iter()
            .any(|path| path.is_ok_and(|file| file.is_file()))
}

// A paused or unreadable connection still counts as configured. Fail
// closed before creating a private project under an existing connection.
pub(crate) fn configured_in_path(path: &std::path::Path) -> Result<bool, String> {
    for ancestor in path.ancestors() {
        let name = ancestor.to_str().ok_or("Unsupported folder name.")?;
        if config::existing(name)?
            .try_exists()
            .map_err(|e| e.to_string())?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn scoped(root: &str) -> bool {
    config::selected(root).is_ok_and(|p| p.is_file())
}

/// Include tombstones and paused connections. A name that looks free on disk
/// may still identify a shared note while an offline change awaits review.
pub(crate) fn previous_paths(root: &str) -> Result<Vec<String>, String> {
    Ok(Config::load(root)?
        .map(|cfg| match cfg.links {
            Some(links) => links.into_values().collect(),
            None => cfg.base.into_keys().collect(),
        })
        .unwrap_or_default())
}

/// Used for checking that a Share button targets the same owner's workspace.
pub(crate) fn connected_owner(
    root: &str,
    path: &str,
) -> Result<Option<(String, String, String)>, String> {
    let Some(cfg) = Config::load(root)? else {
        return Ok(None);
    };
    if cfg.paused {
        return Err("Resume sync in Vault sync before sharing.".into());
    }
    let remote = if let Some(links) = cfg.links {
        let Some((remote, _)) = links.into_iter().find(|(_, p)| p == path) else {
            return Ok(None);
        };
        remote
    } else {
        path.to_owned()
    };
    Ok(Some((cfg.server.endpoint, cfg.id, remote)))
}

enum Screen {
    Home,
    Preview(Preview),
    Compare(Review),
    Disconnect,
}

enum Reply {
    Preview(Preview),
    Synced(Update),
}

// Dropping a job discards its result and prevents further requests. A POST
// already accepted by the server will be reconciled from disk on the next run.
struct Job<T> {
    cancelled: Arc<AtomicBool>,
    result: Receiver<Result<T, Failure>>,
}

impl<T: Send + 'static> Job<T> {
    fn start(
        f: impl FnOnce(&AtomicBool) -> Result<T, Failure> + Send + 'static,
    ) -> Result<Self, String> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let (tx, result) = mpsc::channel();
        thread::Builder::new()
            .name("vault-sync-request".into())
            .spawn(move || {
                if !stop.load(Ordering::Acquire) {
                    let _ = tx.send(f(&stop));
                }
            })
            .map_err(|e| format!("Could not start sync. {e}"))?;
        Ok(Self { cancelled, result })
    }

    fn received(&self) -> Option<Result<T, Failure>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err(Failure::Other("Sync request stopped.".into())))
            }
        }
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct Worker {
    root: String,
    vault: Arc<Vault>,
    out: Out,
    connection: Option<Arc<Config>>,
    unreadable: bool,
    client: Option<Remote>,
    job: Option<Job<Reply>>,
    watch: Option<Job<()>>,
    due: Option<Instant>,
    review: Vec<Review>,
    status: String,
    visible: bool,
    screen: Screen,
}

pub fn run(root: String, vault: Arc<Vault>, rx: Receiver<Command>, out: Out) {
    if root.is_empty()
        || !vault
            .root()
            .is_ok_and(|p| p.to_str() == Some(root.as_str()))
    {
        let _ = out.send(Event::Error(
            "Open a local folder before starting vault sync.".into(),
        ));
        return;
    }
    let settings = Config::load(&root);
    let mut worker = Worker {
        root,
        vault,
        out,
        unreadable: settings.is_err(),
        connection: settings.ok().flatten().map(Arc::new),
        client: None,
        job: None,
        watch: None,
        due: None,
        review: vec![],
        status: String::new(),
        visible: false,
        screen: Screen::Home,
    };
    worker.activate();
    loop {
        // Commands take priority over completed requests, especially Stop,
        // Pause and Disconnect. No timed wakeups while disconnected or paused.
        let cmd = match rx.try_recv() {
            Ok(command) => command,
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {
                worker.advance();
                let Some(delay) = worker.timeout() else {
                    match rx.recv() {
                        Ok(command) => {
                            if !worker.command(command) {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                    continue;
                };
                match rx.recv_timeout(delay) {
                    Ok(command) => command,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        };
        if !worker.command(cmd) {
            break;
        }
    }
}

impl Worker {
    fn command(&mut self, cmd: Command) -> bool {
        match cmd {
            Command::Stop => return false,
            Command::FinishSync => {
                // A close immediately after editing enqueues Changed before this
                // command. Give it one bounded chance to reach the server. Never
                // wait for a long poll or an offline retry. The local Markdown
                // and acknowledged baseline survive even if the deadline expires.
                let until = Instant::now() + Duration::from_secs(2);
                while self.active()
                    && Instant::now() < until
                    && (self.job.is_some() || self.due.is_some_and(|due| due <= Instant::now()))
                {
                    self.advance();
                    if self.job.is_some() {
                        thread::sleep(Duration::from_millis(20));
                    }
                }
                return false;
            }
            Command::Open => {
                self.visible = true;
                self.home();
            }
            Command::Close => {
                self.visible = false;
                self.home();
            }
            Command::Changed if self.active() => {
                // This event follows a durable, already debounced local write.
                // One request may run at a time. Additional edits queue a fresh scan.
                self.schedule(0);
                if self.status == "Vault synchronized" || self.status == "Shared notes synchronized"
                {
                    self.status("Vault changes pending");
                }
            }
            Command::Action(id, fields) if self.visible => {
                if let Err(error) = self.action(&id, fields) {
                    let _ = self.out.send(Event::Error(error));
                }
            }
            _ => {}
        }
        true
    }

    fn home(&mut self) {
        if self.connection.is_none() {
            self.job = None;
            self.client = None;
        }
        self.screen = Screen::Home;
        self.show();
    }

    fn status(&mut self, message: &str) {
        self.status = message.to_owned();
        let _ = self.out.send(Event::Status(self.status.clone()));
        if matches!(&self.screen, Screen::Home) {
            self.show();
        }
    }

    fn active(&self) -> bool {
        self.connection.as_ref().is_some_and(|cfg| !cfg.paused)
    }

    fn schedule(&mut self, millis: u64) {
        self.due = Some(Instant::now() + Duration::from_millis(millis));
    }

    fn activate(&mut self) {
        self.job = None;
        self.watch = None;
        self.due = None;
        self.review.clear();
        self.screen = Screen::Home;
        if self.active() {
            self.schedule(0);
            self.status("Checking vault…");
        } else {
            self.client = None;
            if self.unreadable {
                self.status("Vault sync unavailable · check settings");
            } else if self.connection.is_some() {
                self.status("Vault sync paused");
            } else {
                self.status("");
            }
        }
    }

    fn action(&mut self, id: &str, fields: Fields) -> Result<(), String> {
        match id {
            "back" => self.home(),
            "preview" if self.connection.is_none() && !self.unreadable && self.job.is_none() => {
                let server = Server::new(
                    fields.get("endpoint").map_or("", String::as_str),
                    fields.get("key").map_or("", String::as_str),
                )?;
                let remote = self.remote()?;
                let vault = self.vault.clone();
                self.job = Some(Job::start(move |_| {
                    remote.preview(server, &vault).map(Reply::Preview)
                })?);
                self.show();
            }
            "enable" => {
                let Screen::Preview(ref preview) = self.screen else {
                    return Ok(());
                };
                if local_notes(self.vault.snapshot()?) != preview.input {
                    self.home();
                    return Err("Local notes changed. Review the vault again.".into());
                }
                if enabled(&self.root) {
                    return Err("This folder already has a connection. Reopen it first.".into());
                }
                let cfg = Config {
                    root: self.root.clone(),
                    server: preview.server.clone(),
                    id: preview.id.clone(),
                    paused: false,
                    base: Default::default(),
                    links: None,
                };
                cfg.save()?;
                self.connection = Some(Arc::new(cfg));
                self.activate();
            }
            "pause" | "resume" if self.connection.is_some() => {
                let cfg = Arc::make_mut(self.connection.as_mut().unwrap());
                let pause = id == "pause";
                if cfg.paused == pause {
                    return Ok(());
                }
                cfg.paused = pause;
                if let Err(e) = cfg.save() {
                    cfg.paused = !pause;
                    return Err(e);
                }
                self.activate();
            }
            "disconnect" => {
                self.screen = Screen::Disconnect;
                self.show();
            }
            "forget" if matches!(self.screen, Screen::Disconnect) => {
                config::forget(&self.root)?;
                self.connection = None;
                self.unreadable = false;
                self.activate();
            }
            "now" if self.active() => self.start(None)?,
            "local" | "server" if self.active() => {
                let Screen::Compare(ref item) = self.screen else {
                    return Ok(());
                };
                let decision = Decision {
                    item: item.clone(),
                    use_local: id == "local",
                };
                self.start(Some(decision))?;
                self.home();
            }
            _ if id.starts_with("review/") && self.active() => {
                let path = &id["review/".len()..];
                let item = self
                    .review
                    .iter()
                    .find(|r| r.remote.path == path)
                    .ok_or("The note changed. Refresh before reviewing it.")?;
                self.screen = Screen::Compare(item.clone());
                self.show();
            }
            _ => {}
        }
        Ok(())
    }

    fn remote(&mut self) -> Result<Remote, String> {
        if self.client.is_none() {
            self.client = Some(Remote::new().map_err(|e| e.message())?);
        }
        Ok(self.client.as_ref().unwrap().clone())
    }

    fn start(&mut self, decision: Option<Decision>) -> Result<(), String> {
        if self.job.is_some() {
            return Err("Sync is in progress. Try again shortly.".into());
        }
        let Some(cfg) = self.connection.clone().filter(|cfg| !cfg.paused) else {
            return Ok(());
        };
        let remote = self.remote()?;
        let vault = self.vault.clone();
        self.job = Some(Job::start(move |cancelled| {
            remote
                .sync(&cfg, &vault, decision, cancelled)
                .map(Reply::Synced)
        })?);
        self.due = None;
        self.status("Checking vault…");
        Ok(())
    }

    fn listen(&mut self, cursor: Option<String>) -> Result<(), String> {
        if self.watch.is_some() || self.due.is_some() {
            return Ok(());
        }
        let Some(cursor) = cursor.filter(|s| !s.is_empty()) else {
            self.schedule(3500);
            return Ok(());
        };
        let Some(cfg) = self.connection.as_ref() else {
            return Ok(());
        };
        let server = cfg.server.clone();
        let remote = self.remote()?;
        self.watch = Some(Job::start(move |cancelled| {
            while !cancelled.load(Ordering::Acquire) {
                if remote.wait(&server, cursor.clone())? {
                    break;
                }
                // A proxy can return early. Avoid spinning on empty responses.
                thread::sleep(Duration::from_millis(250));
            }
            Ok(())
        })?);
        Ok(())
    }

    fn apply(&mut self, update: Update) -> Result<(), String> {
        let Some(connection) = self.connection.as_mut() else {
            return Ok(());
        };
        if connection.paused {
            return Ok(());
        }
        let mut plan = update.plan;
        if let Some(links) = &connection.links {
            for change in &mut plan.pull {
                if let Some(local) = links.get(&change.path) {
                    change.path.clone_from(local);
                } else if !plan.copied || change.before.is_some() {
                    return Err("Outside the selected notes.".into());
                }
            }
        }
        if !plan.pull.is_empty() {
            // Vault compares each expected body under its journal lock. Local
            // removals use the same recoverable Trash as the editor.
            self.vault.apply(plan.pull)?;
            let _ = self.out.send(Event::Rescan);
        }
        if connection.base != plan.next {
            let cfg = Arc::make_mut(connection);
            let previous = std::mem::replace(&mut cfg.base, plan.next);
            if let Err(error) = cfg.save() {
                cfg.base = previous;
                return Err(error);
            }
        }
        let scoped = connection.links.is_some();
        self.review = plan.review;
        if plan.copied {
            self.schedule(650);
        }
        if !self.review.is_empty() {
            self.status(&format!("Vault sync · {} to review", self.review.len()));
        } else if self.due.is_some() {
            self.status("Vault changes pending");
        } else {
            self.status(if scoped {
                "Shared notes synchronized"
            } else {
                "Vault synchronized"
            });
        }
        self.listen(update.cursor)
    }

    fn failure(&mut self, error: Failure) {
        self.watch = None;
        if matches!(error, Failure::Access) {
            self.due = None;
            if let Some(connection) = &mut self.connection {
                let cfg = Arc::make_mut(connection);
                cfg.paused = true;
                if let Err(e) = cfg.save() {
                    self.status(&format!("Vault sync paused for this session. {e}"));
                    return;
                }
            }
        } else {
            self.schedule(10_000);
        }
        if matches!(error, Failure::Offline) {
            self.status("Offline · vault sync will retry");
        } else {
            self.status(&error.message());
        }
    }

    fn advance(&mut self) {
        if let Some(result) = self.job.as_ref().and_then(Job::received) {
            self.job = None;
            match result {
                Ok(Reply::Preview(preview)) => {
                    self.screen = Screen::Preview(preview);
                    self.show();
                }
                Ok(Reply::Synced(update)) => {
                    if let Err(error) = self.apply(update) {
                        self.failure(error.into());
                    }
                }
                Err(error) if self.connection.is_none() => {
                    self.home();
                    let _ = self.out.send(Event::Error(error.message()));
                }
                Err(error) => self.failure(error),
            }
        }
        if let Some(result) = self.watch.as_ref().and_then(Job::received) {
            self.watch = None;
            if self.due.is_none() {
                self.schedule(if result.is_ok() { 120 } else { 3500 });
            }
        }
        if self.job.is_none() && self.due.is_some_and(|due| due <= Instant::now()) {
            self.due = None;
            if let Err(error) = self.start(None) {
                self.failure(error.into());
            }
        }
    }

    fn timeout(&self) -> Option<Duration> {
        if self.job.is_some() {
            return Some(Duration::from_millis(55));
        }
        let due = self
            .due
            .map(|at| at.saturating_duration_since(Instant::now()));
        if self.watch.is_some() {
            let check = Duration::from_millis(220);
            Some(due.unwrap_or(check).min(check))
        } else {
            due
        }
    }
}
