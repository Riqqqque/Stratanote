// This adapter and the standalone app use the same persistence and recovery code.
#[path = "../../native/src/storage.rs"]
#[allow(dead_code)] // The WebView has its own unsaved-draft cache.
mod backend;
pub use backend::{restore_fresh, Change, Note, Removed, Vault};
use tauri::State;

#[tauri::command]
pub fn open_vault(state: State<'_, Vault>, mode: String) -> Result<Option<String>, String> {
    state.open(&mode)
}

#[tauri::command]
pub async fn scan(state: State<'_, Vault>) -> Result<Vec<Note>, String> {
    state.snapshot()
}

#[tauri::command]
pub async fn apply(state: State<'_, Vault>, changes: Vec<Change>) -> Result<(), String> {
    state.apply(changes)
}

#[tauri::command]
pub async fn trash(state: State<'_, Vault>) -> Result<Vec<Removed>, String> {
    state.trash()
}

#[tauri::command]
pub async fn restore(state: State<'_, Vault>, id: String) -> Result<(), String> {
    state.restore(&id)
}
