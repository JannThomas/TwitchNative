//! Signing in the way TVs do (OAuth's device-code flow): the TV shows a
//! code, the person enters it at twitch.tv/activate on a phone or computer,
//! and the TV receives a token.
//!
//! Twitch issues tokens to registered applications: the client ID is the
//! person's own, from dev.twitch.tv/console (a "public" client, no secret).

use crate::net;

const SCOPES: &str = "user:read:follows chat:read chat:edit";

/// The client ID built into this copy of the app, if any
/// (`TWITCH_CLIENT_ID=… cargo build`).
pub fn built_in_client_id() -> Option<&'static str> {
    option_env!("TWITCH_CLIENT_ID").filter(|id| !id.is_empty())
}

/// A Twitch client ID is 30 lowercase letters and digits.
pub fn plausible_client_id(id: &str) -> bool {
    id.len() == 30 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
}

#[derive(Debug, PartialEq)]
pub enum Poll {
    /// The code hasn't been entered yet.
    Pending,
    Done(Tokens),
    Failed(String),
}

pub fn start(client_id: &str) -> Result<DeviceCode, String> {
    let (status, reply) = net::post_form("https://id.twitch.tv/oauth2/device", &[("client_id", client_id), ("scopes", SCOPES)]).map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(reply["message"].as_str().unwrap_or("Twitch refused the sign-in").to_string());
    }
    Ok(DeviceCode {
        device_code: reply["device_code"].as_str().ok_or("no device code")?.to_string(),
        user_code: reply["user_code"].as_str().ok_or("no user code")?.to_string(),
        verification_uri: reply["verification_uri"].as_str().unwrap_or("https://www.twitch.tv/activate").to_string(),
        interval: reply["interval"].as_u64().unwrap_or(5),
        expires_in: reply["expires_in"].as_u64().unwrap_or(1800),
    })
}

pub fn poll(client_id: &str, code: &DeviceCode) -> Poll {
    let form = [
        ("client_id", client_id),
        ("scopes", SCOPES),
        ("device_code", code.device_code.as_str()),
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
    ];
    match net::post_form("https://id.twitch.tv/oauth2/token", &form) {
        Ok((200, reply)) => match (reply["access_token"].as_str(), reply["refresh_token"].as_str()) {
            (Some(access), Some(refresh)) => Poll::Done(Tokens { access: access.into(), refresh: refresh.into() }),
            _ => Poll::Failed("Twitch sent no token".into()),
        },
        Ok((_, reply)) => match reply["message"].as_str() {
            Some("authorization_pending") | Some("slow_down") => Poll::Pending,
            Some(other) => Poll::Failed(other.to_string()),
            None => Poll::Pending,
        },
        // The network hiccuped: keep waiting.
        Err(_) => Poll::Pending,
    }
}

/// Whether the token still works; None when Twitch couldn't be asked.
pub fn validate(access: &str) -> Option<bool> {
    match net::agent().get("https://id.twitch.tv/oauth2/validate").set("Authorization", &format!("OAuth {access}")).call() {
        Ok(_) => Some(true),
        Err(ureq::Error::Status(401, _)) => Some(false),
        Err(_) => None,
    }
}

pub fn refresh(client_id: &str, refresh_token: &str) -> Result<Tokens, String> {
    let form = [("client_id", client_id), ("grant_type", "refresh_token"), ("refresh_token", refresh_token)];
    let (status, reply) = net::post_form("https://id.twitch.tv/oauth2/token", &form).map_err(|e| e.to_string())?;
    match (status, reply["access_token"].as_str(), reply["refresh_token"].as_str()) {
        (200, Some(access), Some(refresh)) => Ok(Tokens { access: access.into(), refresh: refresh.into() }),
        _ => Err(reply["message"].as_str().unwrap_or("sign-in expired").to_string()),
    }
}
