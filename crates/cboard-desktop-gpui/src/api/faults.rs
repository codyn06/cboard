//! A proxy in front of a test server that spoils chosen scene writes.

use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Fault {
    Pass,
    /// Answers 500, and the server never sees the write.
    Break,
    /// Answers 400, and the server never sees the write.
    Refuse,
    /// The server handles the write, and the client never sees the answer.
    LoseAnswer,
}

pub(crate) struct Faults {
    pub base_url: String,
    next: Arc<Mutex<VecDeque<Fault>>>,
}

impl Faults {
    pub fn before(server_url: &str) -> Self {
        let server = server_url.trim_start_matches("http://").to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let own = listener.local_addr().unwrap().to_string();
        let next: Arc<Mutex<VecDeque<Fault>>> = Arc::default();
        let (faults, name) = (Arc::clone(&next), own.clone());
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let (faults, name, server) = (Arc::clone(&faults), name.clone(), server.clone());
                std::thread::spawn(move || pass(client, &name, &server, &faults));
            }
        });
        Self {
            base_url: format!("http://{own}"),
            next,
        }
    }

    /// What happens to the next writes, in order. Later ones pass.
    pub fn plan(&self, faults: &[Fault]) {
        self.next.lock().unwrap().extend(faults);
    }

    /// Every planned fault has happened.
    pub fn done(&self) -> bool {
        self.next.lock().unwrap().is_empty()
    }
}

/// Handles one request, then closes the connection.
fn pass(
    mut client: TcpStream,
    own: &str,
    server: &str,
    faults: &Mutex<VecDeque<Fault>>,
) -> Option<()> {
    let mut read = Vec::new();
    let mut buf = [0; 16 * 1024];
    let end = loop {
        let n = client.read(&mut buf).ok().filter(|n| *n > 0)?;
        read.extend_from_slice(&buf[..n]);
        if let Some(i) = read.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
    };
    let head = String::from_utf8(read[..end].to_vec()).ok()?;
    let mut body = read.split_off(end + 4);
    let length = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, v)| v.trim().parse().unwrap());
    while body.len() < length {
        let n = client.read(&mut buf).ok().filter(|n| *n > 0)?;
        body.extend_from_slice(&buf[..n]);
    }
    let write = head.starts_with("POST ") && head.contains("/scene/ops ");
    let fault = write
        .then(|| faults.lock().unwrap().pop_front())
        .flatten()
        .unwrap_or(Fault::Pass);
    let answer = match fault {
        Fault::Break => canned("500 Internal Server Error"),
        Fault::Refuse => canned("400 Bad Request"),
        Fault::Pass | Fault::LoseAnswer => {
            let head = head.replace(own, server);
            let mut upstream = TcpStream::connect(server).ok()?;
            write!(upstream, "{head}\r\nconnection: close\r\n\r\n").ok()?;
            upstream.write_all(&body).ok()?;
            let mut answer = Vec::new();
            upstream.read_to_end(&mut answer).ok()?;
            answer
        }
    };
    if fault != Fault::LoseAnswer {
        client.write_all(&answer).ok()?;
    }
    client.shutdown(Shutdown::Write).ok()
}

fn canned(status: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: 0\r\n\r\n").into_bytes()
}
