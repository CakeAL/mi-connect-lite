//! Local capture of framed `ExpressChannel` data connections.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::ingress::{IngressError, RecordReader};

/// A failure receiving or saving a data stream.
#[derive(Debug, thiserror::Error)]
pub enum ReceiveError {
    /// The listening socket could not be created or used.
    #[error("listener: {0}")]
    Listen(#[from] io::Error),
    /// The stream ended inside a record or contained an oversized record.
    #[error("connection: {0}")]
    Ingress(#[from] IngressError),
    /// The capture could not be stored.
    #[error("storing the capture: {0}")]
    Store(io::Error),
}

/// Result of accepting one connection.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Accepted {
    /// Total number of records, including control records on the data plane.
    pub records: u64,
    /// Total encoded payload bytes, excluding record headers.
    pub body_len: u64,
    /// Path of the capture containing the original records in wire order.
    pub stored_at: Option<PathBuf>,
}

/// Listens for the TCP data connections a transfer opens.
#[derive(Debug)]
pub struct Receiver {
    listener: TcpListener,
    directory: PathBuf,
    next_index: u64,
}

impl Receiver {
    /// Binds a listening socket and prepares the capture directory.
    pub fn bind(address: &str, directory: &Path) -> Result<Self, ReceiveError> {
        let listener = TcpListener::bind(address)?;
        std::fs::create_dir_all(directory).map_err(ReceiveError::Store)?;
        Ok(Self {
            listener,
            directory: directory.to_path_buf(),
            next_index: 0,
        })
    }

    /// Address actually bound, including the assigned ephemeral port.
    pub fn local_address(&self) -> Result<SocketAddr, ReceiveError> {
        Ok(self.listener.local_addr()?)
    }

    /// Accepts one connection and captures its records.
    pub fn accept(&mut self) -> Result<Accepted, ReceiveError> {
        let (stream, _peer) = self.listener.accept()?;
        self.accept_stream(stream)
    }

    /// Captures an already-open connection.
    pub fn accept_stream(&mut self, stream: TcpStream) -> Result<Accepted, ReceiveError> {
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        let mut stream = RecordReader::new(stream);
        let Some(mut record) = stream.next_record()? else {
            return Ok(Accepted::default());
        };
        let (path, mut file) = self.create_capture().map_err(ReceiveError::Store)?;
        let result = (|| {
            let mut accepted = Accepted::default();
            loop {
                file.write_all(&record.header)
                    .map_err(ReceiveError::Store)?;
                file.write_all(&record.payload)
                    .map_err(ReceiveError::Store)?;
                accepted.records += 1;
                accepted.body_len += record.payload.len() as u64;
                let Some(next) = stream.next_record()? else {
                    break;
                };
                record = next;
            }
            file.flush().map_err(ReceiveError::Store)?;
            accepted.stored_at = Some(path.clone());
            Ok(accepted)
        })();
        drop(file);
        if result.is_err() {
            let _ = std::fs::remove_file(path);
        }
        result
    }

    fn create_capture(&mut self) -> io::Result<(PathBuf, File)> {
        loop {
            let index = self.next_index;
            self.next_index += 1;
            let path = self.directory.join(format!("stream-{index:03}.express"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok((path, file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn captures_full_records_and_preserves_existing_streams() {
        let directory = std::env::temp_dir().join(format!("mcl-express-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let existing = directory.join("stream-000.express");
        std::fs::write(&existing, b"existing").unwrap();
        let mut receiver = Receiver::bind("127.0.0.1:0", &directory).unwrap();
        let address = receiver.local_address().unwrap();
        let data = vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0xab, 0xcd];
        let outgoing = data.clone();
        let writer = thread::spawn(move || {
            TcpStream::connect(address)
                .unwrap()
                .write_all(&[0; 6])
                .unwrap();
            TcpStream::connect(address)
                .unwrap()
                .write_all(&outgoing)
                .unwrap();
            TcpStream::connect(address)
                .unwrap()
                .write_all(&outgoing[..11])
                .unwrap();
        });

        assert_eq!(receiver.accept().unwrap(), Accepted::default());
        let result = receiver.accept().unwrap();
        assert_eq!((result.records, result.body_len), (1, 2));
        assert_eq!(std::fs::read(result.stored_at.unwrap()).unwrap(), data);
        assert_eq!(std::fs::read(existing).unwrap(), b"existing");
        assert!(matches!(receiver.accept(), Err(ReceiveError::Ingress(_))));
        assert!(!directory.join("stream-002.express").exists());
        writer.join().unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }
}
