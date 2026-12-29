use crate::Shared;
use kyber_share::Error;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;
use tokio::sync::oneshot;

pub struct Payload {
    pub hash: String,
    pub secret: String,
    /// Resolves when the payload has exited: the loader then closes its connection.
    pub exited: oneshot::Receiver<()>,
}

/// Sends the payload to the ELF loader, which hands the connection over as its stdout.
pub fn launch(loader: SocketAddr, elf: &[u8], shared: Arc<Shared>) -> Result<Payload, Error> {
    let mut stream = TcpStream::connect_timeout(&loader, Duration::from_secs(3))
        .map_err(|e| format!("chargeur ELF injoignable ({loader}) : {e}"))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(elf)?;

    let (line_tx, line_rx) = mpsc::channel();
    let (exit_tx, exited) = oneshot::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            // This line carries the session secret: keep it out of the log.
            if let Some(keys) = line.strip_prefix("LISTEN ") {
                let _ = line_tx.send(keys.to_owned());
            } else {
                shared.log(&format!("ps5: {line}"));
            }
        }
        let _ = exit_tx.send(());
    });
    let keys = line_rx.recv_timeout(Duration::from_secs(15)).map_err(|_| "le payload n'a pas demarre")?;
    let (hash, secret) = keys.split_once(' ').ok_or("reponse du payload illisible")?;
    Ok(Payload { hash: hash.to_owned(), secret: secret.to_owned(), exited })
}
