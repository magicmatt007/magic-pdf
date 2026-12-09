//! Communication between magic-pdf windows (processes) on one computer.
//!
//! Each instance listens on a random local TCP port (127.0.0.1 only) and registers
//! the port plus a random secret token in a file in the user's data directory. Other
//! instances read that file to send requests: open a file as a tab, take over a tab
//! moved from another window, or report the window position (for drag and drop).
//! Requests without the token are ignored, so other users cannot send commands.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(3);
/// A running magic-pdf on this computer accepts at once; waiting longer only delays
/// the start when an entry is left over.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// Whether process `pid` still runs. Checked before contacting it: on Windows,
/// connecting to a port nobody listens on takes about two seconds to fail.
fn alive(pid: u32) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // Running, but as someone else: not gone.
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        !ok || code == STILL_ACTIVE as u32
    }
    #[cfg(target_os = "linux")]
    unsafe {
        libc::kill(pid as i32, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = pid;
        true
    }
}

/// A tab handed over from another window.
#[derive(Clone, Debug, PartialEq)]
pub struct TabTransfer {
    /// File holding the document (a temporary copy if it had unsaved changes).
    pub file: PathBuf,
    /// Where the document belongs (shown as the tab's path; saving goes there).
    pub original: PathBuf,
    pub page: usize,
    /// The document has unsaved changes.
    pub dirty: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// Open a file as a new tab.
    Open(PathBuf),
    /// Take over a tab from another window.
    Take(TabTransfer),
}

/// What this window tells others about itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowInfo {
    /// Window content area in screen coordinates, if the platform reports it
    /// (Wayland does not).
    pub rect: Option<[f32; 4]>,
    pub title: String,
}

/// Another running magic-pdf.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub pid: u32,
    pub port: u16,
    pub token: String,
}

/// Held while a magic-pdf that was started with files opens its window, until that
/// window can receive files. Several files opened at once from Explorer start one
/// process each, at the same moment: the first opens the window, the others wait
/// for it and hand their files over, so they all end up as tabs of one window.
const STARTUP_LOCK: &str = "starting";
/// A lock this old is left over from a start that failed.
const STARTUP_STALE: Duration = Duration::from_secs(10);

/// Tries to become the process that opens the window. False if another one is
/// opening its window right now.
pub fn claim_startup() -> bool {
    claim_startup_in(registry_dir())
}

fn claim_startup_in(dir: Option<PathBuf>) -> bool {
    let Some(dir) = dir else { return true };
    if std::fs::create_dir_all(&dir).is_err() {
        return true;
    }
    let path = dir.join(STARTUP_LOCK);
    for _ in 0..2 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                let _ = write!(f, "{}", std::process::id());
                return true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Left by a process that is gone: free at once, not after waiting.
                let holder = std::fs::read_to_string(&path).ok().and_then(|p| p.trim().parse::<u32>().ok());
                if holder.is_some_and(|pid| !alive(pid)) {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                let age = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
                if age.is_some_and(|a| a < STARTUP_STALE) {
                    return false;
                }
                let _ = std::fs::remove_file(&path);
            }
            // Without a usable lock, carry on as before.
            Err(_) => return true,
        }
    }
    true
}

/// Gives the lock up (if this process holds it) once the window receives files.
pub fn release_startup() {
    release_startup_in(registry_dir());
}

fn release_startup_in(dir: Option<PathBuf>) {
    let Some(path) = dir.map(|d| d.join(STARTUP_LOCK)) else { return };
    if std::fs::read_to_string(&path).is_ok_and(|pid| pid.trim() == std::process::id().to_string()) {
        let _ = std::fs::remove_file(&path);
    }
}

fn registry_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "magic-pdf").map(|d| d.data_local_dir().join("instances"))
}

/// A token nobody else can guess: hashes from std's randomly seeded hasher.
fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut token = String::new();
    for i in 0..4u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        token += &format!("{:016x}", h.finish());
    }
    token
}

fn escape(s: &str) -> String {
    // A carriage return too: it would be taken for part of the line end.
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r")
}

