//! Photo imports never change the source. Local notes use immutable, content-
//! addressed files. Shared notes carry the same small preview in the Markdown.
use crate::{
    draw::{Canvas, Rect},
    storage::{reparse, valid_note_name, Vault},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{codecs::jpeg::JpegEncoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Cursor, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const IMPORT_LIMIT: usize = 24 * 1024 * 1024;
const DECODE_LIMIT: u64 = 128 * 1024 * 1024;
const PACKED_LIMIT: usize = 512 * 1024;
const EDGE: u32 = 960;
const INVALID: &str = "Choose a smaller PNG, JPEG, BMP or WebP image.";
const UNSAFE: &str = "Use a regular Attachments folder inside this notebook.";

pub fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    read_bounded(File::open(path).map_err(|e| e.to_string())?, IMPORT_LIMIT)
}

fn read_bounded(file: File, limit: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err(INVALID.into());
    }
    Ok(bytes)
}

pub fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    if bytes.len() > IMPORT_LIMIT {
        return Err(INVALID.into());
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| INVALID)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(DECODE_LIMIT);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| INVALID)?;
    if decoder.total_bytes() > DECODE_LIMIT {
        return Err(INVALID.into());
    }
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| INVALID)?;
    if let Some(value) = orientation {
        image.apply_orientation(value);
    }
    Ok(image)
}

fn pack(mut image: DynamicImage) -> Result<(&'static str, Vec<u8>), String> {
    let edge = image.width().max(image.height());
    if image.width().min(image.height()) == 0
        || edge > 8192
        || image.as_bytes().len() as u64 > DECODE_LIMIT
    {
        return Err(INVALID.into());
    }
    if edge > EDGE {
        image = image.thumbnail(EDGE, EDGE);
    }
    // Re-encode every import. In particular, GPS and camera metadata stay out
    // of shared notebooks. Keep text and transparent screenshots lossless.
    let mut packed = Vec::new();
    let alpha = image.color().has_alpha() && image.to_rgba8().pixels().any(|p| p[3] != 255);
    loop {
        packed.clear();
        image
            .write_to(&mut Cursor::new(&mut packed), ImageFormat::Png)
            .map_err(|_| INVALID)?;
        if packed.len() <= PACKED_LIMIT {
            return Ok(("png", packed));
        }
        if !alpha {
            packed.clear();
            JpegEncoder::new_with_quality(&mut packed, 88)
                .encode_image(&image.to_rgb8())
                .map_err(|_| INVALID)?;
            if packed.len() <= PACKED_LIMIT {
                return Ok(("jpeg", packed));
            }
        }
        let size = image.width().max(image.height()) / 2;
        if size < 64 {
            return Err(INVALID.into());
        }
        image = image.thumbnail(size, size);
    }
}

// Pin both directories without FILE_SHARE_DELETE for the duration of an
// attachment operation. Open final components without following reparse points.
fn regular(path: &Path, directory: bool) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        options
            .share_mode(3)
            .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS);
    }
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if reparse(&meta)
        || if directory {
            !meta.is_dir()
        } else {
            !meta.is_file()
        }
    {
        return Err(UNSAFE.into());
    }
    let file = options.open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if reparse(&meta) || meta.is_dir() != directory {
        return Err(UNSAFE.into());
    }
    Ok(file)
}

fn folder(root: &str, create: bool) -> Result<(PathBuf, File, File), String> {
    let path = Vault::pinned(root)?.root()?;
    let parent = regular(&path, true)?;
    let path = path.join("Attachments");
    if create {
        match fs::create_dir(&path) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.to_string()),
            _ => {}
        }
    }
    let dir = regular(&path, true)?;
    if fs::canonicalize(&path).map_err(|e| e.to_string())? != path {
        return Err(UNSAFE.into());
    }
    Ok((path, parent, dir))
}

pub fn markdown(root: &str, note: &str, image: DynamicImage) -> Result<String, String> {
    store(root, note, pack(image)?)
}

