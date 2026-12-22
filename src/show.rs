//! Shows the screen of a computer: as a web page that this computer serves to itself, and as a PNG file.

use crate::quick::graphics::{HEIGHT, WIDTH};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const PAGE: &str = include_str!("show.html");

/// The last picture, and how many there were
type Last = Arc<(Mutex<(u64, Vec<u8>)>, Condvar)>;

/// A web page with the screen. What is typed there goes to `keys`.
pub struct Page {
    last: Last,
}

impl Page {
    /// Only programs on this computer can connect.
    pub fn open(port: u16, keys: Sender<u8>) -> Result<Page, String> {
        let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("port {port}: {e}"))?;
        let last = Last::default();
        let page = Page { last: last.clone() };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (last, keys) = (last.clone(), keys.clone());
                std::thread::spawn(move || {
                    // A browser that goes away is no error.
                    let _ = serve(stream, port, &last, &keys);
                });
            }
        });
        Ok(page)
    }

    /// Shows these pixels, or black for nothing. Does nothing if they are the same as before.
    pub fn show(&self, picture: Option<&[u8]>) {
        let mut last = self.last.0.lock().expect("nothing fails with it");
        let same = match picture {
            Some(p) => last.1 == p,
            None => last.0 > 0 && last.1.iter().all(|b| *b == 0),
        };
        if !same {
            last.0 += 1;
            last.1 = picture.map_or_else(|| vec![0; WIDTH * HEIGHT * 4], <[u8]>::to_vec);
            self.last.1.notify_all();
        }
    }
}

fn serve(stream: TcpStream, port: u16, last: &Last, keys: &Sender<u8>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut out = stream.try_clone()?;
    let mut stream = BufReader::new(stream);
    loop {
        let mut head = vec![];
        loop {
            let mut line = String::new();
            if stream.by_ref().take(8192).read_line(&mut line)? == 0 || head.len() > 100 {
                return Ok(());
            }
            if line.trim().is_empty() {
                break;
            }
            head.push(line.trim().to_string());
        }
        let Some(first) = head.first() else { return Ok(()) };
        let field = |name: &str| {
            let of = |l: &String| {
                l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string())
            };
            head.iter().skip(1).find_map(of)
        };
        let ours = [format!("localhost:{port}"), format!("127.0.0.1:{port}")];
        // Another web page could make the browser type here otherwise.
        let from_us = field("origin").is_none_or(|o| ours.iter().any(|h| o == format!("http://{h}")));
        let allowed = field("host").is_some_and(|h| ours.contains(&h)) && from_us;
        let size: usize = field("content-length").and_then(|n| n.parse().ok()).unwrap_or(0);
        let mut body = vec![0; size.min(1 << 16)];
        stream.read_exact(&mut body)?;
        let path = first.split(' ').nth(1).unwrap_or("");
        let mut answer = |status: &str, kind: &str, more: &str, body: &[u8]| {
            let head =
                format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{more}\r\n", body.len());
            out.write_all(head.as_bytes()).and_then(|()| out.write_all(body))
        };
        match path.split_once('?').unwrap_or((path, "")) {
            _ if !allowed => answer("403 Forbidden", "text/plain", "", b"")?,
            ("/", _) => answer("200 OK", "text/html; charset=utf-8", "", PAGE.as_bytes())?,
            ("/keys", _) if first.starts_with("POST") => {
                body.into_iter().for_each(|b| {
                    let _ = keys.send(b);
                });
                answer("204 No Content", "text/plain", "", b"")?;
            }
            // The next picture after the one with this number. After a second without one the answer is empty.
            ("/picture", seen) => {
                let seen = seen.parse().unwrap_or(0);
                let now = last.0.lock().expect("nothing fails with it");
                let new = last.1.wait_timeout_while(now, Duration::from_secs(1), |l| l.0 == seen);
                let (number, picture) = {
                    let now = new.expect("nothing fails with it").0;
                    (now.0, if now.0 == seen { vec![] } else { now.1.clone() })
                };
                let number = format!("Cache-Control: no-store\r\nPicture: {number}\r\n");
                answer("200 OK", "application/octet-stream", &number, &picture)?;
            }
            _ => answer("404 Not Found", "text/plain", "", b"")?,
        }
    }
}

/// A PNG file with these pixels, which have 4 bytes each, blue first. It isn't compressed.
pub fn png(pixels: &[u8]) -> Vec<u8> {
    let mut lines = vec![];
    for line in pixels.as_chunks::<{ WIDTH * 4 }>().0 {
        lines.push(0);
        line.as_chunks::<4>().0.iter().for_each(|p| lines.extend([p[2], p[1], p[0]]));
    }
    let mut data = vec![0x78, 0x01];
    let parts = lines.chunks(0xffff);
    let last = parts.len() - 1;
    for (i, part) in parts.enumerate() {
        data.push((i == last) as u8);
        data.extend((part.len() as u16).to_le_bytes());
        data.extend((!(part.len() as u16)).to_le_bytes());
        data.extend(part);
    }
    let (a, b) = lines.iter().fold((1u32, 0u32), |(a, b), v| {
        let a = (a + *v as u32) % 65521;
        (a, (b + a) % 65521)
    });
    data.extend((b << 16 | a).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |name: &[u8], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let from = out.len();
        out.extend(name);
        out.extend(data);
        let sum = out[from..].iter().fold(!0u32, |sum, b| {
            (0..8).fold(sum ^ *b as u32, |s, _| if s & 1 == 1 { s >> 1 ^ 0xedb8_8320 } else { s >> 1 })
        });
        out.extend((!sum).to_be_bytes());
    };
    let size = [WIDTH as u32, HEIGHT as u32].map(u32::to_be_bytes).concat();
    chunk(b"IHDR", &[&size[..], &[8, 2, 0, 0, 0]].concat());
    chunk(b"IDAT", &data);
    chunk(b"IEND", &[]);
    out
}