/// A path for a request line. Linux and macOS file names are bytes that need not be
/// UTF-8 (names from older systems or archives); those bytes are sent as `\xHH`.
fn escape_path(p: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut out = String::new();
        for chunk in p.as_os_str().as_bytes().utf8_chunks() {
            out += &escape(chunk.valid());
            for b in chunk.invalid() {
                out += &format!("\\x{b:02x}");
            }
        }
        out
    }
    #[cfg(not(unix))]
    {
        escape(&p.to_string_lossy())
    }
}

fn unescape_bytes(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push(b'\t'),
                Some('n') => out.push(b'\n'),
                Some('r') => out.push(b'\r'),
                Some('x') => {
                    let hex: String = chars.by_ref().take(2).collect();
                    out.extend(u8::from_str_radix(&hex, 16).ok());
                }
                Some(other) => out.extend(other.encode_utf8(&mut [0; 4]).as_bytes()),
                None => {}
            }
        } else {
            out.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    out
}

fn unescape(s: &str) -> String {
    String::from_utf8_lossy(&unescape_bytes(s)).into_owned()
}

fn unescape_path(s: &str) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(unescape_bytes(s)))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(unescape(s))
    }
}

/// Encodes a request as one line: `<token>\t<COMMAND>\t<args…>` (the arguments
/// escaped already).
fn encode(token: &str, command: &str, args: &[String]) -> String {
    let mut line = format!("{token}\t{command}");
    for a in args {
        line.push('\t');
        line += a;
    }
    line.push('\n');
    line
}

/// Splits a request line; the arguments are still escaped.
fn decode(line: &str) -> (String, String, Vec<String>) {
    let mut parts = line.trim_end_matches(['\r', '\n']).split('\t');
    let token = parts.next().unwrap_or_default().to_string();
    let command = parts.next().unwrap_or_default().to_string();
    (token, command, parts.map(str::to_string).collect())
}

fn parse_message(command: &str, args: &[String]) -> Option<Message> {
    match (command, args) {
        ("OPEN", [path]) => Some(Message::Open(unescape_path(path))),
        ("TAKE", [file, original, page, dirty]) => Some(Message::Take(TabTransfer {
            file: unescape_path(file),
            original: unescape_path(original),
            page: unescape(page).parse().ok()?,
            dirty: unescape(dirty) == "1",
        })),
        _ => None,
    }
}

fn message_args(m: &Message) -> (&'static str, Vec<String>) {
    match m {
        Message::Open(p) => ("OPEN", vec![escape_path(p)]),
        Message::Take(t) => (
            "TAKE",
            vec![
                escape_path(&t.file),
                escape_path(&t.original),
                t.page.to_string(),
                if t.dirty { "1" } else { "0" }.to_string(),
            ],
        ),
    }
}

fn format_window(info: &WindowInfo) -> String {
    let rect = match info.rect {
        Some([x, y, w, h]) => format!("{x} {y} {w} {h}"),
        None => "-".into(),
    };
    format!("{rect}\t{}\n", escape(&info.title))
}

fn parse_window(line: &str) -> WindowInfo {
    let (rect, title) = line.trim_end().split_once('\t').unwrap_or((line.trim_end(), ""));
    let nums: Vec<f32> = rect.split(' ').filter_map(|n| n.parse().ok()).collect();
    WindowInfo { rect: (nums.len() == 4).then(|| [nums[0], nums[1], nums[2], nums[3]]), title: unescape(title) }
}

/// This instance's listener and registry entry (removed on drop).
pub struct Server {
    pub messages: Receiver<Message>,
    pub window: Arc<Mutex<WindowInfo>>,
    registry_file: Option<PathBuf>,
    port: u16,
    token: String,
}

impl Server {
    /// Starts listening. `wake` is called when a message arrives.
    pub fn start(wake: impl Fn() + Send + 'static) -> std::io::Result<Server> {
        Self::start_in(registry_dir(), wake)
    }

    fn start_in(dir: Option<PathBuf>, wake: impl Fn() + Send + 'static) -> std::io::Result<Server> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let token = random_token();
        let window = Arc::new(Mutex::new(WindowInfo::default()));
        let (tx, rx) = std::sync::mpsc::channel();
        let (t, w) = (token.clone(), window.clone());
        std::thread::Builder::new().name("ipc".into()).spawn(move || serve(listener, t, w, tx, wake))?;
        let registry_file = dir.and_then(|dir| {
            std::fs::create_dir_all(&dir).ok()?;
            let file = dir.join(std::process::id().to_string());
            write_private(&file, &format!("{port} {token}\n")).ok()?;
            Some(file)
        });
        Ok(Server { messages: rx, window, registry_file, port, token })
    }