fn store(root: &str, note: &str, (kind, packed): (&str, Vec<u8>)) -> Result<String, String> {
    if root.is_empty() {
        return Ok(format!(
            "![Photo](data:image/{kind};base64,{})",
            STANDARD.encode(packed)
        ));
    }
    if !valid_note_name(note) {
        return Err("Choose a note first.".into());
    }
    let (dir, _parent, _guard) = folder(root, true)?;
    let name = format!("{:x}.{kind}", Sha256::digest(&packed));
    let dest = dir.join(&name);
    match File::create_new(&dest) {
        Ok(mut file) => {
            if let Err(err) = file.write_all(&packed).and_then(|_| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(&dest);
                return Err(err.to_string());
            }
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            if read_bounded(regular(&dest, false)?, PACKED_LIMIT)? != packed {
                return Err(
                    "Attachment changed on disk. Kept both the photo and note untouched.".into(),
                );
            }
        }
        Err(e) => return Err(e.to_string()),
    }
    let prefix = "../".repeat(note.matches('/').count());
    Ok(format!("![Photo]({prefix}Attachments/{name})"))
}

// The optional image title is valid CommonMark. Outside Stratanote the
// photo still renders even when the viewer ignores the horizontal position.
fn parts(text: &str) -> Option<(&str, u16)> {
    let body = text.trim_end().strip_suffix(')')?;
    if !body.trim_start().starts_with("![") {
        return None;
    }
    if let Some((image, value)) = body.rsplit_once(" \"stratanote-x:") {
        let offset = value.strip_suffix('"')?.parse::<u16>().ok()?;
        return (offset <= 10000).then_some((image, offset));
    }
    Some((body, 0))
}

fn target(text: &str) -> Option<&str> {
    let (body, _) = parts(text)?;
    let (_, url) = body.trim_start().strip_prefix("![")?.split_once("](")?;
    Some(url)
}

pub fn offset(text: &str) -> f32 {
    parts(text).map_or(0., |(_, x)| f32::from(x) / 10000.)
}

pub fn positioned(text: &str, fraction: f32) -> String {
    let Some((body, _)) = parts(text) else {
        return text.into();
    };
    let tail = &text[text.trim_end().len()..];
    let x = (fraction.clamp(0., 1.) * 10000.).round() as u16;
    if x == 0 {
        format!("{body}){tail}")
    } else {
        format!("{body} \"stratanote-x:{x}\"){tail}")
    }
}

/// Decode one at a time and validate the whole drop before writing assets.
/// The note itself is changed only once, after all imports succeed.
pub fn import_drop(
    root: &str,
    note: &str,
    paths: &[PathBuf],
    column: f32,
    x: f32,
) -> Result<String, String> {
    let mut prepared = Vec::new();
    let mut total = 0;
    for path in paths {
        let image = decode(&read_bounded(regular(path, false)?, IMPORT_LIMIT)?)?;
        let packed = pack(image)?;
        total += packed.1.len().div_ceil(3) * 4 + 128;
        if total > 16 * 1024 * 1024 {
            return Err("Drop these photos in smaller groups.".into());
        }
        let (w, h) = preview_reader(&packed.1)
            .and_then(|r| r.into_dimensions().ok())
            .ok_or(INVALID)?;
        let width = fitted(w, h, column).0;
        let fraction = if column - width > 1. {
            (x - width * 0.5) / (column - width)
        } else {
            0.
        };
        prepared.push((packed, fraction));
    }
    let mut result = String::new();
    for (packed, fraction) in prepared {
        if !result.is_empty() {
            result.push('\n')
        }
        result.push_str(&positioned(&store(root, note, packed)?, fraction));
    }
    Ok(result)
}

fn attachment(url: &str) -> Option<&str> {
    // Never join a Markdown path to the filesystem. A move to another folder
    // can leave old ../ prefixes. Resolve only the generated digest at root.
    let name = url.trim_start_matches("../").strip_prefix("Attachments/")?;
    let (hash, extension) = name.split_once('.')?;
    (hash.len() == 64
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(extension, "png" | "jpeg"))
    .then_some(name)
}

