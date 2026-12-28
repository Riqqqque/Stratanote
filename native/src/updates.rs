//! The UI may opt into checking a channel. It never supplies a URL, a key or an installer.
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MANIFEST_LIMIT: u64 = 1024 * 1024;
const PACKAGE_LIMIT: u64 = 256 * 1024 * 1024;

fn valid_repo(repo: &str) -> bool {
    repo.split('/').count() == 2
        && repo.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
}

fn decode(text: &str) -> Result<String, String> {
    STANDARD
        .decode(text.trim())
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .ok_or_else(|| "Invalid update key or signature.".into())
}

fn channel() -> Option<(&'static str, PublicKey)> {
    let repo = option_env!("STRATANOTE_UPDATE_REPO")?.trim();
    let key = option_env!("STRATANOTE_UPDATE_KEY")?;
    if !cfg!(all(windows, target_arch = "x86_64")) || !valid_repo(repo) {
        return None;
    }
    Some((repo, PublicKey::decode(&decode(key).ok()?).ok()?))
}

pub fn configured() -> bool {
    channel().is_some()
}

fn stable(version: &str) -> Option<[u16; 3]> {
    let mut parts = version.split('.');
    let mut values = [0; 3];
    for value in &mut values {
        let part = parts.next()?;
        if !part.bytes().all(|b| b.is_ascii_digit()) || (part.len() > 1 && part.starts_with('0')) {
            return None;
        }
        *value = part.parse().ok()?;
    }
    parts.next().is_none().then_some(values)
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    platforms: Platforms,
}

#[derive(Deserialize)]
struct Platforms {
    #[serde(rename = "windows-x86_64")]
    windows: Asset,
}

#[derive(Deserialize)]
struct Asset {
    url: String,
    signature: String,
}

fn candidate(
    repo: &str,
    current: &str,
    manifest: &[u8],
) -> Result<Option<(String, Asset)>, String> {
    let manifest: Manifest =
        serde_json::from_slice(manifest).map_err(|_| "Invalid Windows update feed.")?;
    let version = manifest.version;
    if stable(&version).ok_or("Unexpected update version.")?
        <= stable(current).ok_or("Invalid installed version.")?
    {
        return Ok(None);
    }
    let asset = manifest.platforms.windows;
    let expected = format!(
        "https://github.com/{repo}/releases/download/v{version}/Stratanote-{version}-x64-setup.exe"
    );
    if asset.url != expected || asset.signature.is_empty() {
        return Err("Unexpected package or release channel.".into());
    }
    Ok(Some((version, asset)))
}

fn download(client: &Client, url: &str, limit: u64) -> Result<Vec<u8>, String> {
    const FAILED: &str = "Update download failed. Check your connection and try again.";
    let start = Instant::now();
    let response = client.get(url).send().map_err(|_| FAILED)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(FAILED.into());
    }
    let expected = response.content_length();
    if expected.is_some_and(|size| size > limit) {
        return Err("Update response is too large.".into());
    }
    let mut reader = response.take(limit + 1);
    let mut content = Vec::new();
    let mut buffer = [0; 32768];
    loop {
        if start.elapsed() > Duration::from_secs(180) {
            return Err("Update download timed out. Try again.".into());
        }
        let n = reader.read(&mut buffer).map_err(|_| FAILED)?;
        if n == 0 {
            break;
        }
        content.extend_from_slice(&buffer[..n]);
    }
    if content.len() as u64 > limit || expected.is_some_and(|size| size != content.len() as u64) {
        return Err("Unexpected update size. Try checking again.".into());
    }
    Ok(content)
}

fn signed_version(comment: &str, expected: &str) -> bool {
    let mut versions = comment
        .split('\t')
        .filter_map(|f| f.strip_prefix("version:"));
    versions.next() == Some(expected) && versions.next().is_none()
}

fn verify(
    key: &PublicKey,
    signature: &Signature,
    version: &str,
    bytes: &[u8],
) -> Result<(), String> {
    if !bytes.starts_with(b"MZ") {
        return Err("Unexpected installer format.".into());
    }
    key.verify(bytes, signature, true)
        .map_err(|_| "Cannot verify the installer signature.")?;
    if !signed_version(signature.trusted_comment(), version) {
        return Err("The signed version does not match the release.".into());
    }
    Ok(())
}

pub struct Update {
    pub version: String,
    bytes: Vec<u8>,
    signature: Signature,
    checked: Instant,
}

/// Call on a worker thread. An interrupted or failed transfer never reaches disk.
pub fn check() -> Result<Option<Update>, String> {
    check_for(CURRENT)
}

