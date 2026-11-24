//! HLS playlists as Twitch writes them: the master list of qualities, and a
//! quality's list of segments with Twitch's own tags (ads, prefetch, elapsed
//! time).

#[derive(Clone, Debug, PartialEq)]
pub struct Variant {
    /// "1080p60", "720p60", "audio_only" — Twitch's group ID.
    pub id: String,
    /// "1080p60 (source)", as Twitch labels it.
    pub name: String,
    pub url: String,
    pub bandwidth: u32,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub codecs: String,
}

impl Variant {
    pub fn audio_only(&self) -> bool {
        self.height == 0
    }
}

fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = line;
    loop {
        let at = rest.find(name)?;
        let before_ok = at == 0 || matches!(rest.as_bytes()[at - 1], b',' | b':' | b' ');
        let after = &rest[at + name.len()..];
        if before_ok && after.starts_with('=') {
            let value = &after[1..];
            return Some(if let Some(quoted) = value.strip_prefix('"') {
                &quoted[..quoted.find('"').unwrap_or(quoted.len())]
            } else {
                &value[..value.find(',').unwrap_or(value.len())]
            });
        }
        rest = &rest[at + name.len()..];
    }
}

pub fn parse_master(text: &str) -> Vec<Variant> {
    let mut variants = Vec::new();
    let mut names: Vec<(String, String)> = Vec::new();
    let mut pending: Option<Variant> = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with("#EXT-X-MEDIA:") {
            if let (Some(id), Some(name)) = (attribute(line, "GROUP-ID"), attribute(line, "NAME")) {
                names.push((id.to_string(), name.to_string()));
            }
        } else if line.starts_with("#EXT-X-STREAM-INF:") {
            let id = attribute(line, "VIDEO").unwrap_or("").to_string();
            let (width, height) = attribute(line, "RESOLUTION")
                .and_then(|r| r.split_once('x'))
                .map(|(w, h)| (w.parse().unwrap_or(0), h.parse().unwrap_or(0)))
                .unwrap_or((0, 0));
            pending = Some(Variant {
                name: names.iter().find(|(group, _)| *group == id).map(|(_, n)| n.clone()).unwrap_or_else(|| id.clone()),
                id,
                url: String::new(),
                bandwidth: attribute(line, "BANDWIDTH").and_then(|v| v.parse().ok()).unwrap_or(0),
                width,
                height,
                fps: attribute(line, "FRAME-RATE").and_then(|v| v.parse().ok()).unwrap_or(0.0),
                codecs: attribute(line, "CODECS").unwrap_or("").to_string(),
            });
        } else if !line.is_empty() && !line.starts_with('#') {
            if let Some(mut variant) = pending.take() {
                variant.url = line.to_string();
                variants.push(variant);
            }
        }
    }
    variants
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub sequence: u64,
    pub url: String,
    pub duration: f64,
    /// Seconds from the playlist's first segment (VOD: from the start).
    pub start: f64,
    /// Wall clock, seconds since 1970, where the playlist says.
    pub date: Option<f64>,
    /// Twitch's title: "live" for the stream itself, otherwise an ad.
    pub title: String,
    pub discontinuity: bool,
    pub ad: bool,
    /// Announced ahead of time (low latency): not complete yet when listed.
    pub prefetch: bool,
    /// The init segment in force (fMP4).
    pub map: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaPlaylist {
    pub segments: Vec<Segment>,
    pub target_duration: f64,
    pub ended: bool,
    /// Stream time of the first listed segment (Twitch's ELAPSED-SECS).
    pub elapsed: f64,
    /// Twitch's TOTAL-SECS: how long the stream or video is by now.
    pub total: f64,
    /// An ad break is stitched into this playlist.
    pub has_ads: bool,
}

/// "2026-11-24T15:38:43.946Z" → seconds since 1970.
pub fn parse_date(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute) = (num(11..13)?, num(14..16)?);
    let rest = text.get(17..)?;
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
    let seconds: f64 = rest[..end].parse().ok()?;
    // Days from civil (Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let mut t = (days * 86_400 + hour * 3600 + minute * 60) as f64 + seconds;
    let zone = &rest[end..];
    if let Some(sign) = zone.chars().next().filter(|c| *c == '+' || *c == '-') {
        let digits: String = zone[1..].chars().filter(char::is_ascii_digit).collect();
        if digits.len() >= 4 {
            let offset = digits[0..2].parse::<f64>().unwrap_or(0.0) * 3600.0 + digits[2..4].parse::<f64>().unwrap_or(0.0) * 60.0;
            t += if sign == '+' { -offset } else { offset };
        }
    }
    Some(t)
}

fn resolve(base: &str, reference: &str) -> String {
    if reference.starts_with("http://") || reference.starts_with("https://") {
        return reference.to_string();
    }
    let path_end = base.find('?').unwrap_or(base.len());
    let base = &base[..path_end];
    if let Some(absolute) = reference.strip_prefix('/') {
        let scheme_end = base.find("://").map(|i| i + 3).unwrap_or(0);
        let host_end = base[scheme_end..].find('/').map(|i| i + scheme_end).unwrap_or(base.len());
        return format!("{}/{}", &base[..host_end], absolute);
    }
    match base.rfind('/') {
        Some(slash) => format!("{}/{}", &base[..slash], reference),
        None => reference.to_string(),
    }
}