    /// Marks this window as the most recently used one (it then receives files
    /// opened from the desktop).
    pub fn touch(&self) {
        if let Some(f) = &self.registry_file {
            let _ = write_private(f, &format!("{} {}\n", self.port, self.token));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(f) = &self.registry_file {
            let _ = std::fs::remove_file(f);
        }
    }
}

fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, path)
}

fn serve(listener: TcpListener, token: String, window: Arc<Mutex<WindowInfo>>, tx: Sender<Message>, wake: impl Fn()) {
    for stream in listener.incoming().flatten() {
        let _ = stream.set_read_timeout(Some(TIMEOUT));
        let _ = stream.set_write_timeout(Some(TIMEOUT));
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            continue;
        }
        let (t, command, args) = decode(&line);
        if t != token {
            continue;
        }
        let mut stream = &stream;
        if command == "WINDOW" {
            let info = window.lock().map(|w| w.clone()).unwrap_or_default();
            let _ = stream.write_all(format_window(&info).as_bytes());
            continue;
        }
        match parse_message(&command, &args) {
            Some(m) => {
                let _ = stream.write_all(b"OK\n");
                if tx.send(m).is_err() {
                    return;
                }
                wake();
            }
            None => {
                let _ = stream.write_all(b"ERR\n");
            }
        }
    }
}

fn request(peer: &Peer, command: &str, args: &[String]) -> std::io::Result<String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], peer.port));
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.write_all(encode(&peer.token, command, args).as_bytes())?;
    let mut reply = String::new();
    BufReader::new(&stream).read_line(&mut reply)?;
    Ok(reply)
}

impl Peer {
    /// Sends a file or tab to this instance, which then comes to the front.
    pub fn send(&self, m: &Message) -> bool {
        allow_to_front(self.pid);
        let (command, args) = message_args(m);
        request(self, command, &args).is_ok_and(|r| r.starts_with("OK"))
    }

    pub fn window(&self) -> Option<WindowInfo> {
        request(self, "WINDOW", &[]).ok().map(|r| parse_window(&r))
    }
}

/// Windows lets a program come to the front only if the user just used it, so a
/// window receiving a file could stay hidden behind others. The sender was just used
/// (a double-click in Explorer starts it; a tab is dragged out of it) and passes that
/// permission on.
#[cfg(windows)]
fn allow_to_front(pid: u32) {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid) };
}

#[cfg(not(windows))]
fn allow_to_front(_pid: u32) {}

/// Other running instances, most recently used first. Entries of instances that
/// are gone are removed.
pub fn peers() -> Vec<Peer> {
    peers_in(registry_dir())
}

