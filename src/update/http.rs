//! Fetches a file over https with the client that is a part of Windows.
//!
//! The one Tern speaks to WhatsApp with never follows a redirect, and GitHub answers every download with one. This
//! one does, though never from https to http, and it goes through whatever proxy Windows is set to use.

use std::ffi::c_void;
use std::io::{self, Read};
use std::ptr::{null, null_mut};

use windows::core::{BOOL, HSTRING, PCWSTR, link, w};

link!("winhttp.dll" "system" fn WinHttpOpen(agent: PCWSTR, access: u32, proxy: PCWSTR, bypass: PCWSTR, flags: u32) -> *mut c_void);
link!("winhttp.dll" "system" fn WinHttpSetTimeouts(handle: *mut c_void, resolve: i32, connect: i32, send: i32, receive: i32) -> BOOL);
link!("winhttp.dll" "system" fn WinHttpConnect(session: *mut c_void, host: PCWSTR, port: u16, reserved: u32) -> *mut c_void);
link!("winhttp.dll" "system" fn WinHttpOpenRequest(server: *mut c_void, verb: PCWSTR, path: PCWSTR, version: PCWSTR, referrer: PCWSTR, accept: *const PCWSTR, flags: u32) -> *mut c_void);
link!("winhttp.dll" "system" fn WinHttpSendRequest(request: *mut c_void, headers: PCWSTR, length: u32, body: *const c_void, body_length: u32, total: u32, context: usize) -> BOOL);
link!("winhttp.dll" "system" fn WinHttpReceiveResponse(request: *mut c_void, reserved: *mut c_void) -> BOOL);
link!("winhttp.dll" "system" fn WinHttpQueryHeaders(request: *mut c_void, what: u32, name: PCWSTR, into: *mut c_void, length: *mut u32, index: *mut u32) -> BOOL);
link!("winhttp.dll" "system" fn WinHttpReadData(request: *mut c_void, into: *mut c_void, length: u32, read: *mut u32) -> BOOL);
link!("winhttp.dll" "system" fn WinHttpCloseHandle(handle: *mut c_void) -> BOOL);

/// The values of `winhttp.h`.
const AUTOMATIC_PROXY: u32 = 4;
const SECURE: u32 = 0x0080_0000;
const STATUS_AS_NUMBER: u32 = 19 | 0x2000_0000;
const TIMEOUT: i32 = 12002;
const NOT_SECURE: i32 = 12175;

/// In milliseconds. The last one counts anew with every piece that arrives, so it does not limit a slow download,
/// only one that has stopped.
const FIND: i32 = 10_000;
const ANSWER: i32 = 30_000;

/// Why there is no file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// There is none at this address.
    Missing,
    /// The server answered with this status instead.
    Status(u32),
    /// There was no answer. The number is what Windows calls the reason.
    Silence(i32),
}

impl Trouble {
    fn last() -> Self {
        Self::of(&io::Error::last_os_error())
    }

    /// What it means when reading an [`Answer`] fails half way.
    pub fn of(error: &io::Error) -> Self {
        Self::Silence(error.raw_os_error().unwrap_or_default())
    }
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "GitHub does not have it any more. Check for updates again."),
            Self::Status(status) => write!(f, "GitHub answered with an error ({status}). Try again later."),
            Self::Silence(TIMEOUT) => write!(f, "GitHub took too long to answer. Try again later."),
            Self::Silence(NOT_SECURE) => write!(f, "The connection to GitHub was not secure, so Tern closed it."),
            Self::Silence(_) => write!(f, "GitHub could not be reached. Check your connection, then try again."),
        }
    }
}

struct Handle(*mut c_void);
// SAFETY: a handle of WinHTTP may move to another thread.
unsafe impl Send for Handle {}

