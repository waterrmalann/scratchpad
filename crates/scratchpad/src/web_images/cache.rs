//! The disk cache of images fetched from the web (ADR 0200).
//!
//! Each image is two files named after a hash of its URL: `<key>.bin`, the bytes as downloaded,
//! and `<key>.json`, what is known about them ([`Meta`]): the URL (checked on reading, so a hash
//! collision is a miss), the validators the server sent (`ETag`, `Last-Modified`), when the copy
//! was last checked with the server and when it was last used. The body is written first and the
//! metadata after it, each to a temporary file renamed into place, so an entry is either whole or
//! missing its metadata, which reads as a miss and is deleted by the next [`Cache::trim`].
//!
//! A copy checked within [`FRESH_FOR`] is used without asking the server; an older one is
//! revalidated (`If-None-Match`, `If-Modified-Since`) and downloaded again only if it changed.
//! Entries not used for [`UNUSED_FOR`] are deleted at startup, as are the least recently used
//! beyond [`MAX_CACHE_BYTES`].

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::http::Response;

/// How long a copy is used without asking the server whether it changed: long enough that
/// reopening a document, or opening it in another window, does not ask again.
pub const FRESH_FOR: Duration = Duration::from_secs(60 * 60);
/// Copies not used for this long are deleted at startup: those of documents not opened lately.
pub const UNUSED_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Beyond this many bytes of images, the least recently used are deleted at startup.
pub const MAX_CACHE_BYTES: u64 = 200 * 1024 * 1024;
/// Temporary files older than this are left over from a write that never finished.
const ABANDONED_AFTER: Duration = Duration::from_secs(60 * 60);

/// What the cache knows about a copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub url: String,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    /// When the server last sent or confirmed it, in seconds since 1970.
    pub checked: u64,
    /// When it was last shown, in seconds since 1970.
    pub used: u64,
    /// The length of the body.
    pub len: u64,
}

/// What the server is asked about a copy that is no longer fresh.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// What to do for an image, given what the cache has.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// The copy is fresh: no request.
    Use,
    /// Ask the server whether the copy changed.
    Revalidate(Validators),
    /// Download it: there is no copy, or no way to ask whether it changed.
    Fetch,
}

/// What to do for an image whose copy is described by `meta`, at `now`.
pub fn plan(meta: Option<&Meta>, now: SystemTime) -> Plan {
    let Some(meta) = meta else {
        return Plan::Fetch;
    };
    let now = seconds(now);
    // A clock set back makes the copy's age unknown: it is checked.
    if now >= meta.checked && now - meta.checked < FRESH_FOR.as_secs() {
        return Plan::Use;
    }
    if meta.etag.is_none() && meta.last_modified.is_none() {
        return Plan::Fetch;
    }
    Plan::Revalidate(Validators {
        etag: meta.etag.clone(),
        last_modified: meta.last_modified.clone(),
    })
}

/// The entries to delete among `entries` (key, last used, length) at `now`: those not used for
/// [`UNUSED_FOR`], then the least recently used until the rest fit in [`MAX_CACHE_BYTES`].
pub fn to_delete(mut entries: Vec<(String, u64, u64)>, now: SystemTime) -> Vec<String> {
    let now = seconds(now);
    let (expired, mut kept): (Vec<_>, Vec<_>) = entries
        .drain(..)
        .partition(|(_, used, _)| now.saturating_sub(*used) >= UNUSED_FOR.as_secs());
    let mut deleted: Vec<String> = expired.into_iter().map(|(key, _, _)| key).collect();
    let mut total: u64 = kept.iter().map(|(_, _, len)| len).sum();
    // Most recently used first: the oldest are popped off the end.
    kept.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    while total > MAX_CACHE_BYTES {
        let Some((key, _, len)) = kept.pop() else {
            break;
        };
        total -= len;
        deleted.push(key);
    }
    deleted
}

