//! Encrypted archive stores and an independent, explicit plaintext export.
use crate::archive::{is_archive_key, Store, StoreError};
use crate::storage::Note;
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{
    blocking::{Client, RequestBuilder},
    header::{HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, IF_NONE_MATCH},
    redirect, Method, Url,
};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use StoreError::{Exists, Fatal, Retry};

type Remote<T> = Result<T, StoreError>;

fn option<'a>(options: &'a Value, key: &str) -> &'a str {
    options.get(key).and_then(Value::as_str).unwrap_or("")
}

fn bearer(options: &Value) -> Result<String, String> {
    let token = option(options, "token");
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Enter an access token.".into());
    }
    Ok(format!("Bearer {token}"))
}

fn check_key(name: &str) -> Remote<()> {
    if is_archive_key(name) {
        Ok(())
    } else {
        Err(Fatal("Invalid archive object name.".into()))
    }
}

struct Reply {
    status: u16,
    location: Option<String>,
    retry_after: Option<u64>,
    body: Vec<u8>,
}

impl Reply {
    fn json(self) -> Remote<Value> {
        serde_json::from_slice(&self.body)
            .map_err(|_| Fatal("Provider returned invalid JSON.".into()))
    }
}

#[cfg(test)]
type Mock = Box<dyn FnMut(reqwest::blocking::Request) -> Remote<Reply> + Send>;

struct Http {
    provider: &'static str,
    client: Client,
    auth: HeaderValue,
    retry_at: Option<Instant>,
    #[cfg(test)]
    mock: Option<Mock>,
}

impl Http {
    fn new(provider: &'static str, authorization: String) -> Result<Self, String> {
        let mut auth = HeaderValue::from_str(&authorization).map_err(|_| "Invalid credentials.")?;
        auth.set_sensitive(true);
        let client = Client::builder()
            .user_agent("Stratanote")
            .https_only(true)
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|_| "Could not initialize HTTPS.")?;
        Ok(Self {
            provider,
            client,
            auth,
            retry_at: None,
            #[cfg(test)]
            mock: None,
        })
    }

    // Provider response bodies, upload locations and underlying HTTP errors
    // can include private material. Only show the service name and status.
    fn send(&mut self, builder: RequestBuilder, extra: &[u16]) -> Remote<Reply> {
        let request = builder
            .header(AUTHORIZATION, self.auth.clone())
            .build()
            .map_err(|_| Fatal("Could not prepare provider request.".into()))?;
        let service = self.provider;
        // The archive owns retry counts and backoff. Respect a provider's
        // longer Retry-After on the next request, with a bounded wait.
        if let Some(time) = self.retry_at.take() {
            std::thread::sleep(time.saturating_duration_since(Instant::now()));
        }
        #[cfg(test)]
        let reply = (self
            .mock
            .as_mut()
            .expect("No network requests in unit tests"))(request)?;
        #[cfg(not(test))]
        let reply = {
            let unavailable = |_| Retry(format!("{service} connection failed."));
            let response = self.client.execute(request).map_err(unavailable)?;
            Reply {
                status: response.status().as_u16(),
                location: response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
                retry_after: response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok()?.parse().ok()),
                body: response.bytes().map_err(unavailable)?.to_vec(),
            }
        };
        let code = reply.status;
        if (200..300).contains(&code) || extra.contains(&code) {
            return Ok(reply);
        }
        let rate_limit = code == 403 && service == "Google Drive" && {
            let body = String::from_utf8_lossy(&reply.body);
            body.contains("\"rateLimitExceeded\"") || body.contains("\"userRateLimitExceeded\"")
        };
        let hint = if code == 401 {
            " Renew your credentials and retry."
        } else {
            ""
        };
        let message = format!("{service} returned HTTP {code}.{hint}");
        if rate_limit || matches!(code, 408 | 429 | 500 | 502 | 503 | 504) {
            self.retry_at = reply
                .retry_after
                .map(|s| Instant::now() + Duration::from_secs(s.min(5)));
            Err(Retry(message))
        } else {
            Err(Fatal(message))
        }
    }
}

