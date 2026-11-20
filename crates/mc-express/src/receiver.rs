//! Accepting the data connections a transfer opens.
//!
//! The shape is known from captures: this side listens on a TCP port, the peer
//! opens several connections, seven of them send six zero bytes and stop, and one
//! carries the payload after a sixteen-bit header length and that many header
//! bytes.
//!
//! What is **not** known is the key. The payload is encrypted — 8.00 bits per byte
//! over the first 64 KB, with no file magic anywhere — so this module can accept a
//! connection and store what arrives, but it cannot turn those bytes into a file.
//! That is stated plainly rather than hidden behind a function called `receive_file`
//! that returns ciphertext.
//!
//! Storing the bytes anyway is useful: it proves the plumbing end to end, it keeps
//! the transfer for later analysis, and the day the key is available it becomes a
//! file with one extra step.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::ingress::{IncomingConnection, IngressError, PREAMBLE_LEN};

/// Something went wrong accepting a transfer.
#[derive(Debug, thiserror::Error)]
pub enum ReceiveError {
    /// The listening socket could not be created or used.
    #[error("listener: {0}")]
    Listen(#[from] std::io::Error),
    /// A connection did not start the way a transfer connection does.
    #[error("connection: {0}")]
    Ingress(#[from] IngressError),
    /// The body could not be stored.
    #[error("storing the body: {0}")]
    Store(std::io::Error),
}

/// What one accepted connection turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    /// Whether the connection carried data or only a preamble.
    pub carries_data: bool,
    /// Length of the header that followed the preamble.
    pub header_len: usize,
    /// Bytes stored from the body.
    pub body_len: u64,
    /// Where the body was written, when there was one.
    pub stored_at: Option<PathBuf>,
}

/// Listens for the connections a transfer opens.
#[derive(Debug)]
pub struct Receiver {
    listener: TcpListener,
    directory: PathBuf,
    next_index: u32,
}

impl Receiver {
    /// Binds a listening socket and prepares to store bodies under `directory`.
    pub fn bind(address: &str, directory: &Path) -> Result<Self, ReceiveError> {
        let listener = TcpListener::bind(address)?;
        std::fs::create_dir_all(directory).map_err(ReceiveError::Store)?;
        Ok(Self {
            listener,
            directory: directory.to_path_buf(),
            next_index: 0,
        })
    }

    /// The address actually bound, which matters when the port was zero.
    pub fn local_address(&self) -> Result<std::net::SocketAddr, ReceiveError> {
        Ok(self.listener.local_addr()?)
    }

    /// Accepts one connection and stores whatever body it carries.
    ///
    /// A connection that sends only the preamble is a normal outcome, not an error:
    /// seven of the eight connections in a captured transfer do exactly that.
    pub fn accept(&mut self) -> Result<Accepted, ReceiveError> {
        let (stream, _peer) = self.listener.accept()?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        self.accept_stream(stream)
    }

    /// Handles an already-open connection, which is what a test uses.
    pub fn accept_stream(&mut self, stream: TcpStream) -> Result<Accepted, ReceiveError> {
        let connection = IncomingConnection::accept(stream)?;
        let header_len = connection.header().len();
        if !connection.carries_data() {
            return Ok(Accepted {
                carries_data: false,
                header_len,
                body_len: 0,
                stored_at: None,
            });
        }

        let index = self.next_index;
        self.next_index = self.next_index.wrapping_add(1);
        let path = self.directory.join(format!("body-{index:03}.bin"));
        let mut reader = connection.into_body();
        let mut file = std::fs::File::create(&path).map_err(ReceiveError::Store)?;
        let body_len = std::io::copy(&mut reader, &mut file).map_err(ReceiveError::Store)?;
        file.flush().map_err(ReceiveError::Store)?;

        Ok(Accepted {
            carries_data: true,
            header_len,
            body_len,
            stored_at: Some(path),
        })
    }

    /// The preamble length every connection starts with.
    #[must_use]
    pub const fn preamble_len() -> usize {
        PREAMBLE_LEN
    }
}

/// Reads a body from `reader` into `path`, returning how many bytes were stored.
pub fn store_body<R: Read>(mut reader: R, path: &Path) -> Result<u64, ReceiveError> {
    let mut file = std::fs::File::create(path).map_err(ReceiveError::Store)?;
    let written = std::io::copy(&mut reader, &mut file).map_err(ReceiveError::Store)?;
    file.flush().map_err(ReceiveError::Store)?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;
    use std::thread;

    /// The first 40 bytes captured on a real main data connection.
    const MAIN_HEAD: &str =
        "00000000000000200060e7daf0f3b1d835c8e1d810cff4045f2aa9fcf2f34449a2c3edb0bd604296";

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap_or(0))
            .collect()
    }

    #[test]
    fn a_preamble_only_connection_is_not_an_error() {
        let directory = std::env::temp_dir().join("mcl-receive-short");
        let _ = std::fs::remove_dir_all(&directory);
        let mut receiver = Receiver::bind("127.0.0.1:0", &directory).expect("binds");
        let address = receiver.local_address().expect("address");

        let writer = thread::spawn(move || {
            let mut stream = TcpStream::connect(address).expect("connects");
            stream.write_all(&[0_u8; 6]).expect("writes");
        });
        let accepted = receiver.accept().expect("accepts");
        writer.join().expect("thread");
        assert!(!accepted.carries_data);
        assert_eq!(accepted.header_len, 0);
        assert_eq!(accepted.body_len, 0);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_data_connection_stores_its_body() {
        let directory = std::env::temp_dir().join("mcl-receive-body");
        let _ = std::fs::remove_dir_all(&directory);
        let mut receiver = Receiver::bind("127.0.0.1:0", &directory).expect("binds");
        let address = receiver.local_address().expect("address");

        let head = hex(MAIN_HEAD);
        let payload = vec![0xAB_u8; 500];
        let writer = thread::spawn({
            let head = head.clone();
            let payload = payload.clone();
            move || {
                let mut stream = TcpStream::connect(address).expect("connects");
                stream.write_all(&head).expect("head");
                stream.write_all(&payload).expect("payload");
            }
        });
        let accepted = receiver.accept().expect("accepts");
        writer.join().expect("thread");

        assert!(accepted.carries_data);
        assert_eq!(accepted.header_len, 32, "the captured header is 32 bytes");
        assert_eq!(accepted.body_len, 500);
        let path = accepted.stored_at.expect("stored");
        let stored = std::fs::read(&path).expect("read back");
        assert_eq!(
            stored, payload,
            "the header must not be written into the body"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn it_binds_an_ephemeral_port_and_reports_it() {
        let directory = std::env::temp_dir().join("mcl-receive-bind");
        let receiver = Receiver::bind("127.0.0.1:0", &directory).expect("binds");
        let address = receiver.local_address().expect("address");
        assert_ne!(address.port(), 0);
        assert_eq!(Receiver::preamble_len(), 6);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
