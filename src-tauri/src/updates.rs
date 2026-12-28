use std::time::{Duration, Instant};
use tauri::{async_runtime::Mutex, AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

// Only a release build configured by its distributor can enable the update feed.
// The renderer cannot choose a server, key, package path, bytes, or version.
fn release() -> Option<(&'static str, &'static str)> {
    let repo = option_env!("STRATANOTE_UPDATE_REPO")?.trim();
    let key = option_env!("STRATANOTE_UPDATE_KEY")?.trim();
    (valid_repo(repo) && !key.is_empty() && cfg!(all(windows, target_arch = "x86_64")))
        .then_some((repo, key))
}

fn valid_repo(repo: &str) -> bool {
    let parts: Vec<_> = repo.split('/').collect();
    parts.len() == 2
        && parts.iter().all(|part| {
            !matches!(*part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
}

fn package_url(repo: &str, version: &str) -> Option<String> {
    // Stable x64 releases only. The manifest must point to this exact tag and asset.
    let parts: Vec<_> = version.split('.').collect();
    (parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit())))
        .then(|| format!("https://github.com/{repo}/releases/download/v{version}/Stratanote-{version}-x64-setup.exe"))
}

struct Candidate {
    update: Update,
    bytes: Option<Vec<u8>>,
    checked: Instant,
}

#[derive(Default)]
pub struct Pending(Mutex<Option<Candidate>>);

#[tauri::command]
pub fn update_configured() -> bool {
    release().is_some()
}

#[tauri::command]
pub async fn check_update(
    app: AppHandle,
    pending: State<'_, Pending>,
) -> Result<Option<String>, String> {
    let (repo, key) = release().ok_or("This build has no release channel.")?;
    let mut slot = pending.0.try_lock().map_err(|_| "Already updating.")?;
    *slot = None;
    let url = format!("https://github.com/{repo}/releases/latest/download/latest.json")
        .parse()
        .map_err(|_| "Invalid release channel.")?;
    let updater = app
        .updater_builder()
        .pubkey(key)
        // The updater's manifest timeout is not copied to the download request.
        // Configure both requests, including any asset redirects, in one place.
        .configure_client(|client| {
            client
                .https_only(true)
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(30))
                .timeout(Duration::from_secs(180))
        })
        .endpoints(vec![url])
        .map_err(|_| "Invalid release channel.")?
        .build()
        .map_err(|_| "Cannot initialize the update channel.")?;
    let Some(update) = updater
        .check()
        .await
        .map_err(|_| "Cannot check for updates. Check your connection or try again later.")?
    else {
        return Ok(None);
    };
    let version = update.version.clone();
    if package_url(repo, &version).as_deref() != Some(update.download_url.as_str()) {
        return Err("Unexpected package, version or release channel.".into());
    }
    *slot = Some(Candidate {
        update,
        bytes: None,
        checked: Instant::now(),
    });
    Ok(Some(version))
}

#[tauri::command]
pub async fn stage_update(pending: State<'_, Pending>) -> Result<String, String> {
    let mut slot = pending.0.try_lock().map_err(|_| "Already updating.")?;
    let candidate = slot.as_mut().ok_or("Check for updates first.")?;
    if candidate.bytes.is_none() {
        // The plugin verifies the signature and signed version before returning.
        let bytes = candidate
            .update
            .download(|_, _| {}, || {})
            .await
            .map_err(|_| {
                "The installer could not be downloaded or verified. Try checking again."
            })?;
        if !bytes.starts_with(b"MZ") {
            return Err("Unexpected Windows installer format.".into());
        }
        candidate.bytes = Some(bytes);
    }
    Ok(candidate.update.version.clone())
}

#[tauri::command]
pub async fn install_update(pending: State<'_, Pending>, restart: bool) -> Result<(), String> {
    let mut slot = pending.0.try_lock().map_err(|_| "Already updating.")?;
    // Consume a staged candidate once. A failed handoff requires a fresh
    // check, and dropping the candidate releases the installer bytes.
    let candidate = slot.take().ok_or("Check for updates first.")?;
    if candidate.checked.elapsed() > Duration::from_secs(24 * 60 * 60) {
        return Err("This update check has expired. Check again before installing.".into());
    }
    let bytes = candidate
        .bytes
        .as_ref()
        .ok_or("Download the update first.")?;
    // Install verifies the bytes again and exits on a successful Windows handoff.
    candidate
        .update
        .restart_after_install(restart)
        .install(bytes)
        .map_err(|_| {
            "Could not start the installer. Check disk space and permissions, then retry.".into()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_and_asset_are_fixed() {
        assert!(valid_repo("owner/notes-app"));
        for invalid in [
            "", "/repo", "owner/..", "a/b/c", "a/b?", "a/b#x", "a/b%2Fc", "a/",
        ] {
            assert!(!valid_repo(invalid));
        }
        assert_eq!(package_url("owner/notes", "1.2.3").unwrap(),
            "https://github.com/owner/notes/releases/download/v1.2.3/Stratanote-1.2.3-x64-setup.exe");
        for invalid in ["2.3", "1.2.3-dev", "1.2.3/other", "1.2.3+test", ".2.3"] {
            assert_eq!(package_url("owner/notes", invalid), None);
        }
    }

    /// CI checks the actual installer and adjacent .sig against the embedded key.
    #[test]
    #[ignore = "requires a signed release candidate"]
    fn verify_release_package() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use minisign_verify::{PublicKey, Signature};
        let (_, key) = release().expect("missing release configuration");
        let path = std::env::var("STRATANOTE_PACKAGE").unwrap();
        let decode = |s: &str| String::from_utf8(STANDARD.decode(s.trim()).unwrap()).unwrap();
        let public = PublicKey::decode(&decode(key)).unwrap();
        let signature = Signature::decode(&decode(
            &std::fs::read_to_string(format!("{path}.sig")).unwrap(),
        ))
        .unwrap();
        let mut bytes = std::fs::read(path).unwrap();
        assert!(bytes.starts_with(b"MZ"));
        public.verify(&bytes, &signature, true).unwrap();
        let expected = format!("version:{}", env!("CARGO_PKG_VERSION"));
        assert!(signature
            .trusted_comment()
            .split('\t')
            .any(|s| s == expected));
        bytes[0] ^= 1;
        assert!(public.verify(&bytes, &signature, true).is_err());
    }
}