pub fn store(provider: &str, options: &Value) -> Result<Box<dyn Store>, String> {
    match provider {
        "drive" => Ok(Box::new(Drive::new(options)?)),
        "webdav" => Ok(Box::new(WebDav::new(options)?)),
        _ => Err("Choose Google Drive or WebDAV for remote backup.".into()),
    }
}

const FILES: &str = "https://www.googleapis.com/drive/v3/files";
const UPLOAD: &str =
    "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&fields=id";

fn drive_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

struct Drive {
    http: Http,
    folder: String,
    objects: Option<HashMap<String, String>>,
    pending: HashMap<String, String>,
}

impl Drive {
    fn new(options: &Value) -> Result<Self, String> {
        let folder = option(options, "folderId");
        if !drive_id(folder) || folder == "root" {
            return Err("Enter a dedicated Google Drive folder ID.".into());
        }
        Ok(Self {
            http: Http::new("Google Drive", bearer(options)?)?,
            folder: folder.to_owned(),
            objects: None,
            pending: HashMap::new(),
        })
    }

    fn objects(&mut self) -> Remote<&mut HashMap<String, String>> {
        if self.objects.is_none() {
            self.list()?;
        }
        self.objects
            .as_mut()
            .ok_or_else(|| Fatal("Missing Google Drive listing.".into()))
    }

    // Reuse a pre-generated ID if the first upload was committed but the
    // acknowledgement was lost. Drive allows unrelated files with equal names.
    fn reserve(&mut self, name: &str) -> Remote<String> {
        if let Some(id) = self.pending.get(name) {
            return Ok(id.clone());
        }
        let req = self
            .http
            .client
            .get(format!("{FILES}/generateIds?count=1&space=drive"));
        let result = self.http.send(req, &[])?.json()?;
        let id = result["ids"][0]
            .as_str()
            .filter(|s| drive_id(s))
            .ok_or_else(|| Fatal("Google Drive did not reserve an object ID.".into()))?;
        self.pending.insert(name.to_owned(), id.to_owned());
        Ok(id.to_owned())
    }
}

impl Store for Drive {
    fn list(&mut self) -> Remote<Vec<String>> {
        let mut objects = HashMap::new();
        let mut seen = HashSet::new();
        let mut next = String::new();
        let mut url = Url::parse(FILES).expect("constant Drive URL");
        url.query_pairs_mut()
            .append_pair(
                "q",
                &format!("'{}' in parents and trashed = false", self.folder),
            )
            .append_pair("fields", "nextPageToken,incompleteSearch,files(id,name)")
            .append_pair("spaces", "drive")
            .append_pair("pageSize", "1000");
        loop {
            let mut page = url.clone();
            if !next.is_empty() {
                page.query_pairs_mut().append_pair("pageToken", &next);
            }
            let result = self.http.send(self.http.client.get(page), &[])?.json()?;
            if result["incompleteSearch"] == true {
                return Err(Fatal("Incomplete Google Drive listing.".into()));
            }
            for item in result["files"]
                .as_array()
                .ok_or_else(|| Fatal("Invalid Google Drive listing.".into()))?
            {
                let name = option(item, "name");
                if !is_archive_key(name) {
                    continue;
                }
                let id = option(item, "id");
                if !drive_id(id) {
                    return Err(Fatal("Google Drive returned an invalid file ID.".into()));
                }
                if objects.insert(name.to_owned(), id.to_owned()).is_some() {
                    return Err(Fatal(
                        "Duplicate archive objects. Use a dedicated Drive folder with one writer."
                            .into(),
                    ));
                }
            }
            next = option(&result, "nextPageToken").to_owned();
            if next.is_empty() {
                break;
            }
            if !seen.insert(next.clone()) {
                return Err(Fatal("Google Drive repeated a page.".into()));
            }
        }
        let names = objects.keys().cloned().collect();
        self.objects = Some(objects);
        Ok(names)
    }

