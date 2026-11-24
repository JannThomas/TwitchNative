//! Live chat, read-only: Twitch's IRC over a WebSocket, joined anonymously.
//! Messages arrive on a channel for the player to draw.

use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
    /// A Twitch emote: its ID and the word it stands for.
    Emote(String, String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub name: String,
    pub color: Option<String>,
    pub parts: Vec<Part>,
    /// A notice from Twitch rather than a person (a raid, a subscription).
    pub system: bool,
}

pub fn emote_url(id: &str) -> String {
    format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/static/dark/2.0")
}

pub struct Chat {
    pub messages: Receiver<Message>,
    stop: Arc<AtomicBool>,
}

impl Chat {
    pub fn connect(login: &str) -> Chat {
        let (sender, messages) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, login) = (stop.clone(), login.to_lowercase());
        let _ = std::thread::Builder::new().name("chat".into()).spawn(move || {
            // Reconnects with a growing pause for as long as the player wants chat.
            let mut pause = 1;
            while !flag.load(Ordering::Relaxed) {
                let started = Instant::now();
                if let Err(error) = session(&login, &sender, &flag) {
                    log!("chat: {error}");
                }
                pause = if started.elapsed().as_secs() > 60 { 1 } else { (pause * 2).min(30) };
                for _ in 0..pause * 10 {
                    if flag.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Chat { messages, stop }
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn tls() -> Result<Arc<rustls::ClientConfig>, String> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn session(login: &str, sender: &Sender<Message>, stop: &AtomicBool) -> Result<(), String> {
    let address = crate::net::resolve("irc-ws.chat.twitch.tv:443").map_err(|e| e.to_string())?.into_iter().next().ok_or("chat server not found")?;
    let tcp = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(8)).map_err(|e| e.to_string())?;
    tcp.set_read_timeout(Some(Duration::from_secs(8))).map_err(|e| e.to_string())?;
    let name = rustls::pki_types::ServerName::try_from("irc-ws.chat.twitch.tv").map_err(|e| e.to_string())?;
    let connection = rustls::ClientConnection::new(tls()?, name).map_err(|e| e.to_string())?;
    let stream = rustls::StreamOwned::new(connection, tcp);
    let (mut socket, _) = tungstenite::client("wss://irc-ws.chat.twitch.tv:443", stream).map_err(|e| e.to_string())?;
    // Short reads from here on, so stopping is noticed quickly.
    socket.get_ref().sock.set_read_timeout(Some(Duration::from_millis(400))).map_err(|e| e.to_string())?;
    let mut send = |text: String| socket.send(tungstenite::Message::Text(text.into())).map_err(|e| e.to_string());
    send("CAP REQ :twitch.tv/tags twitch.tv/commands".into())?;
    send(format!("NICK justinfan{}", 10_000 + std::process::id() % 80_000))?;
    send(format!("JOIN #{login}"))?;
    let mut last_heard = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        match socket.read() {
            Ok(tungstenite::Message::Text(text)) => {
                last_heard = Instant::now();
                for line in text.lines() {
                    if line.starts_with("PING") {
                        socket.send(tungstenite::Message::Text("PONG :tmi.twitch.tv".into())).map_err(|e| e.to_string())?;
                    } else if let Some(message) = parse(line) {
                        if sender.send(message).is_err() {
                            return Ok(());
                        }
                    }
                }
            }
            Ok(tungstenite::Message::Close(_)) => return Err("closed by Twitch".into()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                // Twitch pings every few minutes: longer silence means the line is dead.
                if last_heard.elapsed().as_secs() > 360 {
                    return Err("no word from Twitch".into());
                }
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    let _ = socket.close(None);
    Ok(())
}

fn unescape(value: &str) -> String {
    value.replace("\\s", " ").replace("\\:", ";").replace("\\\\", "\\")
}

/// One IRC line → a chat message, for the kinds worth showing.
pub fn parse(line: &str) -> Option<Message> {
    let (tags, rest) = match line.strip_prefix('@') {
        Some(tagged) => tagged.split_once(' ')?,
        None => ("", line),
    };
    let tag = |name: &str| tags.split(';').find_map(|pair| pair.strip_prefix(name).and_then(|v| v.strip_prefix('=')));
    let mut words = rest.splitn(4, ' ');
    let (prefix, command, _channel, trailing) = (words.next()?, words.next()?, words.next(), words.next().unwrap_or(""));
    let text = trailing.strip_prefix(':').unwrap_or(trailing);
    match command {
        "PRIVMSG" => {
            let nick = prefix.trim_start_matches(':').split('!').next().unwrap_or("");
            let name = tag("display-name").filter(|n| !n.is_empty()).map(unescape).unwrap_or_else(|| nick.to_string());
            // "/me does something"
            let text = text.strip_prefix("\u{1}ACTION ").map(|action| action.trim_end_matches('\u{1}')).unwrap_or(text);
            Some(Message { name, color: tag("color").filter(|c| !c.is_empty()).map(str::to_string), parts: split_emotes(text, tag("emotes").unwrap_or("")), system: false })
        }
        "USERNOTICE" => {
            let notice = unescape(tag("system-msg")?);
            if notice.is_empty() {
                return None;
            }
            let mut parts = vec![Part::Text(notice)];
            if !text.is_empty() {
                parts.push(Part::Text(format!(" — {text}")));
            }
            Some(Message { name: String::new(), color: None, parts, system: true })
        }
        _ => None,
    }
}

/// Cuts a message at the emote ranges Twitch lists ("25:0-4,12-16/1902:6-10"),
/// which count characters, not bytes.
fn split_emotes(text: &str, emotes: &str) -> Vec<Part> {
    let mut ranges: Vec<(usize, usize, &str)> = Vec::new();
    for emote in emotes.split('/') {
        let Some((id, places)) = emote.split_once(':') else { continue };
        for place in places.split(',') {
            if let Some((start, end)) = place.split_once('-') {
                if let (Ok(start), Ok(end)) = (start.parse(), end.parse::<usize>()) {
                    ranges.push((start, end + 1, id));
                }
            }
        }
    }
    if ranges.is_empty() {
        return vec![Part::Text(text.to_string())];
    }
    ranges.sort();
    let characters: Vec<char> = text.chars().collect();
    let mut parts = Vec::new();
    let mut at = 0;
    for (start, end, id) in ranges {
        if start < at || end > characters.len() {
            continue;
        }
        if start > at {
            parts.push(Part::Text(characters[at..start].iter().collect()));
        }
        parts.push(Part::Emote(id.to_string(), characters[start..end].iter().collect()));
        at = end;
    }
    if at < characters.len() {
        parts.push(Part::Text(characters[at..].iter().collect()));
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_with_emotes() {
        let line = "@badge-info=;color=#FF69B4;display-name=Some\\sOne;emotes=25:0-4,12-16/1902:6-10;id=x :someone!someone@someone.tmi.twitch.tv PRIVMSG #chan :Kappa Keepo Kappa hi ü";
        let message = parse(line).unwrap();
        assert_eq!(message.name, "Some One");
        assert_eq!(message.color.as_deref(), Some("#FF69B4"));
        assert_eq!(
            message.parts,
            vec![
                Part::Emote("25".into(), "Kappa".into()),
                Part::Text(" ".into()),
                Part::Emote("1902".into(), "Keepo".into()),
                Part::Text(" ".into()),
                Part::Emote("25".into(), "Kappa".into()),
                Part::Text(" hi ü".into()),
            ]
        );
    }

    #[test]
    fn emote_ranges_count_characters() {
        let parts = split_emotes("ü Kappa", "25:2-6");
        assert_eq!(parts, vec![Part::Text("ü ".into()), Part::Emote("25".into(), "Kappa".into())]);
        assert_eq!(split_emotes("short", "25:10-20"), vec![Part::Text("short".into())]);
    }

    #[test]
    fn plain_messages_actions_and_notices() {
        let plain = parse(":nick!nick@nick.tmi.twitch.tv PRIVMSG #chan :hello there").unwrap();
        assert_eq!(plain.name, "nick");
        assert_eq!(plain.parts, vec![Part::Text("hello there".into())]);
        let action = parse("@display-name=Nick;emotes= :nick!n@n PRIVMSG #chan :\u{1}ACTION waves\u{1}").unwrap();
        assert_eq!(action.parts, vec![Part::Text("waves".into())]);
        let notice = parse("@system-msg=Someone\\ssubscribed! :tmi.twitch.tv USERNOTICE #chan :great stream").unwrap();
        assert!(notice.system);
        assert_eq!(notice.parts[0], Part::Text("Someone subscribed!".into()));
        assert!(parse(":tmi.twitch.tv 001 justinfan1 :Welcome").is_none());
        assert!(parse("PING :tmi.twitch.tv").is_none());
    }
}