pub fn parse_media(text: &str, base_url: &str) -> MediaPlaylist {
    let mut playlist = MediaPlaylist::default();
    let mut sequence = 0u64;
    let mut start = 0.0;
    let mut date: Option<f64> = None;
    let mut map: Option<String> = None;
    let mut discontinuity = false;
    let mut pending: Option<(f64, String)> = None;
    for line in text.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("#EXTINF:") {
            let (duration, title) = value.split_once(',').unwrap_or((value, ""));
            pending = Some((duration.parse().unwrap_or(0.0), title.to_string()));
        } else if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            sequence = value.parse().unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            playlist.target_duration = value.parse().unwrap_or(0.0);
        } else if let Some(value) = line.strip_prefix("#EXT-X-TWITCH-ELAPSED-SECS:") {
            playlist.elapsed = value.parse().unwrap_or(0.0);
        } else if let Some(value) = line.strip_prefix("#EXT-X-TWITCH-TOTAL-SECS:") {
            playlist.total = value.parse().unwrap_or(0.0);
        } else if let Some(value) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
            date = parse_date(value);
        } else if line.starts_with("#EXT-X-MAP:") {
            map = attribute(line, "URI").map(|uri| resolve(base_url, uri));
        } else if line.starts_with("#EXT-X-DISCONTINUITY") && !line.starts_with("#EXT-X-DISCONTINUITY-SEQUENCE") {
            discontinuity = true;
        } else if line.starts_with("#EXT-X-DATERANGE:") {
            if attribute(line, "CLASS").is_some_and(|class| class.contains("stitched-ad")) || line.contains("stitched-ad-") {
                playlist.has_ads = true;
            }
        } else if line == "#EXT-X-ENDLIST" {
            playlist.ended = true;
        } else if let Some(url) = line.strip_prefix("#EXT-X-TWITCH-PREFETCH:") {
            // Twitch announces the next segments (2 s each) before they are complete.
            let last_ad = playlist.segments.last().is_some_and(|s| s.ad);
            playlist.segments.push(Segment {
                sequence,
                url: resolve(base_url, url),
                duration: 2.0,
                start,
                date,
                title: "live".into(),
                discontinuity: false,
                ad: last_ad,
                prefetch: true,
                map: map.clone(),
            });
            sequence += 1;
            start += 2.0;
            date = date.map(|d| d + 2.0);
        } else if !line.is_empty() && !line.starts_with('#') {
            let (duration, title) = pending.take().unwrap_or((0.0, String::new()));
            // Twitch titles its own segments "live" (or nothing, in videos);
            // stitched ads carry the ad system's name.
            let ad = !(title.is_empty() || title == "live");
            if ad {
                playlist.has_ads = true;
            }
            playlist.segments.push(Segment {
                sequence,
                url: resolve(base_url, line),
                duration,
                start,
                date,
                title,
                discontinuity,
                ad,
                prefetch: false,
                map: map.clone(),
            });
            discontinuity = false;
            sequence += 1;
            start += duration;
            date = date.map(|d| d + duration);
        }
    }
    playlist
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_lists_qualities() {
        let text = include_str!("../../testdata/live-master.m3u8");
        let variants = parse_master(text);
        assert!(variants.len() >= 3);
        assert_eq!(variants[0].height, 1080);
        assert_eq!(variants[0].name, "1080p60 (source)");
        assert_eq!(variants[0].fps, 60.0);
        assert!(variants[0].url.starts_with("https://"));
        assert!(variants.last().unwrap().audio_only());
    }

    #[test]
    fn media_lists_segments_with_time() {
        let text = include_str!("../../testdata/live-media.m3u8");
        let playlist = parse_media(text, "https://example.com/a/b.m3u8");
        assert!(playlist.segments.len() > 5);
        assert!(!playlist.ended);
        assert!(playlist.elapsed > 0.0);
        let first = &playlist.segments[0];
        assert!(first.map.is_some());
        assert_eq!(first.title, "live");
        assert!(!first.ad);
        assert!(first.date.unwrap() > 1.7e9);
        assert_eq!(playlist.elapsed, 7608.0);
        assert!(playlist.segments.last().unwrap().prefetch);
        let second = &playlist.segments[1];
        assert_eq!(second.sequence, first.sequence + 1);
        assert!((second.date.unwrap() - first.date.unwrap() - first.duration).abs() < 0.01);
    }

    #[test]
    fn dates() {
        assert_eq!(parse_date("1970-01-02T00:00:00Z"), Some(86_400.0));
        assert_eq!(parse_date("2026-11-24T15:38:43.946Z").map(|t| (t * 1000.0).round()), Some(1_795_534_723_946.0));
        assert_eq!(parse_date("1970-01-01T01:00:00+01:00"), Some(0.0));
        assert_eq!(parse_date("2026-11-24T15:38ü4.946Z"), None, "a character across byte 17");
    }

    #[test]
    fn ads_and_relative_urls() {
        let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-MAP:URI=\"init-0.mp4\"\n#EXT-X-DATERANGE:ID=\"stitched-ad-1\",CLASS=\"twitch-stitched-ad\",START-DATE=\"2026-01-01T00:00:00Z\"\n#EXTINF:2.0,Amazon|123\n1.mp4\n#EXT-X-DISCONTINUITY\n#EXTINF:2.0,live\n/abs/2.mp4\n#EXT-X-ENDLIST\n";
        let playlist = parse_media(text, "https://h.example/v/x/index.m3u8?token=1");
        assert!(playlist.has_ads && playlist.ended);
        assert!(playlist.segments[0].ad);
        assert_eq!(playlist.segments[0].url, "https://h.example/v/x/1.mp4");
        assert_eq!(playlist.segments[0].map.as_deref(), Some("https://h.example/v/x/init-0.mp4"));
        assert!(!playlist.segments[1].ad && playlist.segments[1].discontinuity);
        assert_eq!(playlist.segments[1].url, "https://h.example/abs/2.mp4");
        assert_eq!(playlist.segments[1].sequence, 8);
    }
}