    fn get(&mut self, name: &str) -> Remote<Option<Vec<u8>>> {
        check_key(name)?;
        let Some(id) = self.objects()?.get(name).cloned() else {
            return Ok(None);
        };
        // Missing access to a previously listed object is a failure, especially
        // for the archive header. Never reinitialize that archive.
        let req = self.http.client.get(format!("{FILES}/{id}?alt=media"));
        Ok(Some(self.http.send(req, &[])?.body))
    }

    fn put(&mut self, name: &str, bytes: &[u8]) -> Remote<()> {
        check_key(name)?;
        if self.objects()?.contains_key(name) {
            return Err(Exists);
        }
        let id = self.reserve(name)?;
        let req = self.http.client.post(UPLOAD)
            .header("X-Upload-Content-Type", "application/octet-stream")
            .header("X-Upload-Content-Length", bytes.len().to_string())
            .json(&json!({"id":id,"name":name,"parents":[self.folder],"mimeType":"application/octet-stream"}));
        let session = self.http.send(req, &[409])?;
        if session.status != 409 {
            let location = session
                .location
                .and_then(|s| Url::parse(&s).ok())
                .filter(|u| {
                    u.scheme() == "https"
                        && u.host_str() == Some("www.googleapis.com")
                        && u.port().is_none()
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.path().starts_with("/upload/drive/")
                        && u.fragment().is_none()
                })
                .ok_or_else(|| Fatal("Invalid Google Drive upload location.".into()))?;
            let req = self
                .http
                .client
                .put(location)
                .header(CONTENT_TYPE, "application/octet-stream")
                .body(bytes.to_vec());
            let upload = self.http.send(req, &[409])?;
            if upload.status != 409 {
                if option(&upload.json()?, "id") != id {
                    return Err(Fatal("Google Drive upload could not be confirmed.".into()));
                }
                self.pending.remove(name);
                self.objects()?.insert(name.to_owned(), id);
                return Ok(());
            }
        }
        self.list()?;
        if self.objects()?.get(name) != Some(&id) {
            return Err(Fatal(
                "Google Drive upload conflict. Refresh and retry.".into(),
            ));
        }
        self.pending.remove(name);
        Err(Exists)
    }
}

struct WebDav {
    http: Http,
    base: Url,
}

impl WebDav {
    fn new(options: &Value) -> Result<Self, String> {
        let mut base = Url::parse(option(options, "endpoint"))
            .map_err(|_| "Enter a WebDAV HTTPS directory URL.")?;
        if base.scheme() != "https"
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err(
                "Use an HTTPS WebDAV directory without embedded credentials, query or fragment."
                    .into(),
            );
        }
        let user = option(options, "username");
        let password = option(options, "password");
        if user.is_empty() || user.contains(':') || password.is_empty() {
            return Err("Enter a WebDAV username and app password.".into());
        }
        if !base.path().ends_with('/') {
            base.path_segments_mut()
                .map_err(|_| "Invalid WebDAV URL.")?
                .push("");
        }
        let basic = STANDARD.encode(format!("{user}:{password}"));
        Ok(Self {
            http: Http::new("WebDAV", format!("Basic {basic}"))?,
            base,
        })
    }

    fn url(&self, name: &str) -> Remote<Url> {
        check_key(name)?;
        self.base
            .join(name)
            .map_err(|_| Fatal("Invalid WebDAV archive location.".into()))
    }

    fn names(&self, bytes: &[u8]) -> Remote<Vec<String>> {
        let invalid = || Fatal("WebDAV did not return a complete directory listing.".into());
        let xml = std::str::from_utf8(bytes).map_err(|_| invalid())?;
        let document = roxmltree::Document::parse(xml).map_err(|_| invalid())?;
        let root = document.root_element();
        if !root.has_tag_name(("DAV:", "multistatus")) {
            return Err(invalid());
        }
        let mut own = false;
        let mut names = HashSet::new();
        for entry in root
            .children()
            .filter(|n| n.has_tag_name(("DAV:", "response")))
        {
            for status in entry
                .descendants()
                .filter(|n| n.has_tag_name(("DAV:", "status")))
            {
                let code = status
                    .text()
                    .and_then(|s| s.split_whitespace().nth(1))
                    .ok_or_else(invalid)?;
                if !code.starts_with('2') {
                    return Err(invalid());
                }
            }
            let href = entry
                .children()
                .find(|n| n.has_tag_name(("DAV:", "href")))
                .and_then(|n| n.text())
                .ok_or_else(invalid)?;
            // Never use returned URLs for authenticated requests. Keep only a
            // single validated archive key from each direct collection child.
            let url = self.base.join(href.trim()).map_err(|_| invalid())?;
            if url.origin() != self.base.origin() {
                continue;
            }
            if url.path().trim_end_matches('/') == self.base.path().trim_end_matches('/') {
                own = true;
            }
            if let Some(name) = url
                .path()
                .strip_prefix(self.base.path())
                .filter(|s| is_archive_key(s))
            {
                names.insert(name.to_owned());
            }
        }
        if !own {
            return Err(invalid());
        }
        Ok(names.into_iter().collect())
    }
}