fn check_for(current: &str) -> Result<Option<Update>, String> {
    let (repo, key) = channel().ok_or("This build has no release channel.")?;
    let checked = Instant::now();
    let client = Client::builder()
        .https_only(true)
        .user_agent(concat!("Stratanote/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "Cannot initialize the update channel.")?;
    let url = format!("https://github.com/{repo}/releases/latest/download/latest.json");
    let manifest = download(&client, &url, MANIFEST_LIMIT)?;
    let Some((version, asset)) = candidate(repo, current, &manifest)? else {
        return Ok(None);
    };
    let signature =
        Signature::decode(&decode(&asset.signature)?).map_err(|_| "Invalid update signature.")?;
    let bytes = download(&client, &asset.url, PACKAGE_LIMIT)?;
    verify(&key, &signature, &version, &bytes)?;
    Ok(Some(Update {
        version,
        bytes,
        signature,
        checked,
    }))
}

impl Update {
    pub fn expired(&self) -> bool {
        self.checked.elapsed() > MAX_AGE
    }

    /// Consume the package once. After a successful handoff the app must exit.
    pub fn install(self, restart: bool) -> Result<(), String> {
        use std::fs::{self, OpenOptions};
        use std::os::windows::fs::OpenOptionsExt;
        use std::process::Command;

        if self.expired() {
            return Err("This update has expired. Check again before installing.".into());
        }
        let (_, key) = channel().ok_or("This build has no release channel.")?;
        let mut nonce = [0_u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| "Cannot prepare an update file.")?;
        let path =
            std::env::temp_dir().join(format!("Stratanote-update-{}.exe", hex::encode(nonce)));
        const FAILED: &str =
            "Could not start the installer. Check disk space and permissions, then retry.";
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&path)
            .map_err(|_| FAILED)?;
        let written = output
            .write_all(&self.bytes)
            .and_then(|_| output.sync_all());
        drop(output);
        let result = (|| -> Result<(), String> {
            written.map_err(|_| FAILED)?;
            // Deny writes and replacement while rechecking the actual file and creating the process.
            let mut installer = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&path)
                .map_err(|_| FAILED)?;
            let mut bytes = self.bytes;
            let size = bytes.len();
            bytes.clear();
            (&mut installer)
                .take(size as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| FAILED)?;
            if bytes.len() != size {
                return Err(FAILED.into());
            }
            verify(&key, &self.signature, &self.version, &bytes)?;
            let mut command = Command::new(&path);
            command.args(["/S", "/UPDATE"]);
            if restart {
                command.arg("/R");
            }
            command.spawn().map_err(|_| FAILED)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_repo_stable_versions_and_exact_signed_version() {
        assert!(valid_repo("owner/notes-app"));
        for invalid in [
            "", "/repo", "owner/..", "a/b/c", "a/b?", "a/b#x", "a/b%2Fc", "a/",
        ] {
            assert!(!valid_repo(invalid));
        }
        for invalid in [
            "2.3",
            "1.2.3-dev",
            "1.2.3/other",
            "1.2.3+test",
            ".2.3",
            "1.2.65536",
            "1.02.3",
            "1.+2.3",
        ] {
            assert!(stable(invalid).is_none());
        }
        assert!(signed_version(
            "timestamp:1\tversion:1.2.3\tfile:a",
            "1.2.3"
        ));
        for comment in [
            "file:version:1.2.3",
            "version:1.2.30",
            "version:1.2.3\tversion:1.2.2",
            "",
        ] {
            assert!(!signed_version(comment, "1.2.3"));
        }
    }

    #[test]
    fn only_newer_matching_windows_assets_are_staged() {
        let manifest = r#"{"version":"1.10.0","platforms":{"windows-x86_64":{"url":"https://github.com/owner/app/releases/download/v1.10.0/Stratanote-1.10.0-x64-setup.exe","signature":"placeholder"}}}"#;
        assert!(candidate("owner/app", "1.9.9", manifest.as_bytes())
            .unwrap()
            .is_some());
        for current in ["1.10.0", "1.11.0", "2.0.0"] {
            assert!(candidate("owner/app", current, manifest.as_bytes())
                .unwrap()
                .is_none());
        }
        for replacement in ["other/app", "owner/app/", "owner/app?"] {
            assert!(candidate(
                "owner/app",
                "1.0.0",
                manifest.replace("owner/app", replacement).as_bytes()
            )
            .is_err());
        }
        for (from, to) in [
            ("x86_64", "aarch64"),
            ("v1.10.0", "v1.0.0"),
            ("https", "http"),
            ("placeholder", ""),
        ] {
            assert!(
                candidate("owner/app", "1.0.0", manifest.replace(from, to).as_bytes()).is_err()
            );
        }
    }

    #[test]
    #[ignore = "requires public GitHub release and local package"]
    fn verify_live_channel() {
        let expected = std::fs::read(std::env::var("STRATANOTE_PACKAGE").unwrap()).unwrap();
        let offer = check_for("0.0.0").unwrap().expect("no public update");
        assert_eq!(offer.version, CURRENT);
        assert!(
            offer.bytes == expected,
            "published setup differs from tested bytes"
        );
        assert!(
            check().unwrap().is_none(),
            "offered an update to the current client"
        );
    }

    #[test]
    #[ignore = "requires a signed release candidate"]
    fn verify_release_package() {
        let (repo, key) = channel().expect("missing release configuration");
        let path = std::env::var("STRATANOTE_PACKAGE").unwrap();
        let feed = std::fs::read(std::env::var("STRATANOTE_MANIFEST").unwrap()).unwrap();
        assert!(feed.len() as u64 <= MANIFEST_LIMIT);
        let (version, asset) = candidate(repo, "0.0.0", &feed).unwrap().unwrap();
        assert_eq!(version, CURRENT);
        let file = std::fs::read_to_string(format!("{path}.sig")).unwrap();
        assert_eq!(asset.signature, file.trim());
        let signature = Signature::decode(&decode(&file).unwrap()).unwrap();
        let mut bytes = std::fs::read(path).unwrap();
        assert!(bytes.len() as u64 <= PACKAGE_LIMIT);
        verify(&key, &signature, CURRENT, &bytes).unwrap();
        assert!(verify(&key, &signature, "different", &bytes).is_err());
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert!(verify(&key, &signature, CURRENT, &bytes).is_err());
    }
}