/// Materialize previews only for an explicitly requested, standalone copy.
/// Never rewrite the local note or send an arbitrary file named in Markdown.
pub fn share_copy(root: &str, text: &str) -> Result<String, String> {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    if !text.contains("Attachments/") {
        return Ok(text.to_owned());
    }
    let mut copy = String::with_capacity(text.len());
    let mut last = 0;
    let parser = Parser::new_ext(text, Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    for (event, range) in parser.into_offset_iter() {
        if !matches!(event, Event::Start(Tag::Image { .. })) || range.start < last {
            continue;
        }
        let line = &text[range.clone()];
        if !line.starts_with("![Photo](")
            || (range.start != 0 && !text[..range.start].ends_with('\n'))
            || (range.end != text.len() && !text[range.end..].starts_with(['\n', '\r']))
            || target(line).and_then(attachment).is_none()
        {
            continue;
        }
        let preview = Preview::load(root, line)
            .ok_or("An attached photo is missing or changed. Restore it before sharing.")?;
        // Decode and re-encode even a digest match. An externally supplied
        // attachment may contain private metadata or trailing file contents.
        let image = preview_reader(&preview.packed)
            .and_then(|reader| reader.decode().ok())
            .ok_or("An attached photo cannot be opened. Replace it before sharing.")?;
        copy.push_str(&text[last..range.start]);
        copy.push_str(&positioned(&markdown("", "", image)?, offset(line)));
        if copy.len().saturating_sub(range.end) > 16 * 1024 * 1024 {
            return Err("These photos are too large to share in one note.".into());
        }
        last = range.end;
    }
    copy.push_str(&text[last..]);
    Ok(copy)
}

fn payload(url: &str) -> Option<&str> {
    url.strip_prefix("data:image/png;base64,")
        .or_else(|| url.strip_prefix("data:image/jpeg;base64,"))
}

pub fn is_photo(text: &str, source: bool) -> bool {
    // A data URI is one object even in source mode. Shaping hundreds of
    // thousands of base64 characters would turn a photo into pages of text.
    target(text).is_some_and(|url| payload(url).is_some() || (!source && attachment(url).is_some()))
}

pub fn source_label(text: &str) -> String {
    let Some(url) = target(text) else {
        return "Embedded photo".into();
    };
    let kind = if url.starts_with("data:image/jpeg;") {
        "jpeg"
    } else {
        "png"
    };
    let kb = payload(url).map_or(0, |data| (data.len() * 3 / 4).div_ceil(1024));
    format!("![Photo](data:image/{kind};base64,… {kb} KiB)")
}

pub struct Preview {
    packed: Vec<u8>,
    key: u64,
    width: u32,
    height: u32,
    failed: AtomicBool,
}

fn preview_reader(bytes: &[u8]) -> Option<ImageReader<Cursor<&[u8]>>> {
    let format = image::guess_format(bytes).ok()?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(EDGE);
    limits.max_image_height = Some(EDGE);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    Some(reader)
}

fn fitted(w: u32, h: u32, column: f32) -> (f32, f32) {
    // Leave horizontal travel even for panoramas in a split editor.
    let available = if column >= 120. {
        column * 0.85
    } else {
        column
    };
    let scale = (available / w as f32).min(340. / h as f32).min(1.);
    (w as f32 * scale, h as f32 * scale)
}

impl Preview {
    pub fn load(root: &str, text: &str) -> Option<Self> {
        let url = target(text)?;
        let packed = if let Some(data) = payload(url) {
            if data.len() > PACKED_LIMIT.div_ceil(3) * 4 {
                return None;
            }
            STANDARD.decode(data).ok()?
        } else {
            let name = attachment(url)?;
            if root.is_empty() {
                return None;
            }
            let (dir, _parent, _guard) = folder(root, false).ok()?;
            let bytes = read_bounded(regular(&dir.join(name), false).ok()?, PACKED_LIMIT).ok()?;
            if !name.starts_with(&format!("{:x}", Sha256::digest(&bytes))) {
                return None;
            }
            bytes
        };
        if packed.len() > PACKED_LIMIT {
            return None;
        }
        let (width, height) = preview_reader(&packed)?.into_dimensions().ok()?;
        if width.min(height) == 0 || width.max(height) > EDGE {
            return None;
        }
        let key = u64::from_le_bytes(Sha256::digest(&packed)[..8].try_into().ok()?) | (1 << 63);
        Some(Self {
            packed,
            key,
            width,
            height,
            failed: AtomicBool::new(false),
        })
    }

    pub fn fit(&self, width: f32) -> (f32, f32) {
        fitted(self.width, self.height, width)
    }

    pub fn paint(&self, c: &Canvas, rect: Rect) -> bool {
        if !self.failed.load(Ordering::Relaxed) {
            c.bitmap(rect, self.key, self.width, self.height, || {
                let Some(image) =
                    preview_reader(&self.packed).and_then(|reader| reader.decode().ok())
                else {
                    self.failed.store(true, Ordering::Relaxed);
                    return vec![];
                };
                let mut pixels = image.into_rgba8().into_raw();
                for rgba in pixels.chunks_exact_mut(4) {
                    rgba.swap(0, 2);
                    let alpha = rgba[3] as u16;
                    for channel in &mut rgba[..3] {
                        *channel = (u16::from(*channel) * alpha / 255) as u8;
                    }
                }
                pixels
            });
        }
        !self.failed.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_photo_reuses_content_and_never_replaces_an_existing_file() {
        let private = std::env::temp_dir().join(format!(
            "stratanote-photo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&private).unwrap();
        let directory = fs::canonicalize(&private).unwrap();
        let root = directory.to_str().unwrap();
        let image = DynamicImage::new_rgb8(31, 17);
        let line = markdown(root, "Trip/Day.md", image.clone()).unwrap();
        assert!(line.starts_with("![Photo](../Attachments/"));
        let positioned_line = positioned(&line, 0.375);
        assert_eq!(positioned(&positioned_line, 0.), line);
        assert_eq!(offset(&positioned_line), 0.375);
        let shared = share_copy(root, &positioned_line).unwrap();
        assert_eq!(offset(&shared), 0.375);
        assert!(shared.starts_with("![Photo](data:image/png;base64,"));
        assert!(Preview::load("", &shared).is_some());
        assert!(Preview::load("", &line).is_none());
        let preview = Preview::load(root, &line).unwrap();
        assert!(fitted(960, 160, 730.).0 < 700.);
        assert_eq!(preview.fit(31.), (31., 17.));
        assert_eq!(preview.fit(15.5), (15.5, 8.5));
        assert_eq!(markdown(root, "Trip/Day.md", image.clone()).unwrap(), line);
        let hidden =
            format!("---\n{line}\n---\n\n~~~\n{line}\n~~~\n\n<!--\n{line}\n-->\n\n    {line}\n\n");
        let note = format!("{hidden}My trip\r\n{line}\r\nEnd.\n");
        let copy = share_copy(root, &note).unwrap();
        assert_eq!(copy.matches("data:image/").count(), 1);
        assert!(copy.starts_with(&format!(
            "{hidden}My trip\r\n![Photo](data:image/png;base64,"
        )));
        assert!(copy.ends_with(")\r\nEnd.\n"));
        assert_eq!(share_copy("", &copy).unwrap(), copy);
        let dir = directory.join("Attachments");
        let file = dir.join(attachment(target(&line).unwrap()).unwrap());
        fs::write(&file, b"external edit").unwrap();
        assert!(share_copy(root, &note).is_err());
        assert!(markdown(root, "Trip/Day.md", image).is_err());
        assert!(Preview::load(root, &line).is_none());
        assert_eq!(fs::read(&file).unwrap(), b"external edit");
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn unsafe_or_oversize_embeds_never_resolve() {
        for url in [
            "https://example.org/photo.png",
            "file:///C:/preview.jpg",
            "data:text/html;base64,MA==",
            "Attachments/../../outside.png",
            "Attachments/CON.png",
            "Attachments/demo.png:other",
            r"\\server\photo.png",
            "Attachments/dir/x.png",
        ] {
            let text = format!("![alt]({url})");
            assert!(!is_photo(&text, false));
            assert!(Preview::load("", &text).is_none());
        }
        assert!(decode(b"This is a note").is_err());
        let line = format!(
            "![Photo](data:image/png;base64,{})",
            "A".repeat(PACKED_LIMIT.div_ceil(3) * 4 + 1)
        );
        assert!(Preview::load("", &line).is_none());
        let mut huge = Vec::new();
        DynamicImage::new_rgba8(961, 1)
            .write_to(&mut Cursor::new(&mut huge), ImageFormat::Png)
            .unwrap();
        let oversized = format!("![Photo](data:image/png;base64,{})", STANDARD.encode(&huge));
        assert!(Preview::load("", &oversized).is_none());
        let line = markdown("", "Note.md", decode(&huge).unwrap()).unwrap();
        assert_eq!(Preview::load("", &line).unwrap().width, EDGE);
    }
}