/// The cache in a folder, created when first written to.
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
        }
    }

    fn paths(&self, url: &str) -> (PathBuf, PathBuf) {
        let key = key(url);
        (
            self.dir.join(format!("{key}.json")),
            self.dir.join(format!("{key}.bin")),
        )
    }

    /// The copy of `url`, if there is a whole one.
    pub fn get(&self, url: &str) -> Option<(Meta, Vec<u8>)> {
        let (meta_path, body_path) = self.paths(url);
        let meta: Meta = serde_json::from_slice(&fs::read(meta_path).ok()?).ok()?;
        if meta.url != url {
            return None;
        }
        let body = fs::read(body_path).ok()?;
        (body.len() as u64 == meta.len).then_some((meta, body))
    }

    /// Keeps what the server sent for `url`, checked and used `now`.
    pub fn put(&self, url: &str, response: &Response, now: SystemTime) {
        let (meta_path, body_path) = self.paths(url);
        let meta = Meta {
            url: url.to_owned(),
            etag: response.etag.clone(),
            last_modified: response.last_modified.clone(),
            checked: seconds(now),
            used: seconds(now),
            len: response.body.len() as u64,
        };
        let written = fs::create_dir_all(&self.dir)
            .and_then(|()| write(&body_path, &response.body))
            .and_then(|()| write_meta(&meta_path, &meta));
        if let Err(error) = written {
            tracing::warn!(%error, "could not keep an image in the cache");
        }
    }

    /// Notes that `meta`'s copy was used `now`, and with `checked` that the server confirmed it.
    pub fn touch(&self, mut meta: Meta, now: SystemTime, checked: bool) {
        meta.used = seconds(now);
        if checked {
            meta.checked = seconds(now);
        }
        let (meta_path, _) = self.paths(&meta.url);
        if let Err(error) = write_meta(&meta_path, &meta) {
            tracing::debug!(%error, "could not update a cached image");
        }
    }

    /// Deletes the copy of `url`, if there is one.
    pub fn remove(&self, url: &str) {
        let (meta_path, body_path) = self.paths(url);
        // The metadata first: a body left behind is deleted by the next trim.
        for path in [meta_path, body_path] {
            if let Err(error) = fs::remove_file(&path)
                && error.kind() != io::ErrorKind::NotFound
            {
                tracing::debug!(%error, "could not delete a cached image");
            }
        }
    }

    /// Deletes what [`to_delete`] says, and what is left over from writes that failed: bodies
    /// without metadata, unreadable metadata, abandoned temporary files.
    pub fn trim(&self, now: SystemTime) {
        let Ok(listing) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut entries = Vec::new();
        let mut bodies = Vec::new();
        let mut doomed = Vec::new();
        for entry in listing.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if let Some(key) = name.strip_suffix(".json") {
                match fs::read(&path)
                    .ok()
                    .and_then(|json| serde_json::from_slice::<Meta>(&json).ok())
                {
                    Some(meta) => entries.push((key.to_owned(), meta.used, meta.len)),
                    None => doomed.push(path),
                }
            } else if let Some(key) = name.strip_suffix(".bin") {
                bodies.push(key.to_owned());
            } else if name.ends_with(".tmp") {
                let abandoned = entry
                    .metadata()
                    .and_then(|metadata| metadata.modified())
                    .is_ok_and(|modified| {
                        now.duration_since(modified)
                            .is_ok_and(|age| age >= ABANDONED_AFTER)
                    });
                if abandoned {
                    doomed.push(path);
                }
            }
        }
        for key in bodies {
            if !entries.iter().any(|(kept, _, _)| *kept == key) {
                doomed.push(self.dir.join(format!("{key}.bin")));
            }
        }
        for key in to_delete(entries, now) {
            doomed.push(self.dir.join(format!("{key}.json")));
            doomed.push(self.dir.join(format!("{key}.bin")));
        }
        let count = doomed.len();
        for path in doomed {
            let _ = fs::remove_file(path);
        }
        if count > 0 {
            tracing::info!(files = count, "trimmed the image cache");
        }
    }
}

