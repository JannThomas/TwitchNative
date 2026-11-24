//! HTTP: one shared agent (connection reuse, rustls), blocking calls made
//! from worker threads.

use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

pub const USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

pub fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(8))
            .timeout_read(Duration::from_secs(15))
            .max_idle_connections_per_host(6)
            .resolver(resolve)
            .user_agent(USER_AGENT)
            .build()
    })
}

/// Name lookups, one at a time and remembered: on the TV, several threads
/// resolving at once fail with errors that aren't about the name.
pub fn resolve(address: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
    use std::collections::HashMap;
    use std::net::ToSocketAddrs;
    use std::sync::Mutex;
    use std::time::Instant;
    static CACHE: Mutex<Option<HashMap<String, (Instant, Vec<std::net::SocketAddr>)>>> = Mutex::new(None);
    let mut guard = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    if let Some((at, found)) = cache.get(address) {
        if at.elapsed().as_secs() < 300 {
            return Ok(found.clone());
        }
    }
    let mut last = None;
    for attempt in 0..3 {
        match address.to_socket_addrs() {
            Ok(found) => {
                let found: Vec<std::net::SocketAddr> = found.collect();
                if !found.is_empty() {
                    cache.insert(address.to_string(), (Instant::now(), found.clone()));
                    return Ok(found);
                }
            }
            Err(error) => last = Some(error),
        }
        std::thread::sleep(Duration::from_millis(150 * (attempt + 1)));
    }
    // A stale answer beats none.
    if let Some((_, found)) = cache.get(address) {
        return Ok(found.clone());
    }
    Err(last.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "name not found")))
}

#[derive(Debug)]
pub struct HttpError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.status != 0 {
            write!(f, "HTTP {}: {}", self.status, self.message)
        } else {
            write!(f, "{}", self.message)
        }
    }
}

fn convert(error: ureq::Error) -> HttpError {
    match error {
        ureq::Error::Status(status, response) => {
            let mut body = response.into_string().unwrap_or_default();
            body.truncate(300);
            HttpError { status, message: body }
        }
        other => HttpError { status: 0, message: other.to_string() },
    }
}

pub fn get_bytes(url: &str) -> Result<Vec<u8>, HttpError> {
    let response = agent().get(url).call().map_err(convert)?;
    let mut bytes = Vec::with_capacity(
        response.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(64 * 1024),
    );
    response
        .into_reader()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| HttpError { status: 0, message: e.to_string() })?;
    Ok(bytes)
}

pub fn get_text(url: &str) -> Result<String, HttpError> {
    let bytes = get_bytes(url)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn post_json(url: &str, headers: &[(&str, &str)], body: &serde_json::Value) -> Result<serde_json::Value, HttpError> {
    let mut request = agent().post(url).set("Content-Type", "application/json");
    for (name, value) in headers {
        request = request.set(name, value);
    }
    let response = request.send_string(&body.to_string()).map_err(convert)?;
    let text = response.into_string().map_err(|e| HttpError { status: 0, message: e.to_string() })?;
    serde_json::from_str(&text).map_err(|e| HttpError { status: 0, message: format!("bad JSON: {e}") })
}

pub fn post_form(url: &str, form: &[(&str, &str)]) -> Result<(u16, serde_json::Value), HttpError> {
    let (status, text) = match agent().post(url).send_form(form) {
        Ok(response) => (response.status(), response.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(status, response)) => (status, response.into_string().unwrap_or_default()),
        Err(other) => return Err(HttpError { status: 0, message: other.to_string() }),
    };
    Ok((status, serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)))
}

/// Percent-encodes everything outside the unreserved set.
pub fn urlencode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
