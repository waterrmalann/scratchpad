//! Images from the web, fetched only while a document's image mode is Networked (ADR 0200).
//!
//! An image whose source is an `http:` or `https:` URL is downloaded with the system's HTTP stack
//! ([`http`]: WinHTTP on Windows; other platforms have none, so Networked is not offered there),
//! off the UI thread, and kept in a small disk cache ([`cache`]) so that opening the document again
//! does not download it again. The editor view asks for an image only when the line holding it is
//! laid out, so a long document downloads only what is scrolled near.

mod cache;
mod http;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use gpui::{App, AppContext, Global};

use cache::{Cache, Plan};

/// Downloads at a time, per window; the rest wait their turn.
pub const MAX_DOWNLOADS: usize = 4;
/// Larger downloads are abandoned: the image stays a link.
pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// Whether this platform can fetch images from the web: Networked is offered only where it can.
pub const AVAILABLE: bool = http::AVAILABLE;

/// Where images fetched from the web are kept between runs, if anywhere. Set before the first
/// window opens.
struct CacheDir(Option<PathBuf>);

impl Global for CacheDir {}

/// Keeps fetched images in `dir` (`None`: in memory only, for this run), and deletes, off the UI
/// thread, those not used for [`UNUSED_FOR`] and the least recently used beyond
/// [`MAX_CACHE_BYTES`].
pub fn init(dir: Option<PathBuf>, cx: &mut App) {
    if let Some(dir) = dir.clone() {
        cx.background_spawn(async move {
            Cache::new(&dir).trim(SystemTime::now());
        })
        .detach();
    }
    cx.set_global(CacheDir(dir));
}

/// The folder of the disk cache, if there is one.
pub fn cache_dir(cx: &App) -> Option<PathBuf> {
    cx.try_global::<CacheDir>().and_then(|dir| dir.0.clone())
}

/// The address of an image on the web: an absolute `http:` or `https:` URL with a host and no
/// user name or password, normalised and without its fragment. `None` for anything else, which
/// is never fetched.
pub fn web_url(destination: &str) -> Option<String> {
    WebUrl::parse(destination).map(|url| url.to_string())
}

/// An `http:` or `https:` URL taken apart, as the HTTP stack needs it. Parsed here rather than
/// with the `url` crate, whose international domain names would link Unicode tables the app
/// does not otherwise need (ADR 0200): a host must be ASCII (a name, an IPv4 address or a
/// bracketed IPv6 one), which a host written in another script would have to be as punycode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WebUrl {
    pub secure: bool,
    /// Lowercase; an IPv6 address keeps its brackets.
    pub host: String,
    pub port: u16,
    /// The path and query, percent-encoded, starting with `/`.
    pub object: String,
}

impl WebUrl {
    pub fn parse(destination: &str) -> Option<Self> {
        let destination = destination.trim();
        let (scheme, rest) = destination.split_once(':')?;
        let secure = if scheme.eq_ignore_ascii_case("https") {
            true
        } else if scheme.eq_ignore_ascii_case("http") {
            false
        } else {
            return None;
        };
        let rest = rest.strip_prefix("//")?;
        let rest = rest.split('#').next().unwrap_or_default();
        let end = rest.find(['/', '?', '\\']).unwrap_or(rest.len());
        let (authority, object) = rest.split_at(end);
        // A user name or password is never sent.
        if authority.contains('@') {
            return None;
        }
        let (host, port) = match authority.rfind(':') {
            Some(colon) if !authority[colon..].contains(']') => {
                let port = &authority[colon + 1..];
                let port = match port {
                    "" => None,
                    port if port.bytes().all(|b| b.is_ascii_digit()) => Some(port.parse().ok()?),
                    _ => return None,
                };
                (&authority[..colon], port)
            }
            _ => (authority, None),
        };
        let valid_host = match host.strip_prefix('[') {
            Some(address) => address
                .strip_suffix(']')
                .is_some_and(|address| address.parse::<std::net::Ipv6Addr>().is_ok()),
            None => {
                !host.is_empty()
                    && host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
                    && !host.starts_with('.')
            }
        };
        if !valid_host {
            return None;
        }
        let default_port = if secure { 443 } else { 80 };
        let mut path = String::with_capacity(object.len() + 1);
        if !object.starts_with('/') {
            path.push('/');
        }
        for &byte in object.as_bytes() {
            let keep = byte.is_ascii_graphic()
                && !matches!(
                    byte,
                    b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}'
                );
            if keep {
                path.push(byte as char);
            } else {
                path.push_str(&format!("%{byte:02X}"));
            }
        }
        Some(Self {
            secure,
            host: host.to_ascii_lowercase(),
            port: port.unwrap_or(default_port),
            object: path,
        })
    }
}

