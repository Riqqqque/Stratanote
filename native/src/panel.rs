use std::{collections::BTreeMap, sync::mpsc::Sender};
pub type Fields = BTreeMap<String, String>;
#[derive(Clone, Default)]
pub struct Page {
    pub title: String,
    pub items: Vec<Item>,
}
#[derive(Clone)]
pub enum Item {
    Label(String),
    Text(String),
    Code(String),                                 // readonly multi-line, selectable
    Input(String, String, String, bool),          // id,label,value,secret
    Area(String, String, String),                 // id,label,value
    Check(String, String, bool),                  // id,label,checked. values "1" or "0"
    Select(String, usize, Vec<(String, String)>), // label, active choice, actions
    Picker(String, String, Option<String>),       // action, label, chosen folder
    Button(String, String),                       // id,label
    Primary(String, String),
    Danger(String, String),
    Qr(String), // encode supplied URL locally
}
impl Page {
    pub fn new(title: impl Into<String>, items: Vec<Item>) -> Self {
        Self {
            title: title.into(),
            items,
        }
    }
}
pub enum Command {
    Open,
    GraphNote(String, f32, f32),
    Close, // hide panel only
    Action(String, Fields),
    Edit(String, String, String), // shared only: path, latest text
    FinishSync,                   // allow the last local save to upload on normal exit
    Changed,                      // local vault sync only, rescan via Vault::snapshot() after flush
    Stop,                         // app close or local vault changed; exit worker
}
pub enum Event {
    Show(Page), // if panel still open
    Hide,
    Status(String),
    Working(bool),
    Error(String),
    LinkNote(Box<crate::sync::NoteLink>),
    FocusShared(String, Option<(f32, f32)>),
    Shared(String, bool, bool, Fields, String), // enter/refresh, workspace name, can_edit, map of path->text (drafts included)
    Acknowledged(String, String),
    Local,          // leave shared workspace
    BrowseProjects, // explicit pause completed
    Rescan,         // sync wrote local files
}
// Wake the window only when work arrives or the sender disconnects.
// Field order matters: drop the sender before posting the disconnect wake.
#[derive(Clone)]
pub struct Out(Sender<Event>, OnDisconnect);

#[derive(Clone)]
struct OnDisconnect;

impl Drop for OnDisconnect {
    fn drop(&mut self) {
        crate::platform::notify_service();
    }
}

impl Out {
    pub fn channel() -> (Self, std::sync::mpsc::Receiver<Event>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (Self(tx, OnDisconnect), rx)
    }

    pub fn send(&self, event: Event) -> Result<(), std::sync::mpsc::SendError<Event>> {
        self.0.send(event)?;
        crate::platform::notify_service();
        Ok(())
    }
}
