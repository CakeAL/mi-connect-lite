//! A one-line IPC protocol so short-lived commands can steer the long-running
//! receiver.
//!
//! mcl accept <operation-id> cannot simply spawn its own SDK host: the
//! operationId belongs to the transfer session of the process that received
//! it. Confirmation therefore has to reach that process. The receiver binds an
//! endpoint at control.sock under the state directory - a Unix socket on
//! macOS, an endpoint file holding a loopback TCP port plus an auth token on
//! Windows - and the mcl accept, mcl reject and mcl pending commands connect
//! to it, write one JSON line, and read one back.
//!
//! If no receiver is running the client fails with a message that says so,
//! rather than starting a second host that could never know the operation.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

#[cfg(windows)]
use std::net::{SocketAddr, TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// How long a client waits for the receiver's answer.
pub const TIMEOUT: Duration = Duration::from_secs(15);

/// How long a client waits for the loopback TCP connection itself.
#[cfg(windows)]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// A command from a short-lived CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Accept an incoming transfer.
    Accept(String),
    /// Reject an incoming transfer.
    Reject(String),
    /// List transfers that have not finished.
    Pending,
    /// Describe the receiver.
    Status,
}

impl Command {
    /// Encodes the command as the one line the server reads.
    #[must_use]
    pub fn encode(&self) -> String {
        match self {
            Self::Accept(operation) => {
                json!({"command": "accept", "operationId": operation}).to_string()
            }
            Self::Reject(operation) => {
                json!({"command": "reject", "operationId": operation}).to_string()
            }
            Self::Pending => json!({"command": "pending"}).to_string(),
            Self::Status => json!({"command": "status"}).to_string(),
        }
    }

    /// Decodes the one line a client wrote.
    pub fn decode(line: &str) -> Result<Self, String> {
        let value: Value =
            serde_json::from_str(line).map_err(|error| format!("invalid JSON: {error}"))?;
        let name = value
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing command".to_owned())?;
        let operation = || {
            value
                .get("operationId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| "missing operationId".to_owned())
        };
        match name {
            "accept" => Ok(Self::Accept(operation()?)),
            "reject" => Ok(Self::Reject(operation()?)),
            "pending" => Ok(Self::Pending),
            "status" => Ok(Self::Status),
            other => Err(format!("unknown command `{other}`")),
        }
    }
}

/// One client request waiting for the receiver's answer.
pub struct Incoming {
    /// What the client asked for.
    pub command: Command,
    answer: Sender<String>,
}

impl Incoming {
    /// Answers the client with a JSON object.
    pub fn respond(self, reply: &Value) {
        let _ = self.answer.send(reply.to_string());
    }

    /// Answers the client with an error object.
    pub fn fail(self, message: impl Into<String>) {
        self.respond(&json!({"ok": false, "error": message.into()}));
    }
}

/// The server end of the control endpoint.
pub struct Listener {
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Listener {
    /// The endpoint path this listener owns.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The connected half of the control transport.
#[cfg(unix)]
type ControlStream = UnixStream;

/// The connected half of the control transport.
#[cfg(windows)]
type ControlStream = TcpStream;

/// Endpoint file contents on Windows: the loopback port and the auth token.
#[cfg(windows)]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct EndpointFile {
    /// Loopback TCP port the receiver listens on.
    port: u16,
    /// Secret clients must echo as their first line.
    token: String,
}

/// The listening half of the control transport.
#[cfg(unix)]
struct ControlEndpoint {
    listener: UnixListener,
    /// Socket path, removed when the listener goes away.
    path: PathBuf,
}

#[cfg(unix)]
impl ControlEndpoint {
    /// Binds the Unix socket and replaces a stale socket file.
    fn bind(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        // A live receiver on this path is a conflict, not a stale file: binding
        // would silently cut the running receiver off from mcl accept.
        if path.exists() {
            if UnixStream::connect(path).is_ok() {
                return Err(format!(
                    "a receiver is already running on {}",
                    path.display()
                ));
            }
            // The socket is stale, so replace it.
            std::fs::remove_file(path)
                .map_err(|error| format!("cannot replace {}: {error}", path.display()))?;
        }
        let listener = UnixListener::bind(path)
            .map_err(|error| format!("cannot bind {}: {error}", path.display()))?;
        Ok(Self {
            listener,
            path: path.to_path_buf(),
        })
    }