/// The file name of `url`'s entry: 64-bit FNV-1a of the URL, in hex. Stable across runs and
/// versions, unlike the standard library's hasher.
fn key(url: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in url.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn write_meta(path: &Path, meta: &Meta) -> io::Result<()> {
    write(path, &serde_json::to_vec(meta).map_err(io::Error::other)?)
}

/// Writes `bytes` to a temporary file next to `path` and renames it into place.
fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 60 * 60;
    const DAY: u64 = 24 * HOUR;

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn meta(checked: u64, etag: Option<&str>, last_modified: Option<&str>) -> Meta {
        Meta {
            url: "https://example.com/a.png".to_owned(),
            etag: etag.map(str::to_owned),
            last_modified: last_modified.map(str::to_owned),
            checked,
            used: checked,
            len: 3,
        }
    }

    fn response(body: &[u8], etag: Option<&str>) -> Response {
        Response {
            status: 200,
            body: body.to_vec(),
            etag: etag.map(str::to_owned),
            last_modified: None,
        }
    }

    #[test]
    fn a_fresh_copy_is_used_and_a_stale_one_revalidated() {
        let now = 1_000 * DAY;
        assert_eq!(plan(None, at(now)), Plan::Fetch);
        let fresh = meta(now - HOUR + 1, Some("\"v1\""), None);
        assert_eq!(plan(Some(&fresh), at(now)), Plan::Use);
        let stale = meta(
            now - HOUR,
            Some("\"v1\""),
            Some("Tue, 01 Dec 2026 10:00:00 GMT"),
        );
        assert_eq!(
            plan(Some(&stale), at(now)),
            Plan::Revalidate(Validators {
                etag: Some("\"v1\"".to_owned()),
                last_modified: Some("Tue, 01 Dec 2026 10:00:00 GMT".to_owned()),
            })
        );
        // Nothing to revalidate with: downloaded again.
        assert_eq!(
            plan(Some(&meta(now - DAY, None, None)), at(now)),
            Plan::Fetch
        );
        // A copy checked "in the future" (the clock was set back) is checked again.
        let ahead = meta(now + HOUR, Some("\"v1\""), None);
        assert!(matches!(plan(Some(&ahead), at(now)), Plan::Revalidate(_)));
    }

    #[test]
    fn unused_entries_expire_and_the_least_recently_used_go_beyond_the_cap() {
        let now = 1_000 * DAY;
        let mb = 1024 * 1024;
        let entries = vec![
            ("old".to_owned(), now - 31 * DAY, mb),
            ("month".to_owned(), now - 30 * DAY, mb),
            ("recent".to_owned(), now - DAY, mb),
        ];
        assert_eq!(to_delete(entries, at(now)), ["old", "month"]);
        // 250 entries of 1 MB: the 50 least recently used go.
        let entries: Vec<_> = (0..250u64)
            .map(|i| (format!("{i:03}"), now - DAY + i, mb))
            .collect();
        let deleted = to_delete(entries, at(now));
        assert_eq!(deleted.len(), 50);
        assert_eq!(deleted.first().map(String::as_str), Some("000"));
        assert_eq!(deleted.last().map(String::as_str), Some("049"));
        assert!(to_delete(Vec::new(), at(now)).is_empty());
    }

    #[test]
    fn copies_are_kept_used_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(&dir.path().join("image-cache"));
        let url = "https://example.com/a.png";
        assert_eq!(cache.get(url), None, "nothing yet, and no folder");
        cache.put(url, &response(b"png", Some("\"v1\"")), at(10 * DAY));
        let (meta, body) = cache.get(url).expect("kept");
        assert_eq!(body, b"png");
        assert_eq!(meta.etag.as_deref(), Some("\"v1\""));
        assert_eq!((meta.checked, meta.used, meta.len), (10 * DAY, 10 * DAY, 3));
        assert_eq!(cache.get("https://example.com/b.png"), None);

        cache.touch(meta.clone(), at(11 * DAY), false);
        let (touched, _) = cache.get(url).unwrap();
        assert_eq!((touched.checked, touched.used), (10 * DAY, 11 * DAY));
        cache.touch(touched, at(12 * DAY), true);
        let (revalidated, _) = cache.get(url).unwrap();
        assert_eq!(
            (revalidated.checked, revalidated.used),
            (12 * DAY, 12 * DAY)
        );

        cache.remove(url);
        assert_eq!(cache.get(url), None);
        cache.remove(url);
    }

    #[test]
    fn a_copy_whose_body_does_not_match_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path());
        let url = "https://example.com/a.png";
        cache.put(url, &response(b"png", None), at(DAY));
        let (_, body_path) = cache.paths(url);
        fs::write(&body_path, b"pn").unwrap();
        assert_eq!(cache.get(url), None, "truncated");
        // Another URL with the same file name (a hash collision) is not this one.
        let (meta_path, _) = cache.paths(url);
        let mut meta: Meta = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        meta.url = "https://example.com/other.png".to_owned();
        fs::write(&meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();
        fs::write(&body_path, b"png").unwrap();
        assert_eq!(cache.get(url), None, "another URL");
    }

    #[test]
    fn trimming_deletes_expired_entries_and_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path());
        let now = 1_000 * DAY;
        let (old, recent) = ("https://example.com/old.png", "https://example.com/new.png");
        cache.put(old, &response(b"old", None), at(now - 40 * DAY));
        cache.put(recent, &response(b"new", None), at(now - DAY));
        fs::write(dir.path().join("0123456789abcdef.bin"), b"orphan").unwrap();
        fs::write(dir.path().join("fedcba9876543210.json"), b"not json").unwrap();
        cache.trim(at(now));
        assert_eq!(cache.get(old), None);
        assert!(cache.get(recent).is_some());
        let mut left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        let (meta_path, body_path) = cache.paths(recent);
        let mut expected = [meta_path, body_path]
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned());
        expected.sort();
        assert_eq!(left, expected);
    }
}