impl Handle {
    fn new(handle: *mut c_void) -> Result<Self, Trouble> {
        if handle.is_null() { Err(Trouble::last()) } else { Ok(Self(handle)) }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: it is open, and this is the only one to close it.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// The content of a file, to be read as it arrives. The handles close in this order.
pub struct Answer {
    request: Handle,
    _server: Handle,
    _session: Handle,
}

fn done(ok: BOOL) -> Result<(), Trouble> {
    if ok.as_bool() { Ok(()) } else { Err(Trouble::last()) }
}

/// What an address is made of: https or not, host, port, path. A development build also takes a server on this
/// computer without https, to be tried with.
fn parts(url: &str) -> Option<(bool, &str, u16, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let (place, path) = rest.split_at(rest.find('/')?);
    let secure = scheme == "https";
    let (host, port) = match place.split_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (place, if secure { 443 } else { 80 }),
    };
    let here = cfg!(debug_assertions) && scheme == "http" && host == "127.0.0.1";
    (secure || here).then_some((secure, host, port, path))
}

/// Asks for the file at `url` and waits until it begins to arrive.
pub fn get(url: &str) -> Result<Answer, Trouble> {
    let (secure, host, port, path) = parts(url).ok_or(Trouble::Silence(NOT_SECURE))?;
    let (host, path) = (HSTRING::from(host), HSTRING::from(path));
    let none = PCWSTR::null();
    // SAFETY: every handle is open while it is used, every text ends with a zero and lives as long as the call,
    // and the status has the size that is said.
    unsafe {
        let session = Handle::new(WinHttpOpen(w!("Tern"), AUTOMATIC_PROXY, none, none, 0))?;
        done(WinHttpSetTimeouts(session.0, FIND, FIND, ANSWER, ANSWER))?;
        let server = Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), port, 0))?;
        let flags = if secure { SECURE } else { 0 };
        let request = Handle::new(WinHttpOpenRequest(server.0, w!("GET"), PCWSTR(path.as_ptr()), none, none, null(), flags))?;
        done(WinHttpSendRequest(request.0, none, 0, null(), 0, 0, 0))?;
        done(WinHttpReceiveResponse(request.0, null_mut()))?;
        let (mut status, mut size) = (0u32, 4u32);
        done(WinHttpQueryHeaders(request.0, STATUS_AS_NUMBER, none, (&raw mut status).cast(), &mut size, null_mut()))?;
        match status {
            200 => Ok(Answer { request, _server: server, _session: session }),
            404 | 410 => Err(Trouble::Missing),
            status => Err(Trouble::Status(status)),
        }
    }
}

impl Read for Answer {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let mut read = 0;
        // SAFETY: no more is written than there is room for.
        let ok = unsafe { WinHttpReadData(self.request.0, into.as_mut_ptr().cast(), into.len() as u32, &mut read) };
        if ok.as_bool() { Ok(read as usize) } else { Err(io::Error::last_os_error()) }
    }
}

#[cfg(test)]
pub mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use super::*;

    /// A small web server on this computer. It answers with what is said for a path, or with 404, and lives as long
    /// as the tests do.
    pub fn serve(files: HashMap<String, Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut first = String::new();
                let mut lines = BufReader::new(&stream);
                let _ = lines.read_line(&mut first);
                let mut line = String::new();
                while lines.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                let missing = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
                let path = first.split(' ').nth(1).unwrap_or_default();
                let _ = (&stream).write_all(files.get(path).unwrap_or(&missing));
            }
        });
        address
    }

    pub fn ok(content: &[u8]) -> Vec<u8> {
        [format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", content.len()).as_bytes(), content].concat()
    }

    fn whole(url: &str) -> Result<Vec<u8>, Trouble> {
        let mut out = vec![];
        get(url)?.read_to_end(&mut out).map_err(|e| Trouble::of(&e))?;
        Ok(out)
    }

    #[test]
    fn files_arrive_and_redirects_are_followed() {
        let big: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let at = serve(HashMap::from([
            ("/a/file?x=1".to_owned(), ok(&big)),
            ("/latest".to_owned(), b"HTTP/1.1 302 Found\r\nLocation: /a/file?x=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()),
            ("/broken".to_owned(), b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()),
            ("/short".to_owned(), b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nonly this".to_vec()),
        ]));
        assert!(whole(&format!("{at}/latest")).unwrap() == big);
        assert_eq!(whole(&format!("{at}/nothing")), Err(Trouble::Missing));
        assert_eq!(whole(&format!("{at}/broken")), Err(Trouble::Status(503)));
        // One that ends too early is an error, or at least shorter than it should be.
        assert!(whole(&format!("{at}/short")).map_or(true, |got| got.len() < 1000));
    }

    #[test]
    fn nobody_there_is_said_in_words() {
        // The port was free a moment ago, and nobody listens there.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let trouble = whole(&format!("http://127.0.0.1:{port}/x")).unwrap_err();
        assert!(matches!(trouble, Trouble::Silence(_)) && trouble.to_string().contains("could not be reached"), "{trouble:?}");
    }

    #[test]
    fn only_https_leaves_this_computer() {
        assert_eq!(parts("https://github.com/a/b?c"), Some((true, "github.com", 443, "/a/b?c")));
        assert_eq!(parts("http://127.0.0.1:81/x"), Some((false, "127.0.0.1", 81, "/x")));
        for url in ["http://github.com/a", "http://127.0.0.1.example.com/a", "http://localhost/a", "ftp://127.0.0.1/a", "github.com/a", "https://github.com", "file:///c:/x"] {
            assert_eq!(parts(url), None, "{url}");
        }
    }
}
