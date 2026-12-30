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
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--mcp")) {
        if let Some(file) = args.next() {
            mcp::run(std::path::Path::new(&file));
        }
        return;
    }
    platform::run()
}
