//! A minimal HTTP GET for images (ADR 0200): on Windows through WinHTTP, the system's HTTP stack,
//! so HTTPS uses the system's TLS and certificate store and requests go through the system's proxy
//! settings, with no HTTP or TLS library of our own. Other platforms have none: [`AVAILABLE`] is
//! false there and [`get`] fails.
//!
//! Requests send a generic `User-Agent` (`Scratchpad`), no cookies and no credentials (no automatic
//! Windows logon, no answer to an authentication challenge), follow at most
//! [`MAX_REDIRECTS`] redirects (WinHTTP only speaks http and https, and never follows https to
//! http), and give up after [`CONNECT_TIMEOUT`] to connect, [`READ_TIMEOUT`] without data, or
//! [`TOTAL_TIMEOUT`] in all, beyond the size asked for, or when cancelled.

use std::fmt;
#[cfg(not(windows))]
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Redirects followed before giving up.
pub const MAX_REDIRECTS: u32 = 5;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest wait for the next piece of a response.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest a whole download may take, so a server sending a byte now and then cannot hold a
/// download slot forever.
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Request<'a> {
    /// An http or https URL, as `web_url` gives it.
    pub url: &'a str,
    /// The copy's validators, to ask whether it changed.
    pub if_none_match: Option<&'a str>,
    pub if_modified_since: Option<&'a str>,
    /// A larger body is abandoned.
    pub max_bytes: u64,
}

pub struct Response {
    pub status: u16,
    /// Read only for a `200 OK`.
    pub body: Vec<u8>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

#[derive(Debug)]
pub enum Error {
    /// Not an http or https URL this can request.
    Url,
    /// The platform has no HTTP stack the app uses, or it could not be started.
    Unsupported,
    /// The system's HTTP stack failed: no network, a name not found, a TLS error, a timeout...
    #[cfg(windows)]
    System(windows::core::Error),
    TooLarge,
    TimedOut,
    Cancelled,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Url => write!(f, "not a web address"),
            Error::Unsupported => write!(f, "no HTTP on this platform"),
            #[cfg(windows)]
            Error::System(error) => write!(f, "{error}"),
            Error::TooLarge => write!(f, "too large"),
            Error::TimedOut => write!(f, "timed out"),
            Error::Cancelled => write!(f, "cancelled"),
        }
    }
}

/// The value of a request header from a response header (a validator): one line, of a sane
/// length. Anything else is not sent back.
fn header_value(value: &str) -> Option<&str> {
    let value = value.trim();
    let sane = !value.is_empty()
        && value.len() <= 1024
        && value.chars().all(|c| c == '\t' || (' '..='~').contains(&c));
    sane.then_some(value)
}

/// The headers sent with `request`, each ending in CRLF.
fn request_headers(request: &Request) -> String {
    let mut headers = String::from("Accept: image/*\r\n");
    if let Some(etag) = request.if_none_match.and_then(header_value) {
        headers.push_str(&format!("If-None-Match: {etag}\r\n"));
    }
    if let Some(date) = request.if_modified_since.and_then(header_value) {
        headers.push_str(&format!("If-Modified-Since: {date}\r\n"));
    }
    headers
}

#[cfg(windows)]
pub const AVAILABLE: bool = true;

#[cfg(not(windows))]
pub const AVAILABLE: bool = false;

/// Sends a GET for `request` and reads the response. Blocks: run it off the UI thread.
#[cfg(not(windows))]
pub fn get(_: &Request, _: &AtomicBool) -> Result<Response, Error> {
    Err(Error::Unsupported)
}

#[cfg(windows)]
pub use winhttp::get;

#[cfg(windows)]
mod winhttp {
    //! WinHTTP's functions are `unsafe` by the bindings' design; this module is the only place
    //! in the app that calls them, each with handles it owns and buffers that outlive the call.
    #![allow(unsafe_code)]

    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use windows::Win32::Networking::WinHttp::*;
    use windows::core::{HSTRING, PCWSTR, w};

    use super::*;

    /// A WinHTTP handle, closed when dropped.
    struct Handle(*mut c_void);

