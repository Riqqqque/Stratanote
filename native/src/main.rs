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
mod workspace;
fn main() {
    platform::run()
}