fn peers_in(dir: Option<PathBuf>) -> Vec<Peer> {
    let Some(dir) = dir else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    let me = std::process::id();
    let mut found: Vec<(std::time::SystemTime, Peer)> = Vec::new();
    for e in entries.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        if pid == me {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let mut parts = text.split_whitespace();
        let (Some(port), Some(token)) = (parts.next().and_then(|p| p.parse().ok()), parts.next()) else {
            continue;
        };
        let peer = Peer { pid, port, token: token.to_string() };
        if !alive(pid) {
            let _ = std::fs::remove_file(e.path());
            continue;
        }
        // Alive if it answers; stale entries (crashed instances) are cleaned up.
        if peer.window().is_none() {
            let _ = std::fs::remove_file(e.path());
            continue;
        }
        let modified = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        found.push((modified, peer));
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processes_that_are_gone_are_skipped_at_once() {
        assert!(alive(std::process::id()));
        // A process that has finished.
        let mut child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "true" })
            .args(if cfg!(windows) { &["/C", "exit"][..] } else { &[][..] })
            .spawn()
            .unwrap();
        let gone = child.id();
        child.wait().unwrap();
        if cfg!(any(windows, target_os = "linux")) {
            assert!(!alive(gone));
            // Its start-up lock does not make the next start wait.
            let dir = std::env::temp_dir().join(format!("magic-pdf-lock-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(STARTUP_LOCK), gone.to_string()).unwrap();
            assert!(claim_startup_in(Some(dir.clone())), "a lock left by a finished process is free");
            // One held by a running process is not.
            assert!(!claim_startup_in(Some(dir.clone())));
            std::fs::remove_dir_all(dir).ok();
        }
    }

    #[test]
    fn encoding_round_trip_with_awkward_paths() {
        let t = TabTransfer {
            file: PathBuf::from("/tmp/a\tb\\c\nd.pdf"),
            original: PathBuf::from(r"C:\Users\Me\My Files\x.pdf"),
            page: 12,
            dirty: true,
        };
        let (cmd, args) = message_args(&Message::Take(t.clone()));
        let (token, command, back) = decode(&encode("secret", cmd, &args));
        assert_eq!(token, "secret");
        assert_eq!(parse_message(&command, &back), Some(Message::Take(t)));
        let info = WindowInfo { rect: Some([10.0, 20.0, 800.0, 600.0]), title: "a\tb — magic-pdf".into() };
        assert_eq!(parse_window(&format_window(&info)), info);
        // A carriage return at the end of a file name (allowed on Linux and macOS).
        let open = Message::Open(PathBuf::from("/tmp/odd name\r"));
        let (cmd, args) = message_args(&open);
        let (_, command, back) = decode(&encode("secret", cmd, &args));
        assert_eq!(parse_message(&command, &back), Some(open));
        // A file name that is not UTF-8 (Linux, macOS) arrives unchanged.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let latin1 = PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/Bericht \xe4 \\x41.pdf"));
            let open = Message::Open(latin1);
            let (cmd, args) = message_args(&open);
            let (_, command, back) = decode(&encode("secret", cmd, &args));
            assert_eq!(parse_message(&command, &back), Some(open));
        }
        let none = WindowInfo { rect: None, title: String::new() };
        assert_eq!(parse_window(&format_window(&none)), none);
    }

    #[test]
    fn instances_find_and_talk_to_each_other() {
        let dir = std::env::temp_dir().join(format!("magic-pdf-ipc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let server = Server::start_in(Some(dir.clone()), || {}).unwrap();
        *server.window.lock().unwrap() =
            WindowInfo { rect: Some([1.0, 2.0, 3.0, 4.0]), title: "doc.pdf — magic-pdf".into() };
        // Pretend to be another process: the registry entry carries our own pid,
        // so read it directly instead of through `peers_in` (which skips itself).
        let text = std::fs::read_to_string(dir.join(std::process::id().to_string())).unwrap();
        let mut parts = text.split_whitespace();
        let peer =
            Peer { pid: 0, port: parts.next().unwrap().parse().unwrap(), token: parts.next().unwrap().to_string() };
        assert_eq!(peer.window().unwrap().title, "doc.pdf — magic-pdf");
        assert!(peer.send(&Message::Open(PathBuf::from("/x/y.pdf"))));
        assert_eq!(server.messages.recv_timeout(TIMEOUT).unwrap(), Message::Open(PathBuf::from("/x/y.pdf")));
        // A wrong token is ignored.
        let intruder = Peer { token: "guess".into(), ..peer.clone() };
        assert!(!intruder.send(&Message::Open(PathBuf::from("/evil.pdf"))));
        assert!(server.messages.recv_timeout(Duration::from_millis(300)).is_err());
        // The start-up lock: taken once, released only by its holder.
        assert!(claim_startup_in(Some(dir.clone())), "first start takes the lock");
        assert!(!claim_startup_in(Some(dir.clone())), "a second start at the same time waits");
        release_startup_in(Some(dir.clone()));
        assert!(claim_startup_in(Some(dir.clone())), "free again");
        std::fs::write(dir.join(STARTUP_LOCK), "12345").unwrap();
        release_startup_in(Some(dir.clone()));
        assert!(dir.join(STARTUP_LOCK).exists(), "another process's lock is left alone");
        std::fs::remove_file(dir.join(STARTUP_LOCK)).unwrap();
        // A stale entry (no process listening) is cleaned up.
        std::fs::write(dir.join("999999999"), "1 nothing\n").unwrap();
        assert!(peers_in(Some(dir.clone())).is_empty());
        assert!(!dir.join("999999999").exists());
        drop(server);
        assert!(!dir.join(std::process::id().to_string()).exists(), "registry entry removed");
        std::fs::remove_dir_all(&dir).ok();
    }
}