impl Store for WebDav {
    fn list(&mut self) -> Remote<Vec<String>> {
        let method = Method::from_bytes(b"PROPFIND").expect("constant WebDAV verb");
        let req = self
            .http
            .client
            .request(method, self.base.clone())
            .header("Depth", "1")
            .header(CONTENT_TYPE, "application/xml")
            .body(r#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#);
        let reply = self.http.send(req, &[])?;
        self.names(&reply.body)
    }
    fn get(&mut self, name: &str) -> Remote<Option<Vec<u8>>> {
        let req = self.http.client.get(self.url(name)?);
        let reply = self.http.send(req, &[404])?;
        Ok((reply.status != 404).then_some(reply.body))
    }
    fn put(&mut self, name: &str, bytes: &[u8]) -> Remote<()> {
        let req = self
            .http
            .client
            .put(self.url(name)?)
            .header(IF_NONE_MATCH, "*")
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(bytes.to_vec());
        match self.http.send(req, &[412])?.status {
            201 => Ok(()),
            412 => Err(Exists),
            _ => Err(Fatal(
                "WebDAV did not confirm creation of a new object.".into(),
            )),
        }
    }
}

/// Plaintext export is deliberately not available through the encrypted store interface.
pub fn export_github(options: &Value, notes: &[Note]) -> Result<Value, String> {
    if options["ack"] != true {
        return Err("Confirm that the GitHub export will contain plaintext Markdown.".into());
    }
    let mut http = Http::new("GitHub", bearer(options)?)?;
    github(&mut http, option(options, "repo"), notes)
}

fn github(http: &mut Http, repo: &str, notes: &[Note]) -> Result<Value, String> {
    let (owner, name) = repo.split_once('/').unwrap_or_default();
    let valid = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_');
    if owner.is_empty()
        || !owner.bytes().all(valid)
        || matches!(name, "" | "." | "..")
        || !name.bytes().all(|c| c == b'.' || valid(c))
    {
        return Err("Enter the private GitHub repository as owner/repository.".into());
    }
    if notes.is_empty() {
        return Err("No Markdown notes selected for export.".into());
    }
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| "Cannot create a unique export ID.")?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let id = format!("{time}-{}", hex::encode(nonce));
    let path = format!("Stratanote/{id}");
    let branch = format!("stratanote/{id}");
    let mut seen = HashSet::new();
    let mut tree = Vec::with_capacity(notes.len());
    for note in notes {
        let file = &note.path;
        let lower = file.to_lowercase();
        if !lower.ends_with(".md")
            || !seen.insert(lower)
            || file.split('/').any(|part| {
                part.is_empty()
                    || part.starts_with('.')
                    || part.contains('\\')
                    || part.chars().any(char::is_control)
            })
        {
            return Err("Expected unique relative Markdown paths.".into());
        }
        tree.push(json!({"path":format!("{path}/{file}"),"mode":"100644","type":"blob","content":note.text}));
    }
    let mut api = |suffix: &str, payload: Option<Value>| -> Result<Value, String> {
        let url = format!("https://api.github.com/repos/{repo}{suffix}");
        let req = match payload {
            Some(data) => http.client.post(url).json(&data),
            None => http.client.get(url),
        };
        let req = req
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2026-03-10");
        http.send(req, &[])
            .and_then(Reply::json)
            .map_err(|err| match err {
                Retry(s) | Fatal(s) => s,
                Exists => "The GitHub export already exists.".into(),
            })
    };
    let private = |info: Value| -> Result<u64, String> {
        if info["private"] != true
            || info["visibility"] != "private"
            || !option(&info, "full_name").eq_ignore_ascii_case(repo)
            || info["archived"] == true
            || info["disabled"] == true
        {
            return Err("Export requires an active private GitHub repository.".into());
        }
        info["id"]
            .as_u64()
            .ok_or_else(|| "GitHub did not confirm the destination repository.".into())
    };
    // Visibility can change independently of this client. Check before sending
    // text and before publishing the new branch. Never update an existing ref.
    let repo_id = private(api("", None)?)?;
    let created = api("/git/trees", Some(json!({"tree":tree})))?;
    let tree_id = option(&created, "sha");
    if tree_id.is_empty() || created["truncated"] == true {
        return Err("GitHub did not confirm the export tree.".into());
    }
    let commit = api(
        "/git/commits",
        Some(json!({"message":"Export Markdown notes","tree":tree_id,"parents":[]})),
    )?;
    let sha = option(&commit, "sha");
    if sha.is_empty() {
        return Err("GitHub did not confirm the export commit.".into());
    }
    if private(api("", None)?)? != repo_id {
        return Err("The destination repository changed.".into());
    }
    let reference = format!("refs/heads/{branch}");
    let result = api("/git/refs", Some(json!({"ref":reference,"sha":sha})))?;
    if result["object"]["sha"] != sha || result["ref"] != reference {
        return Err("GitHub did not confirm creation of the export branch.".into());
    }
    Ok(json!({"path":path,"branch":branch,"count":notes.len(),"commit":sha}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::blocking::Request;

    const KEY: &str = "stratanote-1.key";
    const REPO: &str = "sample/private";

    fn reply(status: u16, body: &[u8]) -> Remote<Reply> {
        Ok(Reply {
            status,
            body: body.to_vec(),
            location: None,
            retry_after: None,
        })
    }

    fn json_reply(data: Value) -> Remote<Reply> {
        reply(200, &serde_json::to_vec(&data).unwrap())
    }

    fn payload(request: &Request) -> Value {
        serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap()
    }

    fn drive() -> Drive {
        Drive::new(&json!({"folderId":"folder-a","token":"mock-token"})).unwrap()
    }

    #[test]
    fn drive_listing_is_scoped_and_paginated() {
        let mut drive = drive();
        let mut step = 0;
        drive.http.mock = Some(Box::new(move |req| {
            assert!(req.headers()[AUTHORIZATION].is_sensitive());
            assert_eq!(req.headers()[AUTHORIZATION], "Bearer mock-token");
            assert!(!req.url().as_str().contains("mock-token"));
            assert_eq!(req.method(), Method::GET);
            let query: HashMap<_, _> = req.url().query_pairs().collect();
            step += 1;
            match step {
                1 => {
                    assert_eq!(query["q"], "'folder-a' in parents and trashed = false");
                    json_reply(json!({"nextPageToken":"p+2","files":[{"name":"Extra.md"}]}))
                }
                2 => {
                    assert_eq!(query["pageToken"], "p+2");
                    json_reply(json!({"files":[{"name":KEY,"id":"file-a"}]}))
                }
                3 => {
                    assert_eq!(req.url().path(), "/drive/v3/files/file-a");
                    assert_eq!(query["alt"], "media");
                    reply(200, b"opaque")
                }
                _ => panic!("unexpected request"),
            }
        }));
        assert_eq!(drive.list().unwrap(), [KEY]);
        assert_eq!(
            drive
                .get("version-11111111111111111111111111111111.sn")
                .unwrap(),
            None
        );
        assert_eq!(drive.get(KEY).unwrap(), Some(b"opaque".to_vec()));
        assert!(matches!(drive.put(KEY, b"overwrite"), Err(Exists)));
        assert!(matches!(drive.get("../anything"), Err(Fatal(_))));
    }

    #[test]
    fn drive_reserves_once_on_lost_acknowledgement_and_verifies_the_object() {
        let mut drive = drive();
        let mut step = 0;
        drive.http.mock = Some(Box::new(move |req| {
            step += 1;
            match step {
                1 => json_reply(json!({"files":[]})),
                2 => {
                    assert!(req.url().path().ends_with("/generateIds"));
                    json_reply(json!({"ids":["file-a"]}))
                }
                3 | 5 => {
                    assert_eq!(req.method(), Method::POST);
                    assert_eq!(req.url().as_str(), UPLOAD);
                    let meta = payload(&req);
                    assert_eq!(meta["id"], "file-a");
                    assert_eq!(meta["parents"], json!(["folder-a"]));
                    assert_eq!(meta["name"], KEY);
                    if step == 5 {
                        return reply(409, b"");
                    }
                    Ok(Reply {
                        status: 200,
                        body: vec![],
                        location: Some("https://www.googleapis.com/upload/drive/file-a".into()),
                        retry_after: None,
                    })
                }
                4 => {
                    assert_eq!(req.method(), Method::PUT);
                    assert_eq!(req.body().unwrap().as_bytes().unwrap(), b"opaque");
                    Err(Retry("Lost acknowledgement".into()))
                }
                6 => json_reply(json!({"files":[{"id":"file-a","name":KEY}]})),
                7 => reply(200, b"opaque"),
                _ => panic!("unexpected request"),
            }
        }));
        assert!(matches!(drive.put(KEY, b"opaque"), Err(Retry(_))));
        assert!(matches!(drive.put(KEY, b"opaque"), Err(Exists)));
        assert_eq!(drive.get(KEY).unwrap(), Some(b"opaque".to_vec()));
        assert!(drive.pending.is_empty());
    }

    #[test]
    fn drive_created_id_is_verified_before_readback() {
        for returned_id in ["reserved", "unexpected"] {
            let mut drive = drive();
            let mut step = 0;
            drive.http.mock = Some(Box::new(move |req| {
                step += 1;
                match step {
                    1 => json_reply(json!({"files":[]})),
                    2 => json_reply(json!({"ids":["reserved"]})),
                    3 => Ok(Reply {
                        status: 200,
                        location: Some("https://www.googleapis.com/upload/drive/reserved".into()),
                        body: vec![],
                        retry_after: None,
                    }),
                    4 => json_reply(json!({"id":returned_id})),
                    5 => {
                        assert_eq!(
                            req.url().as_str(),
                            "https://www.googleapis.com/drive/v3/files/reserved?alt=media"
                        );
                        reply(200, b"opaque")
                    }
                    _ => panic!("unexpected request"),
                }
            }));
            let sent = drive.put(KEY, b"opaque");
            if returned_id == "reserved" {
                sent.unwrap();
                assert_eq!(drive.get(KEY).unwrap(), Some(b"opaque".to_vec()));
            } else {
                assert!(matches!(sent, Err(Fatal(_))));
                assert_eq!(drive.get(KEY).unwrap(), None);
            }
        }
    }

    #[test]
    fn drive_rejects_partial_or_ambiguous_results_and_cross_origin_uploads() {
        let mut drive = drive();
        let mut step = 0;
        drive.http.mock = Some(Box::new(move |_| {
            step += 1;
            match step {
                1 => json_reply(json!({"incompleteSearch":true,"files":[]})),
                2 => json_reply(json!({"files":[{"name":KEY,"id":"a"},{"name":KEY,"id":"b"}]})),
                3 => json_reply(json!({"files":[]})),
                4 => json_reply(json!({"ids":["file-a"]})),
                5 => Ok(Reply {
                    status: 200,
                    body: vec![],
                    location: Some("https://other.example.org/upload/drive/file-a".into()),
                    retry_after: None,
                }),
                _ => panic!("unexpected request"),
            }
        }));
        assert!(matches!(drive.list(), Err(Fatal(_))));
        assert!(matches!(drive.list(), Err(Fatal(_))));
        assert!(matches!(drive.put(KEY,b"opaque"), Err(Fatal(s)) if s.contains("upload location")));
    }

    #[test]
    fn webdav_uses_depth_one_and_create_only_writes() {
        let mut dav = WebDav::new(&json!({
            "endpoint":"https://dav.example.org/store", "username":"demo", "password":"mock"
        }))
        .unwrap();
        let mut step = 0;
        dav.http.mock = Some(Box::new(move |req| {
            assert!(req.headers()[AUTHORIZATION].is_sensitive());
            step += 1;
            match step {
                1 => {
                    assert_eq!(req.method().as_str(), "PROPFIND");
                    assert_eq!(req.headers()["Depth"], "1");
                    reply(207, br#"<D:multistatus xmlns:D="DAV:">
                        <D:response><D:href>/store/</D:href></D:response>
                        <D:response><D:href>https://dav.example.org/store/stratanote-1.key</D:href></D:response>
                        <D:response><D:href>/store/sub/stratanote-1.key</D:href></D:response>
                    </D:multistatus>"#)
                }
                2 => reply(404, b""),
                3 | 5 => {
                    assert_eq!(req.method(), Method::PUT);
                    assert_eq!(
                        req.url().as_str(),
                        "https://dav.example.org/store/stratanote-1.key"
                    );
                    assert_eq!(req.headers()[IF_NONE_MATCH], "*");
                    reply(if step == 3 { 201 } else { 412 }, b"")
                }
                4 => reply(200, b"opaque"),
                _ => panic!("unexpected request"),
            }
        }));
        assert_eq!(dav.list().unwrap(), [KEY]);
        assert_eq!(dav.get(KEY).unwrap(), None);
        dav.put(KEY, b"opaque").unwrap();
        assert_eq!(dav.get(KEY).unwrap(), Some(b"opaque".to_vec()));
        assert!(matches!(dav.put(KEY, b"overwrite"), Err(Exists)));
        assert!(dav.names(br#"<multistatus xmlns="DAV:"><response><href>/store/</href><status>HTTP/1.1 403 Forbidden</status></response></multistatus>"#).is_err());
    }

    #[test]
    fn rejects_invalid_settings_and_redacts_network_errors() {
        for endpoint in [
            "http://dav.example.org",
            "https://user:pass@dav.example.org",
            "https://dav.example.org?key=a",
        ] {
            assert!(store(
                "webdav",
                &json!({"endpoint":endpoint,"username":"demo","password":"mock"})
            )
            .is_err());
        }
        for folder in ["root", "bad' or trashed", "../x"] {
            assert!(store("drive", &json!({"folderId":folder,"token":"mock"})).is_err());
        }
        let mut drive = drive();
        let mut codes = [429, 403, 401, 307].into_iter();
        drive.http.mock = Some(Box::new(move |_| {
            reply(
                codes.next().unwrap(),
                br#"{"reason":"rateLimitExceeded","text":"mock-token"}"#,
            )
        }));
        for _ in 0..2 {
            assert!(matches!(drive.list(), Err(Retry(s)) if !s.contains("mock-token")));
        }
        for _ in 0..2 {
            assert!(matches!(drive.list(), Err(Fatal(s)) if !s.contains("mock-token")));
        }
    }

    fn note() -> Note {
        Note {
            path: "Ideas/Notes.md".into(),
            text: "Private example".into(),
        }
    }

    fn private_repo() -> Value {
        json!({"id":42,"private":true,"visibility":"private","full_name":REPO})
    }

    #[test]
    fn github_requires_consent_private_repo_and_unique_paths_before_upload() {
        assert!(export_github(&json!({"repo":REPO,"token":"mock"}), &[note()]).is_err());
        let mut http = Http::new("GitHub", "Bearer mock".into()).unwrap();
        assert!(github(&mut http, REPO, &[note(), note()]).is_err());
        assert!(github(
            &mut http,
            REPO,
            &[Note {
                path: "../bad.md".into(),
                ..note()
            }]
        )
        .is_err());
        for visibility in ["public", "internal"] {
            http.mock = Some(Box::new(move |req| {
                assert_eq!(req.method(), Method::GET);
                assert!(req.body().is_none());
                let mut repo = private_repo();
                repo["visibility"] = json!(visibility);
                json_reply(repo)
            }));
            assert!(github(&mut http, REPO, &[note()]).is_err());
        }
    }

    #[test]
    fn github_creates_an_isolated_orphan_branch_and_never_updates_an_existing_ref() {
        let mut http = Http::new("GitHub", "Bearer mock".into()).unwrap();
        let mut step = 0;
        http.mock = Some(Box::new(move |req| {
            step += 1;
            assert_eq!(req.url().host_str(), Some("api.github.com"));
            if step == 1 || step == 4 {
                assert_eq!(req.method(), Method::GET);
                return json_reply(private_repo());
            }
            assert_eq!(req.method(), Method::POST);
            let data = payload(&req);
            match step {
                2 => {
                    assert!(req.url().path().ends_with("/git/trees"));
                    assert!(data["base_tree"].is_null());
                    let file = &data["tree"][0];
                    assert!(option(file, "path").starts_with("Stratanote/"));
                    assert!(option(file, "path").ends_with("/Ideas/Notes.md"));
                    assert_eq!(file["content"], "Private example");
                    json_reply(json!({"sha":"tree"}))
                }
                3 => {
                    assert!(req.url().path().ends_with("/git/commits"));
                    assert_eq!(data["parents"], json!([]));
                    assert_eq!(data["tree"], "tree");
                    json_reply(json!({"sha":"commit"}))
                }
                5 => {
                    assert!(req.url().path().ends_with("/git/refs"));
                    assert!(option(&data, "ref").starts_with("refs/heads/stratanote/"));
                    assert_eq!(data["sha"], "commit");
                    json_reply(json!({"ref":data["ref"],"object":{"sha":"commit"}}))
                }
                _ => panic!("unexpected request"),
            }
        }));
        let result = github(&mut http, REPO, &[note()]).unwrap();
        assert_eq!(result["count"], 1);
        assert_eq!(result["commit"], "commit");
        assert_eq!(
            option(&result, "path").to_lowercase(),
            option(&result, "branch")
        );
    }

    #[test]
    fn github_stops_before_branch_creation_when_the_destination_changes() {
        let mut http = Http::new("GitHub", "Bearer mock".into()).unwrap();
        let mut step = 0;
        http.mock = Some(Box::new(move |_| {
            step += 1;
            match step {
                1 => json_reply(private_repo()),
                2 => json_reply(json!({"sha":"tree"})),
                3 => json_reply(json!({"sha":"commit"})),
                4 => {
                    let mut replacement = private_repo();
                    replacement["id"] = json!(43);
                    json_reply(replacement)
                }
                _ => panic!("unexpected request"),
            }
        }));
        assert!(github(&mut http, REPO, &[note()])
            .unwrap_err()
            .contains("changed"));
    }
}
