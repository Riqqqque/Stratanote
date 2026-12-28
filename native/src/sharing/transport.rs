use super::model::Result;
use reqwest::{blocking::Client, redirect::Policy, Url};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{io::Read, time::Duration};

pub(super) struct Failure {
    pub status: u16,
    pub message: String,
}

impl Failure {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: 400,
            message: message.into(),
        }
    }
}

pub(super) fn parse<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| "Unexpected sharing server response.".into())
}

pub(super) fn key(text: &str) -> Result<String> {
    if text.len() == 43
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        Ok(text.into())
    } else {
        Err("Invalid sharing key.".into())
    }
}

pub(crate) fn origin(input: &str) -> Result<String> {
    let invalid = "Use HTTPS or loopback HTTP with an optional /stratanote path.";
    let input = input.trim();
    // Verify the path exactly as typed, before URL parsing can collapse dot segments.
    let address = input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))
        .ok_or(invalid)?;
    let (host, prefix) = match address.split_once('/') {
        None => (address, ""),
        Some((host, "")) => (host, ""),
        Some((host, "stratanote" | "stratanote/")) => (host, "/stratanote"),
        _ => return Err(invalid.into()),
    };
    if host.is_empty()
        || host.contains(['\\', '@', '?', '#', '%'])
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid.into());
    }
    let url = Url::parse(input).map_err(|_| invalid)?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.host().is_none() || (url.scheme() == "http" && !local) {
        return Err(invalid.into());
    }
    Ok(url.origin().ascii_serialization() + prefix)
}

pub(super) fn invitation(input: &str) -> Result<(String, String)> {
    let (endpoint, code) = input
        .trim()
        .split_once("#invite=")
        .filter(|(base, _)| !base.ends_with(char::is_whitespace))
        .ok_or("Enter a shared note invitation link.")?;
    Ok((origin(endpoint)?, key(code)?))
}

pub(super) fn client() -> Result<Client> {
    Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(14))
        .build()
        .map_err(|_| "Cannot initialize the sharing client.".into())
}

pub(super) fn request(
    client: Client,
    endpoint: &str,
    token: Option<&str>,
    action: &str,
    body: Value,
) -> std::result::Result<Value, Failure> {
    let endpoint = origin(endpoint).map_err(Failure::invalid)?;
    let mut req = client.post(format!("{endpoint}/api/{action}")).json(&body);
    if let Some(token) = token {
        req = req.bearer_auth(key(token).map_err(Failure::invalid)?);
    }
    let offline = || Failure {
        status: 0,
        message: "Server unreachable.".into(),
    };
    let response = req.send().map_err(|_| offline())?;
    let status = response.status();
    // Never include a URL, request body or bearer token in a transport error.
    let mut buf = Vec::new();
    const MAX_BYTES: u64 = 128 * 1024 * 1024;
    response
        .take(MAX_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| offline())?;
    if buf.len() as u64 > MAX_BYTES {
        return Err(Failure::invalid(
            "The sharing server response exceeded 128 MiB.",
        ));
    }
    let value: Value = serde_json::from_slice(&buf).unwrap_or(Value::Null);
    if !status.is_success() {
        let message = value["error"].as_str().unwrap_or("Sharing request failed.");
        return Err(Failure {
            status: status.as_u16(),
            message: message
                .chars()
                .filter(|c| !c.is_control())
                .take(256)
                .collect(),
        });
    }
    if !value.is_object() {
        return Err(Failure::invalid("Unexpected sharing server response."));
    }
    Ok(value)
}

pub(super) fn scan() -> Result<Option<String>> {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Scan invitation QR image")
        .add_filter("QR image", &["png", "jpg", "jpeg", "webp"])
        .pick_file()
    else {
        return Ok(None);
    };
    let file = std::fs::File::open(path).map_err(|_| "Cannot open the QR image.")?;
    let mut bytes = Vec::new();
    const MAX_IMAGE: u64 = 12 * 1024 * 1024;
    file.take(MAX_IMAGE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read the QR image.")?;
    if bytes.len() as u64 > MAX_IMAGE {
        return Err("Choose a QR image smaller than 12 MB.".into());
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "Invalid image.")?;
    reader.limits(crate::platform::image_limits());
    let decoded = reader
        .decode()
        .map_err(|_| "Choose a smaller PNG, JPEG or WebP image.")?;
    scan_image(decoded).map(Some)
}

pub(super) fn clipboard() -> Result<String> {
    scan_image(crate::platform::clipboard_bitmap()?.ok_or("Copy a QR image or use Scan QR image.")?)
}

#[cfg(test)]
pub(super) fn decode_bitmap(bytes: &[u8]) -> Result<String> {
    scan_image(crate::platform::decode_bitmap(bytes)?)
}

fn scan_image(decoded: image::DynamicImage) -> Result<String> {
    let img = if decoded.width().max(decoded.height()) > 1500 {
        decoded.thumbnail(1500, 1500).into_luma8()
    } else {
        decoded.into_luma8()
    };
    decode(img)
}

pub(super) fn decode(img: image::GrayImage) -> Result<String> {
    if img.width() < 21 || img.height() < 21 {
        return Err("Image too small for a QR code.".into());
    }
    let mut image = rqrr::PreparedImage::prepare(img);
    for grid in image.detect_grids() {
        if let Ok((_, link)) = grid.decode() {
            if invitation(&link).is_ok() {
                return Ok(link);
            }
        }
    }
    Err("No Stratanote invitation found in this image.".into())
}
