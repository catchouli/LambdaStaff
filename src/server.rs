//! The page, and what it asks for: a small HTTP server on this machine only (std only)
//!
//! Every change is a `POST` of JSON that answers with JSON: `ok`, and `msg` when it isn't.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::App;
use crate::score::{Pitch, QUARTER};
use crate::song;

#[derive(Deserialize)]
struct Transport {
    /// Play from a tick, or (null) stop
    play: Option<u32>,
}

#[derive(Deserialize)]
struct Loop {
    range: Option<(u32, u32)>,
}

#[derive(Deserialize)]
struct Hear {
    stave: usize,
    pitches: Vec<Pitch>,
}

pub fn serve(listener: TcpListener, app: Arc<App>) {
    for stream in listener.incoming().flatten() {
        let app = app.clone();
        std::thread::spawn(move || {
            // (A page closed half way through asking is nothing to worry about)
            let _ = answer(stream, &app);
        });
    }
}

fn answer(mut stream: TcpStream, app: &Arc<App>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?).take(8 << 20);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let mut parts = first.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let (mut length, mut host, mut origin, mut ours) = (0usize, None, None, false);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim();
            match k.to_ascii_lowercase().as_str() {
                "content-length" => length = v.parse().unwrap_or(0),
                "host" => host = Some(v.to_string()),
                "origin" => origin = Some(v.to_string()),
                "x-lambdastaff" => ours = v == "1",
                _ => {}
            }
        }
    }
    if !allowed(method, host.as_deref(), origin.as_deref(), ours) {
        return respond(&mut stream, "403 Forbidden", "text/plain", b"only from LambdaStaff's own page");
    }
    if method == "GET" {
        let (kind, body): (&str, Vec<u8>) = match path {
            "/" => ("text/html; charset=utf-8", page(crate::dark()).into()),
            "/app.js" => ("text/javascript; charset=utf-8", include_bytes!("../web/app.js").to_vec()),
            "/style.css" => ("text/css; charset=utf-8", include_bytes!("../web/style.css").to_vec()),
            "/verovio.js" => ("text/javascript", include_bytes!("../web/vendor/verovio-toolkit-wasm.js").to_vec()),
            "/view" => ("application/json", app.view().to_string().into()),
            "/state" => ("application/json", app.state().to_string().into()),
            "/instruments" => ("application/json", json!(song::instruments()).to_string().into()),
            "/song" => ("text/plain; charset=utf-8", app.song().into()),
            _ => return respond(&mut stream, "404 Not Found", "text/plain", b"not here"),
        };
        return respond(&mut stream, "200 OK", kind, &body);
    }
    if length > 4 << 20 {
        return respond(&mut stream, "413 Too Large", "text/plain", b"too big");
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let said = change(app, path, &body).unwrap_or_else(|msg| json!({ "ok": false, "msg": msg }));
    respond(&mut stream, "200 OK", "application/json", said.to_string().as_bytes())
}

/// The page, dark from the first if it's to be: light paper for a moment would be a flash in a dark room
fn page(dark: bool) -> String {
    let page = include_str!("../web/index.html");
    if dark { page.replacen("<html lang=\"en\">", "<html lang=\"en\" class=\"dark\">", 1) } else { page.into() }
}

fn change(app: &Arc<App>, path: &str, body: &[u8]) -> Result<Value, String> {
    fn read<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, String> {
        serde_json::from_slice(body).map_err(|e| format!("the page asked for something odd (a bug): {e}"))
    }
    let fine = Ok(json!({ "ok": true }));
    let cycle = |t: u32| t as f64 / (4 * QUARTER) as f64;
    match path {
        "/edit" => app.edit(read(body)?),
        "/undo" => Ok(app.undo(true)),
        "/redo" => Ok(app.undo(false)),
        "/mix" => app.mix(read(body)?),
        "/new" => app.new_score(),
        "/ask" => app.ask(read(body)?),
        "/click" => {
            app.click(read(body)?);
            fine
        }
        "/dark" => {
            crate::set_dark(read(body)?);
            fine
        }
        "/hear" => {
            let h: Hear = read(body)?;
            app.hear(h.stave, &h.pitches)?;
            fine
        }
        "/transport" => {
            let t: Transport = read(body)?;
            let mut p = app.player.lock().unwrap();
            match t.play {
                Some(from) => p.play(cycle(from)),
                None => p.stop(),
            }
            fine
        }
        "/loop" => {
            let l: Loop = read(body)?;
            app.player.lock().unwrap().looping = l.range.map(|(a, b)| (cycle(a), cycle(b)));
            fine
        }
        _ => Err("there's nothing there".into()),
    }
}

/// Whether a request's from this app's own page: any web page the browser has open could send one
/// to localhost. It must be asked of localhost by that name or address (a site can have its own name
/// turned into 127.0.0.1), and a change must have a header that another site's page can't send.
fn allowed(method: &str, host: Option<&str>, origin: Option<&str>, ours: bool) -> bool {
    let Some(host) = host else { return false };
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    if !["localhost", "127.0.0.1"].contains(&name) {
        return false;
    }
    method == "GET" || (method == "POST" && ours && origin.is_none_or(|o| o == format!("http://{host}")))
}

fn respond(stream: &mut TcpStream, status: &str, kind: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::{allowed, page};

    #[test]
    fn dark_from_the_first() {
        assert!(page(true).contains("<html lang=\"en\" class=\"dark\">"));
        assert!(!page(false).contains("class=\"dark\""));
    }

    #[test]
    fn only_its_own_page_changes_things() {
        let me = Some("localhost:8030");
        assert!(allowed("GET", me, None, false));
        assert!(allowed("POST", me, Some("http://localhost:8030"), true));
        assert!(!allowed("POST", me, Some("http://localhost:8030"), false));
        assert!(!allowed("POST", me, Some("https://site.example"), true));
        assert!(!allowed("GET", Some("site.example:8030"), None, false));
        assert!(!allowed("GET", None, None, false));
    }
}