impl std::fmt::Display for WebUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let scheme = if self.secure { "https" } else { "http" };
        write!(f, "{scheme}://{}", self.host)?;
        if self.port != if self.secure { 443 } else { 80 } {
            write!(f, ":{}", self.port)?;
        }
        f.write_str(&self.object)
    }
}

/// The bytes of the image at `url` (as [`web_url`] gives it): from the cache in `dir` while they
/// are fresh, else from the web, revalidating what the cache holds so that an unchanged image is
/// not downloaded again. If the web cannot be reached, a stale copy is better than none. Blocks
/// on the network and the disk: run it off the UI thread. Gives up as soon as `cancel` is set.
pub fn load(url: &str, dir: Option<&Path>, cancel: &AtomicBool) -> Option<Vec<u8>> {
    let now = SystemTime::now();
    let cache = dir.map(Cache::new);
    let cached = cache.as_ref().and_then(|cache| cache.get(url));
    let validators = match cache::plan(cached.as_ref().map(|(meta, _)| meta), now) {
        Plan::Use => {
            let (meta, body) = cached?;
            if let Some(cache) = &cache {
                cache.touch(meta, now, false);
            }
            return Some(body);
        }
        Plan::Revalidate(validators) => validators,
        Plan::Fetch => Default::default(),
    };
    let request = http::Request {
        url,
        if_none_match: validators.etag.as_deref(),
        if_modified_since: validators.last_modified.as_deref(),
        max_bytes: MAX_IMAGE_BYTES,
    };
    match http::get(&request, cancel) {
        Ok(response) if response.status == 304 => {
            let (meta, body) = cached?;
            if let Some(cache) = &cache {
                cache.touch(meta, now, true);
            }
            Some(body)
        }
        Ok(response) if response.status == 200 => {
            if let Some(cache) = &cache {
                cache.put(url, &response, now);
            }
            Some(response.body)
        }
        Ok(response) => {
            tracing::info!(status = response.status, "an image could not be fetched");
            // Gone: so is the copy.
            if matches!(response.status, 404 | 410)
                && let Some(cache) = &cache
            {
                cache.remove(url);
                return None;
            }
            cached.map(|(_, body)| body)
        }
        Err(http::Error::Cancelled) => None,
        Err(error) => {
            tracing::info!(%error, "an image could not be fetched");
            cached.map(|(_, body)| body)
        }
    }
}

/// Deletes the cached copies of `urls` (as [`web_url`] gives them), for Reload images. Blocks on
/// the disk.
pub fn forget(urls: &[String], dir: &Path) {
    let cache = Cache::new(dir);
    for url in urls {
        cache.remove(url);
    }
}

/// A flag that stops the downloads given it when set: when the document they are for is closed, or
/// stops showing images from the web.
#[derive(Clone, Default)]
pub struct Cancel(std::sync::Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn flag(&self) -> &AtomicBool {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_and_https_urls_with_a_host_are_fetched() {
        assert_eq!(
            web_url("https://example.com/a.png").as_deref(),
            Some("https://example.com/a.png")
        );
        assert_eq!(
            web_url("  HTTP://Example.COM/a.png#top ").as_deref(),
            Some("http://example.com/a.png"),
            "scheme and host are normalised, the fragment dropped"
        );
        assert_eq!(
            web_url("https://example.com/my pic.png?size=2").as_deref(),
            Some("https://example.com/my%20pic.png?size=2")
        );
        assert_eq!(
            web_url("http://127.0.0.1:8080/a").as_deref(),
            Some("http://127.0.0.1:8080/a")
        );
        assert_eq!(
            web_url("https://Example.com:443").as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(
            web_url("http://[::1]:8080/a b?q=é").as_deref(),
            Some("http://[::1]:8080/a%20b?q=%C3%A9")
        );
        assert_eq!(
            WebUrl::parse("https://example.com:8443/a/b.png?x=1#y"),
            Some(WebUrl {
                secure: true,
                host: "example.com".into(),
                port: 8443,
                object: "/a/b.png?x=1".into(),
            })
        );
        for destination in [
            "https://example.com:99999/a.png",
            "https://example.com:8a/a.png",
            "https://exämple.com/a.png",
            "https://[::1/a.png",
            "https://ex ample.com/a.png",
            "ftp://example.com/a.png",
            "file:///C:/a.png",
            "data:image/png;base64,iVBORw0KGgo=",
            "javascript:alert(1)",
            "mailto:a@example.com",
            "C:/Pictures/a.png",
            "a.png",
            "https:a.png",
            "https://",
            "https:///a.png",
            "https://user:secret@example.com/a.png",
            "https://user@example.com/a.png",
            "",
        ] {
            assert_eq!(web_url(destination), None, "{destination:?}");
        }
    }
}
