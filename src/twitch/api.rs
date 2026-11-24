//! Twitch's GraphQL API (gql.twitch.tv), the one its own apps use: there is
//! no public API that hands out playable streams. Queries are written out in
//! full rather than sent as Twitch's persisted hashes, which change.
//!
//! These requests carry the web player's public client ID and no account.
//! Twitch guards deeper pages of some lists with an integrity check this app
//! doesn't try to pass, so lists here are first pages (as large as allowed).
//!
//! What belongs to an account — the channels it follows — comes from
//! Twitch's official Helix API with the person's own sign-in (see `auth`).

use super::hls;
use crate::net;
use serde_json::{json, Value};
use std::sync::RwLock;

pub const WEB_CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";

/// The sign-in for Helix requests: (client ID, access token).
static SESSION: RwLock<Option<(String, String)>> = RwLock::new(None);

pub fn set_session(session: Option<(String, String)>) {
    *SESSION.write().unwrap() = session;
}

pub fn session() -> Option<(String, String)> {
    SESSION.read().unwrap().clone()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stream {
    pub id: String,
    pub user_id: String,
    pub login: String,
    pub name: String,
    pub title: String,
    pub game: String,
    pub game_id: String,
    pub viewers: u64,
    /// Seconds since 1970.
    pub started: f64,
    pub avatar: String,
    pub language: String,
    pub rerun: bool,
    /// The recording being made of this stream, when the channel keeps them.
    pub archive_id: Option<String>,
}

impl Stream {
    /// The live preview picture; `bust` changes every few minutes so a stale
    /// copy isn't shown.
    pub fn thumbnail(&self, bust: u64) -> String {
        format!("https://static-cdn.jtvnw.net/previews-ttv/live_user_{}-440x248.jpg?t={bust}", self.login)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Game {
    pub id: String,
    pub name: String,
    pub box_art: String,
    pub viewers: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoKind {
    Archive,
    Highlight,
    Upload,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub user_id: String,
    pub login: String,
    pub name: String,
    pub avatar: String,
    pub game: String,
    pub duration: f64,
    pub created: f64,
    pub views: u64,
    pub thumbnail: String,
    pub kind: VideoKind,
    /// Still being recorded: the stream is running.
    pub recording: bool,
    /// Where the scrub-preview sheets are described.
    pub storyboard: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub slug: String,
    pub title: String,
    pub login: String,
    pub name: String,
    pub game: String,
    pub curator: String,
    pub duration: f64,
    pub created: f64,
    pub views: u64,
    pub thumbnail: String,
    /// The broadcast it was cut from, and where.
    pub video_id: Option<String>,
    pub video_offset: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channel {
    pub id: String,
    pub login: String,
    pub name: String,
    pub description: String,
    pub avatar: String,
    pub banner: String,
    pub followers: u64,
    pub partner: bool,
    pub stream: Option<Stream>,
    /// When it was last live, seconds since 1970.
    pub last_live: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chapter {
    pub start: f64,
    pub duration: f64,
    pub title: String,
}

#[derive(Clone, Debug, Default)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// For the next page; None at the end.
    pub cursor: Option<String>,
}

pub type Result<T> = std::result::Result<T, String>;

fn text(value: &Value) -> String {
    value.as_str().unwrap_or("").to_string()
}

fn date(value: &Value) -> f64 {
    value.as_str().and_then(hls::parse_date).unwrap_or(0.0)
}

pub fn gql(query: &str, variables: Value) -> Result<Value> {
    let reply = net::post_json("https://gql.twitch.tv/gql", &[("Client-ID", WEB_CLIENT_ID)], &json!({"query": query, "variables": variables}))
        .map_err(|e| e.to_string())?;
    if reply["data"].is_null() {
        let message = reply["errors"][0]["message"].as_str().or(reply["message"].as_str()).unwrap_or("no data");
        return Err(format!("Twitch: {message}"));
    }
    Ok(reply["data"].clone())
}

const STREAM_FIELDS: &str = "id title viewersCount type createdAt language broadcaster { id login displayName profileImageURL(width: 70) } game { id displayName }";
const VIDEO_FIELDS: &str = "id title lengthSeconds status publishedAt createdAt viewCount broadcastType previewThumbnailURL(width: 440, height: 248) seekPreviewsURL owner { id login displayName profileImageURL(width: 70) } game { displayName }";
const CLIP_FIELDS: &str = "slug title durationSeconds viewCount createdAt thumbnailURL(width: 480, height: 272) videoOffsetSeconds video { id } broadcaster { login displayName } curator { displayName } game { displayName }";

fn stream(node: &Value) -> Option<Stream> {
    let broadcaster = &node["broadcaster"];
    let login = text(&broadcaster["login"]);
    if node["id"].is_null() || login.is_empty() {
        return None;
    }
    Some(Stream {
        id: text(&node["id"]),
        user_id: text(&broadcaster["id"]),
        name: Some(text(&broadcaster["displayName"])).filter(|n| !n.is_empty()).unwrap_or_else(|| login.clone()),
        login,
        title: text(&node["title"]),
        game: text(&node["game"]["displayName"]),
        game_id: text(&node["game"]["id"]),
        viewers: node["viewersCount"].as_u64().unwrap_or(0),
        started: date(&node["createdAt"]),
        avatar: text(&broadcaster["profileImageURL"]),
        language: text(&node["language"]),
        rerun: node["type"].as_str() == Some("rerun"),
        archive_id: node["archiveVideo"]["id"].as_str().map(str::to_string),
    })
}

/// A stream nested inside a user (`user { stream { … } }`), which lacks the
/// broadcaster.
fn user_stream(user: &Value) -> Option<Stream> {
    let node = &user["stream"];
    if node["id"].is_null() {
        return None;
    }
    let login = text(&user["login"]);
    Some(Stream {
        id: text(&node["id"]),
        user_id: text(&user["id"]),
        name: Some(text(&user["displayName"])).filter(|n| !n.is_empty()).unwrap_or_else(|| login.clone()),
        login,
        title: text(&node["title"]),
        game: text(&node["game"]["displayName"]),
        game_id: text(&node["game"]["id"]),
        viewers: node["viewersCount"].as_u64().unwrap_or(0),
        started: date(&node["createdAt"]),
        avatar: text(&user["profileImageURL"]),
        language: text(&node["language"]),
        rerun: node["type"].as_str() == Some("rerun"),
        archive_id: node["archiveVideo"]["id"].as_str().map(str::to_string),
    })
}

fn game(node: &Value) -> Option<Game> {
    if node["id"].is_null() {
        return None;
    }
    Some(Game {
        id: text(&node["id"]),
        name: text(&node["displayName"]),
        box_art: text(&node["boxArtURL"]),
        viewers: node["viewersCount"].as_u64().unwrap_or(0),
    })
}

fn video(node: &Value) -> Option<Video> {
    if node["id"].is_null() {
        return None;
    }
    let owner = &node["owner"];
    Some(Video {
        id: text(&node["id"]),
        title: text(&node["title"]),
        user_id: text(&owner["id"]),
        login: text(&owner["login"]),
        name: text(&owner["displayName"]),
        avatar: text(&owner["profileImageURL"]),
        game: text(&node["game"]["displayName"]),
        duration: node["lengthSeconds"].as_f64().unwrap_or(0.0),
        created: date(if node["publishedAt"].is_null() { &node["createdAt"] } else { &node["publishedAt"] }),
        views: node["viewCount"].as_u64().unwrap_or(0),
        thumbnail: text(&node["previewThumbnailURL"]),
        kind: match node["broadcastType"].as_str() {
            Some("HIGHLIGHT") => VideoKind::Highlight,
            Some("UPLOAD") => VideoKind::Upload,
            _ => VideoKind::Archive,
        },
        recording: node["status"].as_str() == Some("RECORDING"),
        storyboard: text(&node["seekPreviewsURL"]),
    })
}

fn clip(node: &Value) -> Option<Clip> {
    if node["slug"].is_null() {
        return None;
    }
    Some(Clip {
        slug: text(&node["slug"]),
        title: text(&node["title"]),
        login: text(&node["broadcaster"]["login"]),
        name: text(&node["broadcaster"]["displayName"]),
        game: text(&node["game"]["displayName"]),
        curator: text(&node["curator"]["displayName"]),
        duration: node["durationSeconds"].as_f64().unwrap_or(0.0),
        created: date(&node["createdAt"]),
        views: node["viewCount"].as_u64().unwrap_or(0),
        thumbnail: text(&node["thumbnailURL"]),
        video_id: node["video"]["id"].as_str().map(str::to_string),
        video_offset: node["videoOffsetSeconds"].as_f64().unwrap_or(0.0),
    })
}

fn page<T>(connection: &Value, convert: impl Fn(&Value) -> Option<T>) -> Page<T> {
    let edges = connection["edges"].as_array().cloned().unwrap_or_default();
    let more = connection["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false);
    let cursor = edges.iter().rev().find_map(|edge| edge["cursor"].as_str().filter(|c| !c.is_empty()).map(str::to_string));
    Page { items: edges.iter().filter_map(|edge| convert(&edge["node"])).collect(), cursor: if more { cursor } else { None } }
}

/// The most watched live streams.
pub fn top_streams(cursor: Option<&str>, count: u32) -> Result<Page<Stream>> {
    let query = format!("query($first:Int!,$after:Cursor){{ streams(first:$first, after:$after, options:{{sort:VIEWER_COUNT}}) {{ pageInfo{{hasNextPage}} edges {{ cursor node {{ {STREAM_FIELDS} }} }} }} }}");
    let data = gql(&query, json!({"first": count, "after": cursor}))?;
    Ok(page(&data["streams"], stream))
}

/// Streams Twitch puts on its front page.
pub fn featured_streams() -> Result<Vec<Stream>> {
    let query = format!("query {{ featuredStreams(first: 8) {{ stream {{ {STREAM_FIELDS} }} }} }}");
    let data = gql(&query, json!({}))?;
    Ok(data["featuredStreams"].as_array().map(|list| list.iter().filter_map(|item| stream(&item["stream"])).collect()).unwrap_or_default())
}

pub fn top_games(cursor: Option<&str>, count: u32) -> Result<Page<Game>> {
    let query = "query($first:Int!,$after:Cursor){ games(first:$first, after:$after) { pageInfo{hasNextPage} edges { cursor node { id displayName viewersCount boxArtURL(width: 285, height: 380) } } } }";
    let data = gql(query, json!({"first": count, "after": cursor}))?;
    Ok(page(&data["games"], game))
}

pub fn game_streams(game_id: &str, cursor: Option<&str>, count: u32) -> Result<Page<Stream>> {
    let query = format!("query($id:ID!,$first:Int!,$after:Cursor){{ game(id:$id) {{ streams(first:$first, after:$after, options:{{sort:VIEWER_COUNT}}) {{ pageInfo{{hasNextPage}} edges {{ cursor node {{ {STREAM_FIELDS} }} }} }} }} }}");
    let data = gql(&query, json!({"id": game_id, "first": count, "after": cursor}))?;
    Ok(page(&data["game"]["streams"], stream))
}

pub fn game_videos(game_id: &str, cursor: Option<&str>, count: u32) -> Result<Page<Video>> {
    let query = format!("query($id:ID!,$first:Int!,$after:Cursor){{ game(id:$id) {{ videos(first:$first, after:$after, sort:VIEWS) {{ pageInfo{{hasNextPage}} edges {{ cursor node {{ {VIDEO_FIELDS} }} }} }} }} }}");
    let data = gql(&query, json!({"id": game_id, "first": count, "after": cursor}))?;
    Ok(page(&data["game"]["videos"], video))
}

/// `period`: LAST_DAY, LAST_WEEK, LAST_MONTH or ALL_TIME.
pub fn game_clips(game_id: &str, period: &str, cursor: Option<&str>, count: u32) -> Result<Page<Clip>> {
    let query = format!("query($id:ID!,$first:Int!,$after:Cursor,$period:ClipsPeriod){{ game(id:$id) {{ clips(first:$first, after:$after, criteria:{{period:$period}}) {{ pageInfo{{hasNextPage}} edges {{ cursor node {{ {CLIP_FIELDS} }} }} }} }} }}");
    let data = gql(&query, json!({"id": game_id, "first": count, "after": cursor, "period": period}))?;
    Ok(page(&data["game"]["clips"], clip))
}

pub fn game_by_id(game_id: &str) -> Result<Game> {
    let data = gql("query($id:ID!){ game(id:$id) { id displayName viewersCount boxArtURL(width: 285, height: 380) } }", json!({"id": game_id}))?;
    game(&data["game"]).ok_or_else(|| "Category not found".to_string())
}

fn channel_from(user: &Value) -> Option<Channel> {
    if user["id"].is_null() {
        return None;
    }
    Some(Channel {
        id: text(&user["id"]),
        login: text(&user["login"]),
        name: text(&user["displayName"]),
        description: text(&user["description"]),
        avatar: text(&user["profileImageURL"]),
        banner: text(&user["bannerImageURL"]),
        followers: user["followers"]["totalCount"].as_u64().unwrap_or(0),
        partner: user["roles"]["isPartner"].as_bool().unwrap_or(false),
        stream: user_stream(user),
        last_live: Some(date(&user["lastBroadcast"]["startedAt"])).filter(|t| *t > 0.0),
    })
}

const CHANNEL_FIELDS: &str = "id login displayName description profileImageURL(width: 300) bannerImageURL followers { totalCount } roles { isPartner } lastBroadcast { startedAt } stream { id title viewersCount type createdAt language game { id displayName } archiveVideo { id } }";

pub fn channel(login: &str) -> Result<Channel> {
    let query = format!("query($login:String!){{ user(login:$login) {{ {CHANNEL_FIELDS} }} }}");
    let data = gql(&query, json!({"login": login}))?;
    channel_from(&data["user"]).ok_or_else(|| format!("No channel called {login}"))
}

/// Channels by login, in one request; unknown logins are left out.
pub fn channels(logins: &[String]) -> Result<Vec<Channel>> {
    let mut found = Vec::new();
    for chunk in logins.chunks(100) {
        let query = format!("query($logins:[String!]){{ users(logins:$logins) {{ {CHANNEL_FIELDS} }} }}");
        let data = gql(&query, json!({"logins": chunk}))?;
        found.extend(data["users"].as_array().map(|users| users.iter().filter_map(channel_from).collect::<Vec<_>>()).unwrap_or_default());
    }
    Ok(found)
}

/// `kind`: ARCHIVE (past broadcasts), HIGHLIGHT or UPLOAD.
pub fn channel_videos(login: &str, kind: &str, cursor: Option<&str>, count: u32) -> Result<Page<Video>> {
    let query = format!("query($login:String!,$first:Int!,$after:Cursor,$type:BroadcastType){{ user(login:$login) {{ videos(first:$first, after:$after, type:$type, sort:TIME) {{ pageInfo{{hasNextPage}} edges {{ cursor node {{ {VIDEO_FIELDS} }} }} }} }} }}");
    let data = gql(&query, json!({"login": login, "first": count, "after": cursor, "type": kind}))?;
    Ok(page(&data["user"]["videos"], video))
}

pub fn channel_clips(login: &str, period: &str, cursor: Option<&str>, count: u32) -> Result<Page<Clip>> {
    let query = format!("query($login:String!,$first:Int!,$after:Cursor,$period:ClipsPeriod){{ user(login:$login) {{ clips(first:$first, after:$after, criteria:{{period:$period}}) {{ pageInfo{{hasNextPage}} edges {{ cursor node {{ {CLIP_FIELDS} }} }} }} }} }}");
    let data = gql(&query, json!({"login": login, "first": count, "after": cursor, "period": period}))?;
    Ok(page(&data["user"]["clips"], clip))
}

pub fn video_by_id(id: &str) -> Result<Video> {
    let query = format!("query($id:ID!){{ video(id:$id) {{ {VIDEO_FIELDS} }} }}");
    let data = gql(&query, json!({"id": id}))?;
    video(&data["video"]).ok_or_else(|| "Video not found".to_string())
}

/// The games a broadcast went through, for marks on its timeline.
pub fn video_chapters(id: &str) -> Result<Vec<Chapter>> {
    let query = "query($id:ID!){ video(id:$id) { moments(momentRequestType: VIDEO_CHAPTER_MARKERS) { edges { node { positionMilliseconds durationMilliseconds description } } } } }";
    let data = gql(query, json!({"id": id}))?;
    Ok(data["video"]["moments"]["edges"]
        .as_array()
        .map(|edges| {
            edges
                .iter()
                .map(|edge| Chapter {
                    start: edge["node"]["positionMilliseconds"].as_f64().unwrap_or(0.0) / 1000.0,
                    duration: edge["node"]["durationMilliseconds"].as_f64().unwrap_or(0.0) / 1000.0,
                    title: text(&edge["node"]["description"]),
                })
                .collect()
        })
        .unwrap_or_default())
}

#[derive(Clone, Debug, Default)]
pub struct SearchResults {
    pub channels: Vec<Channel>,
    pub games: Vec<Game>,
    /// Live streams whose title or category matches.
    pub streams: Vec<Stream>,
}

pub fn search(text_query: &str) -> Result<SearchResults> {
    let query = format!(
        "query($q:String!){{ searchFor(userQuery:$q, platform:\"web\", options:{{targets:[{{index:CHANNEL}}]}}) {{ channels {{ edges {{ item {{ ... on User {{ {CHANNEL_FIELDS} }} }} }} }} }} searchCategories(query:$q, first: 20) {{ edges {{ node {{ id displayName viewersCount boxArtURL(width: 285, height: 380) }} }} }} searchStreams(userQuery:$q, first: 20) {{ edges {{ node {{ {STREAM_FIELDS} }} }} }} }}"
    );
    let data = gql(&query, json!({"q": text_query}))?;
    let edges = |value: &Value| value["edges"].as_array().cloned().unwrap_or_default();
    Ok(SearchResults {
        channels: edges(&data["searchFor"]["channels"]).iter().filter_map(|edge| channel_from(&edge["item"])).collect(),
        games: edges(&data["searchCategories"]).iter().filter_map(|edge| game(&edge["node"])).collect(),
        streams: edges(&data["searchStreams"]).iter().filter_map(|edge| stream(&edge["node"])).collect(),
    })
}

/// The signed-in account.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub id: String,
    pub login: String,
    pub name: String,
    pub avatar: String,
}

/// A request to Twitch's official API as the signed-in account.
fn helix(path: &str) -> Result<Value> {
    let (client_id, access) = session().ok_or("Not signed in")?;
    let response = net::agent()
        .get(&format!("https://api.twitch.tv/helix/{path}"))
        .set("Client-Id", &client_id)
        .set("Authorization", &format!("Bearer {access}"))
        .call();
    match response {
        Ok(response) => {
            let body = response.into_string().map_err(|e| e.to_string())?;
            serde_json::from_str(&body).map_err(|e| e.to_string())
        }
        Err(ureq::Error::Status(401, _)) => Err("Sign-in expired".into()),
        Err(ureq::Error::Status(status, response)) => {
            let body: Value = response.into_string().ok().and_then(|b| serde_json::from_str(&b).ok()).unwrap_or(Value::Null);
            Err(format!("Twitch: {}", body["message"].as_str().map(str::to_string).unwrap_or_else(|| format!("error {status}"))))
        }
        Err(other) => Err(other.to_string()),
    }
}

pub fn current_user() -> Result<Account> {
    let data = helix("users")?;
    let user = &data["data"][0];
    if user["id"].is_null() {
        return Err("Not signed in".into());
    }
    Ok(Account { id: text(&user["id"]), login: text(&user["login"]), name: text(&user["display_name"]), avatar: text(&user["profile_image_url"]) })
}

/// Logins of every channel the account follows, most recently followed first.
pub fn followed_logins(user_id: &str) -> Result<Vec<String>> {
    let mut logins = Vec::new();
    let mut cursor = String::new();
    for _ in 0..10 {
        let after = if cursor.is_empty() { String::new() } else { format!("&after={cursor}") };
        let data = helix(&format!("channels/followed?user_id={user_id}&first=100{after}"))?;
        let Some(list) = data["data"].as_array() else { break };
        logins.extend(list.iter().filter_map(|item| item["broadcaster_login"].as_str().map(str::to_string)));
        cursor = text(&data["pagination"]["cursor"]);
        if cursor.is_empty() || list.is_empty() {
            break;
        }
    }
    Ok(logins)
}

/// How a player identifies itself when asking for a stream. Twitch decides
/// by this (among other things) whether ads are stitched in.
pub const PLAYER_TYPES: [&str; 5] = ["site", "embed", "popout", "autoplay", "picture-by-picture"];

fn usher_parameters(signature: &str, token: &str) -> String {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_micros()).unwrap_or(1);
    format!(
        "sig={signature}&token={}&allow_source=true&allow_audio_only=true&fast_bread=true&p={nonce}&player_backend=mediaplayer&playlist_include_framerate=true&supported_codecs=h264&platform=web",
        net::urlencode(token)
    )
}

/// The master playlist address of a live channel.
pub fn live_playlist_url(login: &str, player_type: &str) -> Result<String> {
    let query = "query($login:String!,$type:String!){ streamPlaybackAccessToken(channelName:$login, params:{platform:\"web\", playerBackend:\"mediaplayer\", playerType:$type}) { value signature } }";
    let data = gql(query, json!({"login": login, "type": player_type}))?;
    let access = &data["streamPlaybackAccessToken"];
    let (Some(value), Some(signature)) = (access["value"].as_str(), access["signature"].as_str()) else {
        return Err("Twitch gave no access to this stream".into());
    };
    Ok(format!("https://usher.ttvnw.net/api/channel/hls/{}.m3u8?{}", login.to_lowercase(), usher_parameters(signature, value)))
}

/// The master playlist address of a video (past broadcast, highlight, upload).
pub fn video_playlist_url(id: &str) -> Result<String> {
    let query = "query($id:ID!){ videoPlaybackAccessToken(id:$id, params:{platform:\"web\", playerBackend:\"mediaplayer\", playerType:\"site\"}) { value signature } }";
    let data = gql(query, json!({"id": id}))?;
    let access = &data["videoPlaybackAccessToken"];
    let (Some(value), Some(signature)) = (access["value"].as_str(), access["signature"].as_str()) else {
        return Err("Twitch gave no access to this video".into());
    };
    Ok(format!("https://usher.ttvnw.net/vod/{id}.m3u8?{}", usher_parameters(signature, value)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClipSource {
    pub quality: String,
    pub fps: f32,
    /// A plain MP4 file, signed.
    pub url: String,
}

pub fn clip_sources(slug: &str) -> Result<(Clip, Vec<ClipSource>)> {
    let query = format!("query($slug:ID!){{ clip(slug:$slug) {{ {CLIP_FIELDS} playbackAccessToken(params:{{platform:\"web\", playerBackend:\"mediaplayer\", playerType:\"site\"}}) {{ signature value }} videoQualities {{ quality frameRate sourceURL }} }} }}");
    let data = gql(&query, json!({"slug": slug}))?;
    let node = &data["clip"];
    let details = clip(node).ok_or("Clip not found")?;
    let (Some(value), Some(signature)) = (node["playbackAccessToken"]["value"].as_str(), node["playbackAccessToken"]["signature"].as_str()) else {
        return Err("Twitch gave no access to this clip".into());
    };
    let sources = node["videoQualities"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|quality| {
                    let url = quality["sourceURL"].as_str()?;
                    Some(ClipSource {
                        quality: text(&quality["quality"]),
                        fps: quality["frameRate"].as_f64().unwrap_or(30.0) as f32,
                        url: format!("{url}{}sig={signature}&token={}", if url.contains('?') { '&' } else { '?' }, net::urlencode(value)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((details, sources))
}

/// One chat message of a recorded broadcast.
#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    pub offset: f64,
    pub name: String,
    pub color: Option<String>,
    /// Text and emote IDs, in order.
    pub fragments: Vec<(String, Option<String>)>,
}

/// The recorded chat from `offset` seconds on (one page, about a minute).
pub fn video_comments(id: &str, offset: f64) -> Result<Vec<Comment>> {
    let query = "query($id:ID!,$offset:Int){ video(id:$id) { comments(contentOffsetSeconds:$offset) { edges { node { contentOffsetSeconds commenter { displayName } message { userColor fragments { text emote { emoteID } } } } } } } }";
    let data = gql(query, json!({"id": id, "offset": offset.max(0.0) as i64}))?;
    Ok(data["video"]["comments"]["edges"]
        .as_array()
        .map(|edges| {
            edges
                .iter()
                .map(|edge| {
                    let node = &edge["node"];
                    Comment {
                        offset: node["contentOffsetSeconds"].as_f64().unwrap_or(0.0),
                        name: text(&node["commenter"]["displayName"]),
                        color: node["message"]["userColor"].as_str().map(str::to_string),
                        fragments: node["message"]["fragments"]
                            .as_array()
                            .map(|list| list.iter().map(|f| (text(&f["text"]), f["emote"]["emoteID"].as_str().map(str::to_string))).collect())
                            .unwrap_or_default(),
                    }
                })
                .collect()
        })
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_from_node() {
        let node = json!({"id":"1","title":"Hi","viewersCount":42,"type":"live","createdAt":"2026-11-24T13:24:54Z","language":"EN",
            "broadcaster":{"id":"7","login":"someone","displayName":"SomeOne","profileImageURL":"https://x/a.png"},
            "game":{"id":"9","displayName":"Chess"}});
        let parsed = stream(&node).unwrap();
        assert_eq!(parsed.login, "someone");
        assert_eq!(parsed.name, "SomeOne");
        assert_eq!(parsed.viewers, 42);
        assert_eq!(parsed.game, "Chess");
        assert!(parsed.started > 1.7e9);
        assert!(parsed.thumbnail(3).contains("live_user_someone-440x248.jpg?t=3"));
        assert!(stream(&json!({"id":"1"})).is_none());
    }

    #[test]
    fn pages_carry_the_cursor_only_when_there_is_more() {
        let connection = json!({"pageInfo":{"hasNextPage":true},"edges":[
            {"cursor":"a","node":{"id":"1","displayName":"One","boxArtURL":"u","viewersCount":5}},
            {"cursor":"b","node":{"id":"2","displayName":"Two","boxArtURL":"u","viewersCount":3}},
            {"cursor":"c","node":{"id":null}}]});
        let games = page(&connection, game);
        assert_eq!(games.items.len(), 2);
        assert_eq!(games.cursor.as_deref(), Some("c"));
        let last = json!({"pageInfo":{"hasNextPage":false},"edges":[{"cursor":"a","node":{"id":"1"}}]});
        assert_eq!(page(&last, game).cursor, None);
    }

    #[test]
    fn offline_channel_has_no_stream() {
        let user = json!({"id":"7","login":"x","displayName":"X","stream":null,"followers":{"totalCount":12},"roles":{"isPartner":true},
            "lastBroadcast":{"startedAt":"2026-01-01T00:00:00Z"}});
        let parsed = channel_from(&user).unwrap();
        assert!(parsed.stream.is_none());
        assert_eq!(parsed.followers, 12);
        assert!(parsed.partner && parsed.last_live.is_some());
    }
}
