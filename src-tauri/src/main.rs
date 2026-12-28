#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod backup;
mod protection;
mod storage;
mod updates;
use serde_json::{json, Value};
use std::{env, time::Duration};
use tauri::{WebviewUrl, WebviewWindowBuilder};

#[tauri::command]
async fn request(
    endpoint: String,
    action: String,
    body: Value,
    token: Option<String>,
) -> Result<Value, Value> {
    let err = |s: &str| json!({"error":s});
    let mut url = reqwest::Url::parse(&endpoint).map_err(|_| err("Invalid server address"))?;
    if !(url.scheme() == "https"
        || (url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))))
        || url.path() != "/"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !action
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || b == b'-' || b == b'_')
    {
        return Err(err("Use an HTTPS server origin or local loopback address"));
    }
    url.set_path(&format!("/api/{action}"));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(18))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| err("Network unavailable"))?;
    let mut req = client.post(url).json(&body);
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let res = req.send().await.map_err(|_| err("Server unreachable"))?;
    let status = res.status();
    let mut data = res
        .json::<Value>()
        .await
        .map_err(|_| err("Invalid server response"))?;
    if status.is_success() {
        Ok(data)
    } else {
        if data.is_object() {
            data["status"] = json!(status.as_u16());
        }
        Err(data)
    }
}
#[tauri::command]
fn fixture() -> Option<String> {
    env::var("STRATANOTE_TEST_VAULT")
        .ok()
        .map(|_| env::var("STRATANOTE_SCENE").unwrap_or_default())
}
fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::Pending::default())
        .manage(storage::Vault::default())
        .manage(backup::Destination::default())
        .setup(|app| {
            let mut w = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("Stratanote")
                .theme(Some(tauri::Theme::Dark))
                .inner_size(1360., 820.)
                .min_inner_size(760., 480.);
            if fixture().is_some() {
                w = w
                    .position(-12000., -12000.)
                    .focused(false)
                    .skip_taskbar(true)
                    .data_directory(env::temp_dir().join("StratanoteTestProfile"));
            }
            w.build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            updates::update_configured,
            updates::check_update,
            updates::stage_update,
            updates::install_update,
            storage::open_vault,
            storage::scan,
            storage::apply,
            storage::trash,
            storage::restore,
            backup::choose_backup_folder,
            backup::archive_action,
            request,
            fixture,
            protection::protect,
            protection::unprotect
        ])
        .run(tauri::generate_context!())
        .expect("Could not start Stratanote");
}
