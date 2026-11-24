//! Remote control over the local network: a small HTTP interface that says
//! what's playing and takes commands. Shepherd (the iPhone remote) uses it;
//! anything on the network can. Off in Settings → Remote control.
//!
//! ```text
//! GET  /status                         what's playing (JSON)
//! POST /play /pause /toggle /live /stop
//! POST /seek?to=<seconds>              or  /seek?by=<±seconds>
//! POST /open?channel=<login>[&start=1] or  ?video=<id>[&position=<s>]  or  ?clip=<slug>
//! POST /key?name=<up|down|left|right|ok|back|…>
//! POST /text?value=<text>              types into the open text field;
//!      /text?set=<text> replaces what's in it, /text?submit=1 is Enter
//! ```
//! GET works for every command too, so a browser's address bar can drive it.

use crate::platform::sdl::Event;
use crate::ui::player::RemoteCommand;
use crate::ui::{App, PlayRequest};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;
use std::time::Duration;

pub const PORT: u16 = 8779;

static ADDRESS: OnceLock<String> = OnceLock::new();

/// "10.0.1.180:8779" while the interface is up.
pub fn address() -> Option<String> {
    ADDRESS.get().cloned()
}

struct Request {
    path: String,
    query: Vec<(String, String)>,
    reply: Sender<(u16, String)>,
}

pub struct Remote {
    requests: Receiver<Request>,
}

fn local_ip() -> Option<String> {
    // No packet is sent: connecting a UDP socket only picks the route.
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' if at + 3 <= bytes.len() && text.is_char_boundary(at + 1) && text.is_char_boundary(at + 3) => match u8::from_str_radix(&text[at + 1..at + 3], 16) {
                Ok(value) => {
                    out.push(value);
                    at += 3;
                }
                Err(_) => {
                    out.push(b'%');
                    at += 1;
                }
            },
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            other => {
                out.push(other);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_target(target: &str) -> (String, Vec<(String, String)>) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(name), percent_decode(value))
        })
        .collect();
    (path.to_string(), query)
}