    impl Handle {
        fn new(raw: *mut c_void) -> Result<Self, Error> {
            if raw.is_null() {
                Err(Error::System(windows::core::Error::from_win32()))
            } else {
                Ok(Self(raw))
            }
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle is open and owned by this value.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }

    // SAFETY: WinHTTP's handles may be used from any thread; synchronous calls on one session
    // from several threads at once are supported.
    unsafe impl Send for Handle {}
    unsafe impl Sync for Handle {}

    /// The session every download shares, opened on first use.
    fn session() -> Result<&'static Handle, Error> {
        static SESSION: OnceLock<Option<Handle>> = OnceLock::new();
        SESSION
            .get_or_init(open_session)
            .as_ref()
            .ok_or(Error::Unsupported)
    }

    fn open_session() -> Option<Handle> {
        // The system's proxy settings (Windows 8.1 and later), else WinHTTP's own.
        let open = |access| unsafe {
            WinHttpOpen(w!("Scratchpad"), access, PCWSTR::null(), PCWSTR::null(), 0)
        };
        let raw = match open(WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY) {
            raw if raw.is_null() => open(WINHTTP_ACCESS_TYPE_DEFAULT_PROXY),
            raw => raw,
        };
        let session = Handle::new(raw)
            .inspect_err(|error| tracing::warn!(%error, "could not start WinHTTP"))
            .ok()?;
        let millis = |duration: Duration| duration.as_millis() as i32;
        // SAFETY: the session handle is open.
        let timeouts = unsafe {
            WinHttpSetTimeouts(
                session.0,
                millis(CONNECT_TIMEOUT),
                millis(CONNECT_TIMEOUT),
                millis(READ_TIMEOUT),
                millis(READ_TIMEOUT),
            )
        };
        let redirects = set_option(
            &session,
            WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
            MAX_REDIRECTS,
        )
        .and_then(|()| {
            set_option(
                &session,
                WINHTTP_OPTION_REDIRECT_POLICY,
                WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
            )
        });
        if let Err(error) = timeouts {
            tracing::warn!(%error, "could not set WinHTTP's timeouts");
        }
        if let Err(error) = redirects {
            tracing::warn!(%error, "could not limit WinHTTP's redirects");
        }
        Some(session)
    }

    fn set_option(handle: &Handle, option: u32, value: u32) -> Result<(), Error> {
        let bytes = value.to_ne_bytes();
        // SAFETY: the handle is open; WinHTTP copies the value.
        unsafe { WinHttpSetOption(Some(handle.0.cast_const()), option, Some(&bytes)) }
            .map_err(Error::System)
    }

    /// A response header as text, if the response has it.
    fn header(request: &Handle, level: u32) -> Option<String> {
        let mut len = 0u32;
        // SAFETY: asks for the length only (no buffer); the request has a response.
        let _ = unsafe {
            WinHttpQueryHeaders(
                request.0,
                level,
                PCWSTR::null(),
                None,
                &mut len,
                std::ptr::null_mut(),
            )
        };
        if len == 0 || len > 64 * 1024 {
            return None;
        }
        let mut buffer = vec![0u16; len as usize / 2 + 1];
        // SAFETY: `buffer` holds `len` bytes and outlives the call.
        unsafe {
            WinHttpQueryHeaders(
                request.0,
                level,
                PCWSTR::null(),
                Some(buffer.as_mut_ptr().cast()),
                &mut len,
                std::ptr::null_mut(),
            )
        }
        .ok()?;
        String::from_utf16(&buffer[..len as usize / 2]).ok()
    }

