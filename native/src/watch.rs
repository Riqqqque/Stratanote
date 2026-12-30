//! The OS wakes the existing message loop. Each workspace owns its queue so
//! late notifications from an old folder cannot reach the new one.
use crate::{platform, storage};
use notify::{event::ModifyKind, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Batch {
    pub paths: BTreeSet<String>,
    pub rescan: bool,
    due: Option<Instant>,
    retries: u8,
}
impl Batch {
    fn record(&mut self, root: &Path, event: notify::Result<Event>) -> bool {
        let was_idle = self.due.is_none();
        match event {
            Ok(e) if !e.need_rescan() && !e.paths.is_empty() => {
                for p in e.paths {
                    let Ok(relative) = p.strip_prefix(root) else {
                        self.rescan = true;
                        break;
                    };
                    let Some(s) = relative.to_str() else { continue };
                    let path = s.replace('\\', "/");
                    if path.is_empty() {
                        self.rescan = true;
                        break;
                    }
                    if !path.split('/').all(storage::valid_part) {
                        continue;
                    }
                    // Directory moves can bring an entire subtree in or out.
                    // Ignore routine non-Markdown writes and directory metadata.
                    if !storage::valid_note_name(&path)
                        && !matches!(
                            e.kind,
                            EventKind::Create(_)
                                | EventKind::Remove(_)
                                | EventKind::Modify(ModifyKind::Name(_))
                        )
                    {
                        continue;
                    }
                    if self.paths.len() >= 128 {
                        self.rescan = true;
                        break;
                    }
                    self.paths.insert(path);
                }
            }
            _ => self.rescan = true,
        }
        if was_idle && (self.rescan || !self.paths.is_empty()) {
            self.due = Some(Instant::now() + Duration::from_millis(130));
            return true;
        }
        false
    }
}

pub struct Live {
    _handle: RecommendedWatcher,
    queue: Arc<Mutex<Batch>>,
}
impl Live {
    pub fn start(root: &str) -> notify::Result<Self> {
        let base = PathBuf::from(root);
        let queue = Arc::new(Mutex::new(Batch::default()));
        let pending = queue.clone();
        let mut handle = notify::recommended_watcher(move |event| {
            if pending.lock().unwrap().record(&base, event) {
                platform::notify_service()
            }
        })?;
        handle.watch(Path::new(root), RecursiveMode::Recursive)?;
        Ok(Self {
            _handle: handle,
            queue,
        })
    }
    pub fn pending(&self) -> bool {
        self.queue.lock().unwrap().due.is_some()
    }
    pub fn ready(&self) -> Option<Batch> {
        let mut q = self.queue.lock().unwrap();
        q.due
            .is_some_and(|t| Instant::now() >= t)
            .then(|| std::mem::take(&mut *q))
    }
    pub fn retry(&self, batch: Batch) -> bool {
        if batch.retries >= 3 {
            return false;
        }
        let mut q = self.queue.lock().unwrap();
        q.rescan = true;
        q.retries = batch.retries + 1;
        q.due = Some(Instant::now() + Duration::from_millis(175 << batch.retries));
        true
    }
}