    /// Accepts one client connection.
    fn accept(&self) -> std::io::Result<ControlStream> {
        self.listener.accept().map(|(stream, _)| stream)
    }

    /// Switches the listener between polling and blocking.
    fn set_nonblocking(&self, on: bool) -> std::io::Result<()> {
        self.listener.set_nonblocking(on)
    }
}

#[cfg(unix)]
impl Drop for ControlEndpoint {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The listening half of the control transport.
#[cfg(windows)]
struct ControlEndpoint {
    listener: TcpListener,
    /// Secret clients must echo as their first line.
    token: String,
    /// Endpoint file path, removed when the listener goes away.
    path: PathBuf,
}

#[cfg(windows)]
impl ControlEndpoint {
    /// Binds a loopback TCP port and records it with an auth token in path.
    ///
    /// std has no named-pipe server, so Windows speaks the same line protocol
    /// over 127.0.0.1 on an ephemeral port. The endpoint file stores the port
    /// plus a token the client must echo as its first line; the file lives
    /// inside the user profile, whose default ACLs keep other local users from
    /// reading it.
    fn bind(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        // A live receiver on this port is a conflict, not a stale file.
        if path.exists() {
            if receiver_alive(path) {
                return Err(format!(
                    "a receiver is already running on {}",
                    path.display()
                ));
            }
            std::fs::remove_file(path)
                .map_err(|error| format!("cannot replace {}: {error}", path.display()))?;
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|error| format!("cannot bind the control port: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("cannot read the control port: {error}"))?
            .port();
        let token = generate_token();
        let file = EndpointFile {
            port,
            token: token.clone(),
        };
        let rendered = serde_json::to_string(&file)
            .map_err(|error| format!("cannot encode the control endpoint: {error}"))?;
        std::fs::write(path, rendered)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        Ok(Self {
            listener,
            token,
            path: path.to_path_buf(),
        })
    }

    /// Accepts one client connection.
    fn accept(&self) -> std::io::Result<ControlStream> {
        self.listener.accept().map(|(stream, _)| stream)
    }

    /// Switches the listener between polling and blocking.
    fn set_nonblocking(&self, on: bool) -> std::io::Result<()> {
        self.listener.set_nonblocking(on)
    }
}

#[cfg(windows)]
impl Drop for ControlEndpoint {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Whether a receiver is accepting connections recorded in path.
#[cfg(windows)]
fn receiver_alive(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(file) = serde_json::from_str::<EndpointFile>(&text) else {
        return false;
    };
    let address = SocketAddr::from(([127, 0, 0, 1], file.port));
    TcpStream::connect_timeout(&address, Duration::from_millis(300)).is_ok()
}

/// Generates the shared secret for the loopback control transport.
///
/// std has no RNG, so several cheap entropy sources are mixed through
/// splitmix64. The token only has to stop processes that cannot read the
/// endpoint file, which sits inside the user profile behind its default ACLs.
#[cfg(windows)]
fn generate_token() -> String {
    fn splitmix(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    // A stack address adds ASLR entropy without pulling in an RNG crate.
    let anchor = 0u64;
    let mut state = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
        })
        ^ (u64::from(std::process::id()) << 32)
        ^ (std::ptr::from_ref(&anchor) as u64);
    let mut token = String::with_capacity(32);
    for _ in 0..4 {
        let chunk = format!("{:016x}", splitmix(&mut state));
        token.push_str(&chunk[..8]);
    }
    token
}

/// Reads and validates the endpoint file recorded by the listener.
#[cfg(windows)]
fn read_endpoint_file(path: &Path) -> Result<EndpointFile, String> {
    let text = std::fs::read_to_string(path).map_err(|_| {
        format!(
            "no receiver is running ({}); start mcl receive or mcl serve",
            path.display()
        )
    })?;
    serde_json::from_str(&text).map_err(|error| {
        format!(
            "the control endpoint {} is corrupt: {error}",
            path.display()
        )
    })
}

/// Binds the control endpoint and forwards requests to incoming.
///
/// A stale endpoint from a crashed receiver is replaced. The listener thread is
/// detached; dropping the returned Listener removes the endpoint file so a
/// later start does not see a stale endpoint.
pub fn listen(path: &Path) -> Result<(Listener, Receiver<Incoming>), String> {
    let endpoint = ControlEndpoint::bind(path)?;
    // A filesystem socket in the user's state directory is already private to
    // the account, so only the Windows loopback transport needs a token.
    #[cfg(windows)]
    let expected = Some(endpoint.token.clone());
    #[cfg(unix)]
    let expected: Option<String> = None;
    let (sender, receiver) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    endpoint
        .set_nonblocking(true)
        .map_err(|error| format!("cannot poll {}: {error}", path.display()))?;
    thread::Builder::new()
        .name("mcl-control".to_owned())
        .spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match endpoint.accept() {
                    Ok(stream) => {
                        let _ = stream.set_nonblocking(false);
                        serve(stream, &sender, expected.as_deref());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => break,
                }
            }
        })
        .map_err(|error| format!("cannot start the control thread: {error}"))?;
    Ok((
        Listener {
            path: path.to_path_buf(),
            stop,
        },
        receiver,
    ))
}

/// Reads one request from a client, asks the receiver, and writes the answer.
fn serve(mut stream: ControlStream, sender: &Sender<Incoming>, token: Option<&str>) {
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let _ = stream.set_write_timeout(Some(TIMEOUT));
    let reader_stream = match stream.try_clone() {
        Ok(clone) => clone,
        Err(error) => {
            let _ = writeln!(
                stream,
                "{}",
                json!({"ok": false, "error": error.to_string()})
            );
            return;
        }
    };
    let mut reader = BufReader::new(reader_stream);
    let mut line = String::new();
    if let Err(error) = reader.read_line(&mut line) {
        let _ = writeln!(
            stream,
            "{}",
            json!({"ok": false, "error": error.to_string()})
        );
        return;
    }
    if let Some(expected) = token {
        if line.trim() != expected {
            let _ = writeln!(
                stream,
                "{}",
                json!({"ok": false, "error": "invalid control token"})
            );
            return;
        }
        line.clear();
        if let Err(error) = reader.read_line(&mut line) {
            let _ = writeln!(
                stream,
                "{}",
                json!({"ok": false, "error": error.to_string()})
            );
            return;
        }
    }
    let command = match Command::decode(&line) {
        Ok(command) => command,
        Err(error) => {
            let _ = writeln!(stream, "{}", json!({"ok": false, "error": error}));
            return;
        }
    };
    let (answer, receiver) = mpsc::channel();
    if sender.send(Incoming { command, answer }).is_err() {
        let _ = writeln!(
            stream,
            "{}",
            json!({"ok": false, "error": "the receiver is shutting down"})
        );
        return;
    }
    let reply = match receiver.recv_timeout(TIMEOUT) {
        Ok(reply) => reply,
        Err(RecvTimeoutError::Timeout) => {
            json!({"ok": false, "error": "the receiver did not answer in time"}).to_string()
        }
        Err(RecvTimeoutError::Disconnected) => {
            json!({"ok": false, "error": "the receiver is shutting down"}).to_string()
        }
    };
    let _ = writeln!(stream, "{reply}");
}

/// Sends one command to a running receiver and returns its JSON answer.
pub fn request(path: &Path, command: &Command) -> Result<Value, String> {
    let mut stream = {
        #[cfg(unix)]
        {
            UnixStream::connect(path).map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => format!(
                    "no receiver is running ({}); start mcl receive or mcl serve",
                    path.display()
                ),
                _ => format!("cannot connect to {}: {error}", path.display()),
            })?
        }
        #[cfg(windows)]
        {
            let endpoint = read_endpoint_file(path)?;
            let address = SocketAddr::from(([127, 0, 0, 1], endpoint.port));
            let mut stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).map_err(
                |error| match error.kind() {
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut => {
                        format!(
                            "no receiver is running ({}); start mcl receive or mcl serve",
                            path.display()
                        )
                    }
                    _ => format!("cannot connect to {}: {error}", path.display()),
                },
            )?;
            writeln!(stream, "{}", endpoint.token)
                .map_err(|error| format!("cannot send the control token: {error}"))?;
            stream
        }
    };
    stream
        .set_read_timeout(Some(TIMEOUT))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(TIMEOUT))
        .map_err(|error| error.to_string())?;
    stream
        .write_all(command.encode().as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .and_then(|()| stream.flush())
        .map_err(|error| format!("cannot send the command: {error}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|error| format!("cannot read the answer: {error}"))?;
    serde_json::from_str(line.trim())
        .map_err(|error| format!("the receiver answered with invalid JSON: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("mcl-control-{}-{name}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn commands_round_trip_through_one_line() {
        for command in [
            Command::Accept("op-1".to_owned()),
            Command::Reject("op-2".to_owned()),
            Command::Pending,
            Command::Status,
        ] {
            assert_eq!(Command::decode(&command.encode()).unwrap(), command);
        }
    }

    #[test]
    fn malformed_commands_are_rejected_with_a_reason() {
        assert!(Command::decode("not json").unwrap_err().contains("JSON"));
        assert!(Command::decode("{}").unwrap_err().contains("command"));
        assert!(
            Command::decode(r#"{"command":"accept"}"#)
                .unwrap_err()
                .contains("operationId")
        );
        assert!(
            Command::decode(r#"{"command":"explode"}"#)
                .unwrap_err()
                .contains("unknown")
        );
    }

    #[test]
    fn a_client_reaches_a_listening_receiver() {
        let path = scratch("roundtrip");
        let (listener, incoming) = listen(&path).unwrap();
        assert_eq!(listener.path(), path);

        let client_path = path.clone();
        let client = thread::spawn(move || request(&client_path, &Command::Pending).unwrap());
        let request = incoming.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.command, Command::Pending);
        request.respond(&json!({"ok": true, "pending": []}));
        let reply = client.join().unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["pending"].as_array().unwrap().len(), 0);
        drop(listener);
        assert!(!path.exists());
    }

    #[test]
    fn a_missing_receiver_is_reported_as_such() {
        let path = scratch("missing");
        let error = request(&path, &Command::Status).unwrap_err();
        assert!(error.contains("no receiver is running"), "{error}");
    }

    #[test]
    fn a_receiver_that_went_away_is_reported_to_the_client() {
        let path = scratch("unanswered");
        let (_listener, incoming) = listen(&path).unwrap();
        let client_path = path.clone();
        let client = thread::spawn(move || request(&client_path, &Command::Status));
        // Take the request, then drop the receiver without answering: the
        // listener reports a shutdown instead of leaving the client hanging.
        let pending = incoming.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(incoming);
        drop(pending);
        let reply = client.join().unwrap().unwrap();
        assert_eq!(reply["ok"], false);
        assert!(reply["error"].as_str().unwrap().contains("shutting down"));
    }

    #[cfg(windows)]
    #[test]
    fn the_endpoint_file_holds_the_port_and_token() {
        let path = scratch("endpoint");
        let (listener, _incoming) = listen(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let file: EndpointFile = serde_json::from_str(&text).unwrap();
        assert!(file.port > 0);
        assert_eq!(file.token.len(), 32);
        drop(listener);
        assert!(!path.exists());
    }
}