    pub fn get(request: &Request, cancel: &AtomicBool) -> Result<Response, Error> {
        let crate::web_images::WebUrl {
            secure,
            host,
            port,
            object,
        } = crate::web_images::WebUrl::parse(request.url).ok_or(Error::Url)?;
        // WinHTTP takes an IPv6 address without its brackets.
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        let started = Instant::now();

        let session = session()?;
        // SAFETY: the session is open; the strings outlive the calls.
        let connection =
            Handle::new(unsafe { WinHttpConnect(session.0, &HSTRING::from(host), port, 0) })?;
        // The path is already percent-encoded by `WebUrl`.
        let mut flags = WINHTTP_FLAG_ESCAPE_DISABLE | WINHTTP_FLAG_ESCAPE_DISABLE_QUERY;
        if secure {
            flags |= WINHTTP_FLAG_SECURE;
        }
        // SAFETY: as above; no accept types (the header is added below).
        let request_handle = Handle::new(unsafe {
            WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                &HSTRING::from(object.as_str()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            )
        })?;
        // No cookies, and no credentials: neither the Windows logon nor any answer to a challenge.
        set_option(
            &request_handle,
            WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION,
        )?;
        set_option(
            &request_handle,
            WINHTTP_OPTION_AUTOLOGON_POLICY,
            WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
        )?;
        let headers: Vec<u16> = request_headers(request).encode_utf16().collect();
        // SAFETY: the request is open; `headers` outlives the call; there is no body.
        unsafe { WinHttpSendRequest(request_handle.0, Some(&headers), None, 0, 0, 0) }
            .map_err(Error::System)?;
        // SAFETY: as above.
        unsafe { WinHttpReceiveResponse(request_handle.0, std::ptr::null_mut()) }
            .map_err(Error::System)?;

        let mut status = 0u32;
        let mut len = size_of::<u32>() as u32;
        // SAFETY: `status` is a u32, as WINHTTP_QUERY_FLAG_NUMBER writes.
        unsafe {
            WinHttpQueryHeaders(
                request_handle.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut status).cast()),
                &mut len,
                std::ptr::null_mut(),
            )
        }
        .map_err(Error::System)?;
        let mut response = Response {
            status: u16::try_from(status).unwrap_or(0),
            body: Vec::new(),
            etag: header(&request_handle, WINHTTP_QUERY_ETAG)
                .as_deref()
                .and_then(header_value)
                .map(str::to_owned),
            last_modified: header(&request_handle, WINHTTP_QUERY_LAST_MODIFIED)
                .as_deref()
                .and_then(header_value)
                .map(str::to_owned),
        };
        if response.status != 200 {
            return Ok(response);
        }
        let length = header(&request_handle, WINHTTP_QUERY_CONTENT_LENGTH)
            .and_then(|length| length.trim().parse::<u64>().ok());
        if length.is_some_and(|length| length > request.max_bytes) {
            return Err(Error::TooLarge);
        }
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            if started.elapsed() > TOTAL_TIMEOUT {
                return Err(Error::TimedOut);
            }
            let mut read = 0u32;
            // SAFETY: `buffer` holds as many bytes as asked for and outlives the call.
            unsafe {
                WinHttpReadData(
                    request_handle.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut read,
                )
            }
            .map_err(Error::System)?;
            if read == 0 {
                break;
            }
            if response.body.len() as u64 + u64::from(read) > request.max_bytes {
                return Err(Error::TooLarge);
            }
            response.body.extend_from_slice(&buffer[..read as usize]);
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validators_are_sent_back_only_when_sane() {
        let request = Request {
            url: "https://example.com/a.png",
            if_none_match: Some("\"abc\""),
            if_modified_since: Some("Tue, 01 Dec 2026 10:00:00 GMT"),
            max_bytes: 1,
        };
        assert_eq!(
            request_headers(&request),
            "Accept: image/*\r\nIf-None-Match: \"abc\"\r\n\
             If-Modified-Since: Tue, 01 Dec 2026 10:00:00 GMT\r\n"
        );
        // A header line break, a control character or something huge is never sent.
        for bad in ["\"a\"\r\nCookie: x", "a\nb", "a\0b", ""] {
            let request = Request {
                if_none_match: Some(bad),
                if_modified_since: None,
                ..request
            };
            assert_eq!(request_headers(&request), "Accept: image/*\r\n", "{bad:?}");
        }
        let huge = "a".repeat(2000);
        assert_eq!(header_value(&huge), None);
    }
}
