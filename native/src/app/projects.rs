use super::*;
use std::path::Path;

fn project_name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
}

fn status(path: &str) -> &'static str {
    if crate::sync::scoped(path) {
        "Selected notes shared"
    } else if crate::sync::enabled(path) {
        "Sync configured"
    } else if crate::sync::configured_in_path(Path::new(path)).unwrap_or(true) {
        "Check parent sync"
    } else {
        "Local only"
    }
}

fn new_path(documents: &Path, name: &str) -> Result<String> {
    if !storage::valid_part(name) || name.trim() != name {
        return Err("Enter a project name without slashes or reserved Windows characters.".into());
    }
    let documents = fs::canonicalize(documents).map_err(|e| e.to_string())?;
    let proposed = documents.join(storage::COLLECTION).join(name);
    if crate::sync::configured_in_path(&proposed)? {
        return Err("This location has a sync connection. Open a separate empty folder outside the synced location.".into());
    }
    let path = storage::new_project(&documents, name)?;
    let actual = fs::canonicalize(&path).map_err(|e| e.to_string())?;
    let root = actual.to_str().ok_or("Project path must be Unicode.")?;
    if actual != proposed
        || crate::sync::configured_in_path(&actual)?
        || !storage::load_drafts(root)?.is_empty()
    {
        return Err(
            "This location has earlier settings or drafts. Choose a different project name.".into(),
        );
    }
    Ok(root.to_owned())
}

impl App {
    pub(super) fn remember_project(&mut self) {
        if !self.local() {
            return;
        }
        self.prefs.projects.retain(|p| p != &self.ws.root);
        self.prefs.projects.insert(0, self.ws.root.clone());
    }

    pub(super) fn projects(&mut self) -> Result<()> {
        if !self.ready_to_switch()? {
            return Ok(());
        }
        if self.ws.shared {
            self.show(Form::Projects(vec![]),"Local projects",vec![
                Item::Text("Pause this shared workspace on this device to switch projects. Your access and saved drafts stay here.".into()),
                Item::Primary("pause".into(),"Pause and show projects".into()),
                Item::Button("__close".into(),"Cancel".into())
            ]);
            return Ok(());
        }
        let mut items = vec![
            Item::Primary("create".into(), "New private project".into()),
            Item::Button("pick".into(), "Open existing folder".into()),
        ];
        if self.local() {
            items.push(Item::Label(format!(
                "Current   ·   {}   ·   {}",
                project_name(&self.ws.root),
                status(&self.ws.root)
            )));
            let path = Path::new(&self.ws.root);
            let location = if path
                .parent()
                .is_some_and(|dir| dir.ends_with(storage::COLLECTION))
            {
                format!(
                    "{}  →  {}",
                    storage::COLLECTION,
                    project_name(&self.ws.root)
                )
            } else {
                display_path(&self.ws.root).to_owned()
            };
            items.push(Item::Text(location));
        }
        let paths: Vec<_> = self
            .prefs
            .projects
            .iter()
            .filter(|p| **p != self.ws.root)
            .cloned()
            .collect();
        if !paths.is_empty() {
            items.push(Item::Label("Switch project".into()));
        }
        for (i, path) in paths.iter().enumerate() {
            let name = project_name(path);
            let label = if self
                .prefs
                .projects
                .iter()
                .any(|p| p != path && project_name(p).eq_ignore_ascii_case(name))
            {
                display_path(path)
            } else {
                name
            };
            items.push(Item::Button(
                i.to_string(),
                format!("{label}   ·   {}", status(path)),
            ));
        }
        self.show(Form::Projects(paths), "Projects", items);
        Ok(())
    }

    pub(super) fn project_action(&mut self, id: &str, paths: &[String]) -> Result<()> {
        match id {
            "pause" if self.ws.shared => {
                if !self.ready_to_switch()? {return Ok(())}
                self.send(Service::Sharing,Command::Action("browse_projects".into(),Fields::new()))?;
                if let Some(d)=&mut self.dialog { d.busy=true }
            }
            _ if self.ws.shared=>return Err("Pause shared notes before switching projects.".into()),
            "create"=>self.show(Form::CreateProject,"New private project",vec![
                Item::Input("name".into(),"Project name".into(),String::new(),false),
                Item::Text("Saved in Documents → Stratanote Projects. Starts with a blank note. Stratanote sync is off. Invitations from other projects do not apply.".into()),
                Item::Primary("create".into(),"Create project".into()),
                Item::Button("back".into(),"Back to projects".into())
            ]),
            "pick"=>self.pick_project()?,
            _=>{
                let path=id.parse::<usize>().ok().and_then(|i|paths.get(i)).ok_or("Choose an existing project.")?;
                if self.ready_to_switch()? {self.switch_to(path)?;}
            }
        }
        Ok(())
    }
    pub(super) fn create_project(&mut self, name: &str) -> Result<()> {
        if self.ws.shared {
            return Err("Pause shared notes before creating a private project.".into());
        }
        if !self.ready_to_switch()? {
            return Ok(());
        }
        let root = new_path(&platform::documents()?, name.trim())?;
        self.switch_to(&root)?;
        if self.local() && self.ws.root == root && self.dialog.is_none() {
            self.action("new", "");
        }
        Ok(())
    }
    pub(super) fn pick_project(&mut self) -> Result<()> {
        if self.ws.shared || !self.ready_to_switch()? {
            return Ok(());
        }
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Open a folder of Markdown notes")
            .pick_folder()
        {
            let path = folder.canonicalize().map_err(|e| e.to_string())?;
            self.switch_to(path.to_str().ok_or("Project path must be Unicode.")?)?;
        }
        Ok(())
    }
    fn switch_to(&mut self, root: &str) -> Result<()> {
        if self.ws.root == root {
            self.dismiss();
            return Ok(());
        }
        let ws = Workspace::reopen(root, &self.prefs.active).map_err(|e| {
            format!("Could not open this project. If it moved, use Open existing folder. {e}")
        })?;
        storage::Vault::remember(&ws.root)?;
        self.dismiss();
        // A late shared snapshot must not replace the selected local editor.
        self.workers.remove(&Service::Sharing);
        self.activate_workspace(ws)?;
        self.prefs.save()
    }
}

fn display_path(root: &str) -> &str {
    root.strip_prefix(r"\\?\").unwrap_or(root)
}
