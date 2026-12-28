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

fn server(input: &str) -> Result<Url> {
    let invalid = "Use an HTTPS server address or loopback HTTP without a path.";
    let input = input.trim();
    let url = Url::parse(input).map_err(|_| invalid)?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || (local && url.scheme() == "http"))
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.path() != "/"
        || input.contains(['\\', '@'])
        || input.chars().any(char::is_whitespace)
    {
        return Err(invalid.into());
    }
    Ok(url)
}

pub(super) fn origin(input: &str) -> Result<String> {
    let url = server(input)?;
    if url.fragment().is_some() {
        return Err("Enter just the server address.".into());
    }
    Ok(url.origin().ascii_serialization())
}

pub(super) fn invitation(input: &str) -> Result<(String, String)> {
    let url = server(input)?;
    let code = url
        .fragment()
        .and_then(|s| s.strip_prefix("invite="))
        .ok_or("Enter a shared note invitation link.")?;
    Ok((url.origin().ascii_serialization(), key(code)?))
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
    reader.limits(image_limits());
    let decoded = reader
        .decode()
        .map_err(|_| "Choose a smaller PNG, JPEG or WebP image.")?;
    scan_image(decoded).map(Some)
}

fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits
}

pub(super) fn clipboard() -> Result<String> {
    use windows_sys::Win32::System::{
        DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    };
    const CF_DIB: u32 = 8;
    // The clipboard owns this allocation. Copy only the bounded DIB while
    // locked, then release the clipboard before any decoding or network I/O.
    let bytes = unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err("Clipboard busy. Try again.".into());
        }
        let handle = GetClipboardData(CF_DIB);
        let size = if handle.is_null() {
            0
        } else {
            GlobalSize(handle)
        };
        let mut bytes = Vec::new();
        if (1..=128 * 1024 * 1024).contains(&size) {
            let pointer = GlobalLock(handle).cast::<u8>();
            if !pointer.is_null() {
                bytes.extend_from_slice(std::slice::from_raw_parts(pointer, size));
                GlobalUnlock(handle);
            }
        }
        CloseClipboard();
        bytes
    };
    if bytes.is_empty() {
        return Err("Copy a QR image or use Scan QR image.".into());
    }
    decode_bitmap(&bytes)
}

pub(super) fn decode_bitmap(bytes: &[u8]) -> Result<String> {
    use image::{codecs::bmp::BmpDecoder, ImageDecoder};
    let invalid = "Choose a smaller clipboard image.";
    let mut decoder = BmpDecoder::new_without_file_header(std::io::Cursor::new(bytes))
        .map_err(|_| "Cannot read this clipboard image.")?;
    let limits = image_limits();
    if decoder.total_bytes() > limits.max_alloc.unwrap_or_default() {
        return Err(invalid.into());
    }
    decoder.set_limits(limits).map_err(|_| invalid)?;
    let image = image::DynamicImage::from_decoder(decoder).map_err(|_| invalid)?;
    scan_image(image)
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
