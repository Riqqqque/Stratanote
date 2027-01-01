#![windows_subsystem = "windows"]
mod app;
mod archive;
mod backups;
mod dialog;
mod draw;
mod editor;
mod graph;
mod icons;
mod links;
mod mcp;
mod panel;
mod photos;
mod platform;
mod protection;
mod providers;
mod settings;
mod sharing;
mod storage;
mod sync;
mod updates;
mod watch;
mod workspace;
fn main() {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    if mode.as_deref() == Some(std::ffi::OsStr::new("--shared-mcp")) {
        if let Some(id) = args.next().and_then(|v| v.into_string().ok()) {
            mcp::run_shared(&id);
        }
        return;
    }
    if mode.as_deref() == Some(std::ffi::OsStr::new("--mcp")) {
        if let Some(file) = args.next() {
            mcp::run(std::path::Path::new(&file));
        }
        return;
    }
    platform::run()
}
