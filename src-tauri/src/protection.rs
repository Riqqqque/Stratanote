#[path = "../../native/src/protection.rs"]
mod backend;

#[tauri::command]
pub fn protect(text: String) -> Result<String, String> {
    backend::protect(text)
}

#[tauri::command]
pub fn unprotect(text: String) -> Result<String, String> {
    backend::unprotect(text)
}
