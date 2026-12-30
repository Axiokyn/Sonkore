//! A connection of the app's and, at its other end, zbus: another
//! implementation of D-Bus, that calls what is served as the desktop would.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use axiokyn_base::bus::Bus;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;

/// Lets in who is at the other end, as a bus does before the first message.
/// Read a byte at a time: messages can come right after the last line.
pub fn let_in(mut stream: &UnixStream) {
    let mut line = Vec::new();
    loop {
        let mut one = [0];
        stream.read_exact(&mut one).unwrap();
        line.push(one[0]);
        if !line.ends_with(b"\r\n") {
            continue;
        }
        let answer: &[u8] = match line.trim_ascii_start() {
            b"BEGIN\r\n" => return,
            l if l.strip_prefix(b"\0").unwrap_or(l).starts_with(b"AUTH EXTERNAL") => {
                b"OK 0123456789abcdef0123456789abcdef\r\n"
            }
            _ => b"ERROR\r\n",
        };
        stream.write_all(answer).unwrap();
        line.clear();
    }
}

/// (the app's side, the desktop's)
#[allow(deprecated)] // unix_stream: fine without the tokio feature
pub fn pair() -> (Bus, Connection) {
    let (a, b) = UnixStream::pair().unwrap();
    let server = std::thread::spawn(move || {
        let_in(&a);
        Bus::over(a).unwrap()
    });
    let client = Builder::unix_stream(b).p2p().method_timeout(Duration::from_secs(5)).build().unwrap();
    // It serves things too: it has to be listening before any call comes.
    let _ = client.object_server();
    std::thread::sleep(Duration::from_millis(100));
    (server.join().unwrap(), client)
}
