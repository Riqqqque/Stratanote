use super::{Event, Preview, Review, Screen, Worker};
use crate::panel::{
    Item::{self, *},
    Page,
};

fn back() -> Item {
    Button("back".into(), "Back".into())
}

fn preview(root: &str, view: &Preview) -> Vec<Item> {
    let plan = &view.plan;
    let mut items = vec![
        Label(format!("{} ↔ {}", root, view.server.endpoint)),
        Text("All current and future Markdown notes in this folder will sync. The server stores plaintext and revision history. Existing friend and agent grants still apply to those paths. New notes stay private until shared.".into()),
        Label(format!("{} local notes · {} uploads · {} downloads · {} to review",
            view.input.len(), plan.push.len(), plan.pull.len(), plan.review.len())),
    ];
    let mut rows = Vec::new();
    rows.extend(plan.push.iter().map(|n| format!("Upload · {}", n.path)));
    rows.extend(plan.pull.iter().map(|n| format!("Download · {}", n.path)));
    rows.extend(
        plan.review
            .iter()
            .map(|r| format!("Review · {}", r.remote.path)),
    );
    if !rows.is_empty() {
        items.push(Code(rows.join("\n")));
    }
    items.push(Primary("enable".into(), "Enable two-way sync".into()));
    items.push(back());
    items
}

fn compare(item: &Review) -> Vec<Item> {
    let mut items = vec![
        Label(item.remote.path.clone()),
        Label("This device".into()),
        match &item.local {
            Some(text) => Code(text.clone()),
            None => Text("Deleted on this device".into()),
        },
        Label(format!("Server · revision {}", item.remote.rev)),
        match &item.remote.text {
            Some(text) => Code(text.clone()),
            None => Text("Deleted on the server".into()),
        },
        Text("Changing a server note creates a revision. Removing it revokes grants and cancels affected invitations.".into()),
    ];
    items.push(if item.local.is_none() {
        Danger("local".into(), "Remove server note".into())
    } else {
        Button("local".into(), "Use local text on server".into())
    });
    items.push(if item.remote.text.is_none() {
        Danger("server".into(), "Move local note to Trash".into())
    } else if item.local.is_none() {
        Button("server".into(), "Restore from server".into())
    } else {
        Button(
            "server".into(),
            "Use server text and keep a synced local copy".into(),
        )
    });
    items.push(back());
    items
}

impl Worker {
    pub(super) fn show(&self) {
        if !self.visible {
            return;
        }
        let root = self.root.strip_prefix(r"\\?\").unwrap_or(&self.root);
        let items = match &self.screen {
            Screen::Disconnect => vec![
                Label(root.to_owned()),
                Text("Forget this connection and its local sync history? Files on both sides will remain. Existing grants continue to apply.".into()),
                Danger("forget".into(), "Disconnect".into()),
                back(),
            ],
            Screen::Compare(item) => compare(item),
            Screen::Preview(view) => preview(root, view),
            Screen::Home => self.settings(root),
        };
        let _ = self.out.send(Event::Show(Page::new("Vault sync", items)));
    }

    fn settings(&self, root: &str) -> Vec<Item> {
        let mut items = Vec::new();
        if self.unreadable {
            items.push(Label(root.to_owned()));
            items.push(Text("The saved owner connection could not be opened. Disconnect to review this folder again.".into()));
        } else if let Some(cfg) = &self.connection {
            items.push(Label(root.to_owned()));
            items.push(Text(cfg.server.endpoint.clone()));
            if let Some(links) = &cfg.links {
                items.push(Text(
                    "Only these notes sync. Other files in this project stay private.".into(),
                ));
                for (remote, local) in links {
                    items.push(Label(format!("{local} ↔ {remote}")));
                }
            }
            items.push(Text(self.status.clone()));
            if cfg.paused {
                items.push(Primary("resume".into(), "Resume sync".into()));
            } else {
                if self.job.is_none() {
                    items.extend(self.review.iter().map(|item| {
                        Button(
                            format!("review/{}", item.remote.path),
                            format!("Review · {}", item.remote.path),
                        )
                    }));
                    items.push(Primary("now".into(), "Sync now".into()));
                }
                items.push(Button("pause".into(), "Pause sync".into()));
            }
        } else if self.job.is_some() {
            items.push(Text(
                "Checking access and reading the server’s notes…".into(),
            ));
            items.push(Button("back".into(), "Cancel".into()));
            return items;
        } else {
            items.extend([
                Text("Connect this folder to your own Stratanote server. The next step checks access and previews changes without uploading files.".into()),
                Input("endpoint".into(), "Trusted sync server".into(), String::new(), false),
                Input("key".into(), "Owner key".into(), String::new(), true),
                Primary("preview".into(), "Review vault".into()),
            ]);
            return items;
        }
        items.push(Button("disconnect".into(), "Disconnect…".into()));
        items
    }
}