fn serve(mut stream: TcpStream, requests: &Sender<Request>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let mut buffer = vec![0u8; 8192];
    let mut length = 0;
    // The request line and headers are all that's needed.
    while length < buffer.len() {
        match stream.read(&mut buffer[length..]) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                length += count;
                if buffer[..length].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    let head = String::from_utf8_lossy(&buffer[..length]);
    let mut words = head.lines().next().unwrap_or("").split(' ');
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
    let (status, body) = if method == "OPTIONS" {
        (204, String::new())
    } else {
        let (path, query) = parse_target(target);
        let (reply, answer) = channel();
        if requests.send(Request { path, query, reply }).is_err() {
            return;
        }
        answer.recv_timeout(Duration::from_secs(4)).unwrap_or((503, "{\"error\":\"busy\"}".into()))
    };
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

impl Remote {
    pub fn start() -> Option<Remote> {
        let listener = match TcpListener::bind(("0.0.0.0", PORT)) {
            Ok(listener) => listener,
            Err(error) => {
                log!("remote: can't listen on {PORT}: {error}");
                return None;
            }
        };
        if let Some(ip) = local_ip() {
            let _ = ADDRESS.set(format!("{ip}:{PORT}"));
        }
        log!("remote: listening on {}", address().unwrap_or_else(|| format!("port {PORT}")));
        let (sender, requests) = channel();
        let _ = std::thread::Builder::new().name("remote".into()).spawn(move || {
            for stream in listener.incoming().flatten() {
                let sender = sender.clone();
                let _ = std::thread::Builder::new().name("remote-request".into()).spawn(move || serve(stream, &sender));
            }
        });
        Some(Remote { requests })
    }

    /// Answers waiting requests, on the app's own thread. True when any came.
    pub fn poll(&self, app: &mut App) -> bool {
        let mut any = false;
        while let Ok(request) = self.requests.try_recv() {
            any = true;
            let answer = handle(app, &request.path, &request.query);
            let _ = request.reply.send(answer);
        }
        any
    }
}

fn status(app: &mut App) -> String {
    let playing = app.player().map(|player| {
        let now = player.now_playing();
        serde_json::json!({
            "kind": now.kind,
            "id": now.id,
            "login": now.login,
            "channel": now.channel,
            "title": now.title,
            "game": now.game,
            "picture": now.avatar,
            "thumbnail": now.thumbnail,
            "position": (now.position * 100.0).round() / 100.0,
            "duration": (now.duration * 100.0).round() / 100.0,
            "start": (now.start * 100.0).round() / 100.0,
            "paused": now.paused,
            "live": now.live,
            "atLive": now.at_live,
            "seekable": now.seekable,
            "quality": now.quality,
            "state": now.state,
        })
    });
    serde_json::json!({
        "app": "co.fivesheep.twitchnative",
        "version": env!("CARGO_PKG_VERSION"),
        "time": crate::store::now(),
        "playing": playing,
        // What the text field on screen holds; null when there is none.
        "textField": app.text_field(),
    })
    .to_string()
}

fn handle(app: &mut App, path: &str, query: &[(String, String)]) -> (u16, String) {
    let get = |name: &str| query.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
    let ok = |done: bool| if done { (200, "{\"ok\":true}".to_string()) } else { (409, "{\"ok\":false,\"error\":\"nothing is playing\"}".to_string()) };
    let player_command = |app: &mut App, command: RemoteCommand| app.remote_command(command);
    match path {
        "/" | "/status" => (200, status(app)),
        "/play" => ok(player_command(app, RemoteCommand::Play)),
        "/pause" => ok(player_command(app, RemoteCommand::Pause)),
        "/toggle" => ok(player_command(app, RemoteCommand::Toggle)),
        "/live" => ok(player_command(app, RemoteCommand::Live)),
        "/stop" => ok(player_command(app, RemoteCommand::Stop)),
        "/seek" => {
            let command = match (get("to").and_then(|v| v.parse::<f64>().ok()), get("by").and_then(|v| v.parse::<f64>().ok())) {
                (Some(to), _) if to.is_finite() => RemoteCommand::SeekTo(to),
                (_, Some(by)) if by.is_finite() => RemoteCommand::SeekBy(by),
                _ => return (400, "{\"ok\":false,\"error\":\"seek needs to=<seconds> or by=<seconds>\"}".into()),
            };
            ok(player_command(app, command))
        }
        "/open" => {
            let request = if let Some(login) = get("channel").filter(|v| !v.is_empty()) {
                PlayRequest::Live { login: login.to_lowercase(), from_start: get("start").is_some_and(|v| v == "1" || v == "true") }
            } else if let Some(id) = get("video").filter(|v| !v.is_empty()) {
                PlayRequest::Video { id: id.to_string(), start: get("position").and_then(|v| v.parse().ok()) }
            } else if let Some(slug) = get("clip").filter(|v| !v.is_empty()) {
                PlayRequest::Clip { slug: slug.to_string() }
            } else {
                return (400, "{\"ok\":false,\"error\":\"open needs channel, video or clip\"}".into());
            };
            app.play(request);
            ok(true)
        }
        "/key" => match get("name").and_then(crate::Script::key) {
            Some(key) => {
                app.event(Event::Key { key, repeat: false });
                ok(true)
            }
            None => (400, "{\"ok\":false,\"error\":\"unknown key\"}".into()),
        },
        "/text" => {
            if app.text_field().is_none() {
                return (409, "{\"ok\":false,\"error\":\"no text field is open\"}".into());
            }
            if let Some(text) = get("set") {
                app.set_text(text);
            }
            if let Some(text) = get("value").filter(|v| !v.is_empty()) {
                app.event(Event::Text(text.to_string()));
            }
            if get("submit").is_some_and(|v| v == "1" || v == "true") {
                app.submit_text();
            }
            ok(true)
        }
        _ => (404, "{\"ok\":false,\"error\":\"unknown path\"}".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_and_queries() {
        let (path, query) = parse_target("/seek?to=12.5&x=a%20b+c%C3%BC");
        assert_eq!(path, "/seek");
        assert_eq!(query, vec![("to".to_string(), "12.5".to_string()), ("x".to_string(), "a b cü".to_string())]);
        assert_eq!(parse_target("/status"), ("/status".to_string(), vec![]));
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }
}
