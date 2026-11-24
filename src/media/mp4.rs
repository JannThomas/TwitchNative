//! Fragmented MP4 (CMAF), as Twitch serves live streams and videos: the init
//! segment describes the tracks, each media segment is a run of moof/mdat
//! pairs. Samples come out the way the TV's decoder takes them: H.264/HEVC as
//! Annex-B access units (parameter sets in front of every keyframe), AAC as
//! ADTS frames.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
    Av1,
    Aac,
    Other,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub id: u32,
    pub codec: Codec,
    pub timescale: u32,
    pub width: u32,
    pub height: u32,
    /// Bytes of each NAL's length prefix (video).
    nal_length: usize,
    /// SPS/PPS (and VPS), Annex-B, for the front of keyframes.
    parameter_sets: Vec<u8>,
    /// ADTS header fields (audio).
    aac_profile: u8,
    aac_rate_index: u8,
    aac_channels: u8,
    pub sample_rate: u32,
    default_duration: u32,
    default_size: u32,
    default_flags: u32,
}

impl Track {
    pub fn is_video(&self) -> bool {
        matches!(self.codec, Codec::H264 | Codec::H265 | Codec::Av1)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Init {
    pub tracks: Vec<Track>,
}

impl Init {
    pub fn video(&self) -> Option<&Track> {
        self.tracks.iter().find(|t| t.is_video())
    }
    #[cfg(test)]
    pub fn audio(&self) -> Option<&Track> {
        self.tracks.iter().find(|t| t.codec == Codec::Aac)
    }
}

pub struct Sample {
    pub video: bool,
    /// Presentation and decode time in seconds, on the stream's own timeline.
    pub pts: f64,
    pub dts: f64,
    pub duration: f64,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

struct Boxes<'a> {
    data: &'a [u8],
    at: usize,
}

fn boxes(data: &[u8]) -> Boxes<'_> {
    Boxes { data, at: 0 }
}

impl<'a> Iterator for Boxes<'a> {
    /// (type, payload, offset of the box's first byte within the parent)
    type Item = ([u8; 4], &'a [u8], usize);

    fn next(&mut self) -> Option<Self::Item> {
        let rest = self.data.get(self.at..)?;
        if rest.len() < 8 {
            return None;
        }
        let mut size = u32be(rest, 0) as usize;
        let kind = [rest[4], rest[5], rest[6], rest[7]];
        let mut header = 8;
        if size == 1 {
            if rest.len() < 16 {
                return None;
            }
            size = u64be(rest, 8) as usize;
            header = 16;
        } else if size == 0 {
            size = rest.len();
        }
        if size < header || size > rest.len() {
            return None;
        }
        let start = self.at;
        self.at += size;
        Some((kind, &rest[header..size], start))
    }
}

fn find<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data).find(|(k, _, _)| k == kind).map(|(_, payload, _)| payload)
}

fn u16be(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map(|s| u16::from_be_bytes([s[0], s[1]])).unwrap_or(0)
}
fn u32be(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]])).unwrap_or(0)
}
fn u64be(b: &[u8], at: usize) -> u64 {
    ((u32be(b, at) as u64) << 32) | u32be(b, at + 4) as u64
}

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const AAC_RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

pub fn parse_init(data: &[u8]) -> Init {
    let mut init = Init::default();
    let Some(moov) = find(data, b"moov") else { return init };
    for (kind, trak, _) in boxes(moov) {
        if &kind != b"trak" {
            continue;
        }
        let Some(tkhd) = find(trak, b"tkhd") else { continue };
        let id = if tkhd.first() == Some(&1) { u32be(tkhd, 20) } else { u32be(tkhd, 12) };
        let Some(mdia) = find(trak, b"mdia") else { continue };
        let mdhd = find(mdia, b"mdhd").unwrap_or(&[]);
        let timescale = if mdhd.first() == Some(&1) { u32be(mdhd, 20) } else { u32be(mdhd, 12) };
        let Some(stsd) = find(mdia, b"minf").and_then(|minf| find(minf, b"stbl")).and_then(|stbl| find(stbl, b"stsd")) else {
            continue;
        };
        let Some((entry_kind, entry, _)) = stsd.get(8..).and_then(|entries| boxes(entries).next()) else { continue };
        let mut track = Track {
            id,
            codec: Codec::Other,
            timescale: timescale.max(1),
            width: 0,
            height: 0,
            nal_length: 4,
            parameter_sets: Vec::new(),
            aac_profile: 2,
            aac_rate_index: 3,
            aac_channels: 2,
            sample_rate: 48000,
            default_duration: 0,
            default_size: 0,
            default_flags: 0,
        };
        match &entry_kind {
            b"avc1" | b"avc3" => {
                track.codec = Codec::H264;
                track.width = u16be(entry, 24) as u32;
                track.height = u16be(entry, 26) as u32;
                if let Some(avcc) = entry.get(78..).and_then(|rest| find(rest, b"avcC")) {
                    track.nal_length = (avcc.get(4).copied().unwrap_or(3) & 3) as usize + 1;
                    let mut at = 5;
                    for round in 0..2 {
                        let mut count = avcc.get(at).copied().unwrap_or(0) as usize;
                        if round == 0 {
                            count &= 0x1f;
                        }
                        at += 1;
                        for _ in 0..count {
                            let length = u16be(avcc, at) as usize;
                            at += 2;
                            if let Some(nal) = avcc.get(at..at + length) {
                                track.parameter_sets.extend_from_slice(&START_CODE);
                                track.parameter_sets.extend_from_slice(nal);
                            }
                            at += length;
                        }
                    }
                }
            }
            b"hvc1" | b"hev1" => {
                track.codec = Codec::H265;
                track.width = u16be(entry, 24) as u32;
                track.height = u16be(entry, 26) as u32;
                if let Some(hvcc) = entry.get(78..).and_then(|rest| find(rest, b"hvcC")) {
                    track.nal_length = (hvcc.get(21).copied().unwrap_or(3) & 3) as usize + 1;
                    let arrays = hvcc.get(22).copied().unwrap_or(0);
                    let mut at = 23;
                    for _ in 0..arrays {
                        let count = u16be(hvcc, at + 1) as usize;
                        at += 3;
                        for _ in 0..count {
                            let length = u16be(hvcc, at) as usize;
                            at += 2;
                            if let Some(nal) = hvcc.get(at..at + length) {
                                track.parameter_sets.extend_from_slice(&START_CODE);
                                track.parameter_sets.extend_from_slice(nal);
                            }
                            at += length;
                        }
                    }
                }
            }
            b"av01" => {
                track.codec = Codec::Av1;
                track.width = u16be(entry, 24) as u32;
                track.height = u16be(entry, 26) as u32;
            }
            b"mp4a" => {
                track.codec = Codec::Aac;
                track.aac_channels = u16be(entry, 16) as u8;
                track.sample_rate = u16be(entry, 24) as u32;
                // The AudioSpecificConfig, where the esds has one: the last
                // word on profile, rate and channels.
                if let Some(esds) = entry.get(28..).and_then(|rest| find(rest, b"esds")) {
                    if let Some(config) = decoder_specific_info(esds) {
                        if config.len() >= 2 {
                            let object = config[0] >> 3;
                            let rate = ((config[0] & 7) << 1) | (config[1] >> 7);
                            let channels = (config[1] >> 3) & 0xf;
                            if (1..=4).contains(&object) {
                                track.aac_profile = object;
                            }
                            if (rate as usize) < AAC_RATES.len() {
                                track.aac_rate_index = rate;
                                track.sample_rate = AAC_RATES[rate as usize];
                            }
                            if channels > 0 {
                                track.aac_channels = channels;
                            }
                        }
                    }
                } else if let Some(index) = AAC_RATES.iter().position(|r| *r == track.sample_rate) {
                    track.aac_rate_index = index as u8;
                }
            }
            _ => {}
        }
        init.tracks.push(track);
    }
    if let Some(mvex) = find(moov, b"mvex") {
        for (kind, trex, _) in boxes(mvex) {
            if &kind != b"trex" {
                continue;
            }
            let id = u32be(trex, 4);
            if let Some(track) = init.tracks.iter_mut().find(|t| t.id == id) {
                track.default_duration = u32be(trex, 12);
                track.default_size = u32be(trex, 16);
                track.default_flags = u32be(trex, 20);
            }
        }
    }
    init
}

/// The DecoderSpecificInfo (tag 5) inside an esds box.
fn decoder_specific_info(esds: &[u8]) -> Option<&[u8]> {
    fn descriptor(data: &[u8], at: usize) -> Option<(u8, usize, usize)> {
        let tag = *data.get(at)?;
        let mut at = at + 1;
        let mut length = 0usize;
        for _ in 0..4 {
            let byte = *data.get(at)?;
            at += 1;
            length = (length << 7) | (byte & 0x7f) as usize;
            if byte & 0x80 == 0 {
                break;
            }
        }
        Some((tag, at, length))
    }
    let data = esds.get(4..)?;
    let (tag, body, _) = descriptor(data, 0)?;
    if tag != 3 {
        return None;
    }
    let flags = *data.get(body + 2)?;
    let mut at = body + 3;
    if flags & 0x80 != 0 {
        at += 2;
    }
    if flags & 0x40 != 0 {
        at += 1 + *data.get(at)? as usize;
    }
    if flags & 0x20 != 0 {
        at += 2;
    }
    let (tag, body, _) = descriptor(data, at)?;
    if tag != 4 {
        return None;
    }
    let (tag, body, length) = descriptor(data, body + 13)?;
    if tag != 5 {
        return None;
    }
    data.get(body..body + length)
}

/// All samples of a media segment, in decode order across tracks.
pub fn parse_segment(init: &Init, data: &[u8]) -> Vec<Sample> {
    let mut samples = Vec::new();
    for (kind, moof, moof_at) in boxes(data) {
        if &kind != b"moof" {
            continue;
        }
        for (kind, traf, _) in boxes(moof) {
            if &kind != b"traf" {
                continue;
            }
            read_fragment(init, data, moof_at, traf, &mut samples);
        }
    }
    samples.sort_by(|a, b| a.dts.total_cmp(&b.dts));
    samples
}

fn read_fragment(init: &Init, data: &[u8], moof_at: usize, traf: &[u8], out: &mut Vec<Sample>) {
    let Some(tfhd) = find(traf, b"tfhd") else { return };
    let flags = u32be(tfhd, 0) & 0xff_ffff;
    let Some(track) = init.tracks.iter().find(|t| t.id == u32be(tfhd, 4)) else { return };
    if track.codec == Codec::Other {
        return;
    }
    let mut at = 8;
    let mut base = moof_at;
    if flags & 0x1 != 0 {
        base = u64be(tfhd, at) as usize;
        at += 8;
    }
    if flags & 0x2 != 0 {
        at += 4;
    }
    let mut default_duration = track.default_duration;
    let mut default_size = track.default_size;
    let mut default_flags = track.default_flags;
    if flags & 0x8 != 0 {
        default_duration = u32be(tfhd, at);
        at += 4;
    }
    if flags & 0x10 != 0 {
        default_size = u32be(tfhd, at);
        at += 4;
    }
    if flags & 0x20 != 0 {
        default_flags = u32be(tfhd, at);
    }
    let mut decode_time = find(traf, b"tfdt")
        .map(|tfdt| if tfdt.first() == Some(&1) { u64be(tfdt, 4) } else { u32be(tfdt, 4) as u64 })
        .unwrap_or(0);
    let scale = track.timescale as f64;
    let mut offset = base;
    for (kind, trun, _) in boxes(traf) {
        if &kind != b"trun" {
            continue;
        }
        let version = trun.first().copied().unwrap_or(0);
        let flags = u32be(trun, 0) & 0xff_ffff;
        let count = u32be(trun, 4) as usize;
        // A two-second fragment holds a few hundred samples at most.
        if count > 100_000 {
            return;
        }
        let mut at = 8;
        if flags & 0x1 != 0 {
            offset = (base as i64 + u32be(trun, at) as i32 as i64).max(0) as usize;
            at += 4;
        }
        let first_flags = if flags & 0x4 != 0 {
            at += 4;
            Some(u32be(trun, at - 4))
        } else {
            None
        };
        for index in 0..count {
            let mut duration = default_duration;
            let mut size = default_size;
            let mut sample_flags = default_flags;
            let mut composition = 0i64;
            if flags & 0x100 != 0 {
                duration = u32be(trun, at);
                at += 4;
            }
            if flags & 0x200 != 0 {
                size = u32be(trun, at);
                at += 4;
            }
            if flags & 0x400 != 0 {
                sample_flags = u32be(trun, at);
                at += 4;
            }
            if flags & 0x800 != 0 {
                let raw = u32be(trun, at);
                composition = if version == 0 { raw as i64 } else { raw as i32 as i64 };
                at += 4;
            }
            if index == 0 {
                if let Some(first) = first_flags {
                    sample_flags = first;
                }
            }
            let Some(payload) = data.get(offset..offset + size as usize) else { return };
            offset += size as usize;
            let dts = decode_time as f64 / scale;
            let pts = (decode_time as i64 + composition) as f64 / scale;
            decode_time += duration as u64;
            let sync = sample_flags & 0x1_0000 == 0;
            let sample = if track.is_video() {
                let (bytes, keyframe) = annex_b(track, payload, sync);
                Sample { video: true, pts, dts, duration: duration as f64 / scale, keyframe, data: bytes }
            } else {
                Sample { video: false, pts, dts, duration: duration as f64 / scale, keyframe: true, data: adts(track, payload) }
            };
            out.push(sample);
        }
    }
}

/// A whole, unfragmented MP4 file (Twitch's clips): its tracks and every
/// sample, in decode order across tracks.
pub fn parse_progressive(data: &[u8]) -> (Init, Vec<Sample>) {
    let init = parse_init(data);
    let mut samples = Vec::new();
    let Some(moov) = find(data, b"moov") else { return (init, samples) };
    for (kind, trak, _) in boxes(moov) {
        if &kind != b"trak" {
            continue;
        }
        let Some(tkhd) = find(trak, b"tkhd") else { continue };
        let id = if tkhd.first() == Some(&1) { u32be(tkhd, 20) } else { u32be(tkhd, 12) };
        let Some(track) = init.tracks.iter().find(|t| t.id == id && t.codec != Codec::Other) else { continue };
        let Some(stbl) = find(trak, b"mdia").and_then(|mdia| find(mdia, b"minf")).and_then(|minf| find(minf, b"stbl")) else { continue };
        let table = |kind: &[u8; 4]| find(stbl, kind).unwrap_or(&[]);
        let (stts, ctts, stsc, stsz, stss) = (table(b"stts"), table(b"ctts"), table(b"stsc"), table(b"stsz"), table(b"stss"));
        let (offsets, wide) = match find(stbl, b"co64") {
            Some(co64) => (co64, true),
            None => (table(b"stco"), false),
        };
        let count = u32be(stsz, 8) as usize;
        let uniform = u32be(stsz, 4);
        if count == 0 || count > 2_000_000 {
            continue;
        }
        // Decode times, from runs of equal durations.
        let mut times = Vec::with_capacity(count);
        let mut time = 0u64;
        for entry in 0..u32be(stts, 4) as usize {
            let (run, delta) = (u32be(stts, 8 + entry * 8), u32be(stts, 12 + entry * 8));
            for _ in 0..run.min((count - times.len()) as u32) {
                times.push((time, delta));
                time += delta as u64;
            }
        }
        let mut shifts = Vec::with_capacity(count);
        let version = ctts.first().copied().unwrap_or(0);
        for entry in 0..u32be(ctts, 4) as usize {
            let (run, raw) = (u32be(ctts, 8 + entry * 8), u32be(ctts, 12 + entry * 8));
            let shift = if version == 0 { raw as i64 } else { raw as i32 as i64 };
            for _ in 0..run.min((count - shifts.len()) as u32) {
                shifts.push(shift);
            }
        }
        let sync: std::collections::HashSet<u32> = (0..u32be(stss, 4) as usize).map(|entry| u32be(stss, 8 + entry * 4)).collect();
        let chunk_count = u32be(offsets, 4) as usize;
        let runs: Vec<(usize, usize)> = (0..u32be(stsc, 4) as usize).map(|entry| (u32be(stsc, 8 + entry * 12) as usize, u32be(stsc, 12 + entry * 12) as usize)).collect();
        let scale = track.timescale as f64;
        let mut index = 0usize;
        'chunks: for chunk in 0..chunk_count {
            let per_chunk = runs.iter().rev().find(|(first, _)| *first <= chunk + 1).map(|(_, n)| *n).unwrap_or(0);
            let mut offset = if wide { u64be(offsets, 8 + chunk * 8) as usize } else { u32be(offsets, 8 + chunk * 4) as usize };
            for _ in 0..per_chunk {
                if index >= count {
                    break 'chunks;
                }
                let size = if uniform != 0 { uniform } else { u32be(stsz, 12 + index * 4) } as usize;
                let Some(payload) = data.get(offset..offset + size) else { break 'chunks };
                offset += size;
                let (decode, delta) = times.get(index).copied().unwrap_or((time, 0));
                let shift = shifts.get(index).copied().unwrap_or(0);
                let dts = decode as f64 / scale;
                let pts = (decode as i64 + shift) as f64 / scale;
                let duration = delta as f64 / scale;
                if track.is_video() {
                    let (bytes, keyframe) = annex_b(track, payload, sync.is_empty() || sync.contains(&(index as u32 + 1)));
                    samples.push(Sample { video: true, pts, dts, duration, keyframe, data: bytes });
                } else {
                    samples.push(Sample { video: false, pts, dts, duration, keyframe: true, data: adts(track, payload) });
                }
                index += 1;
            }
        }
    }
    samples.sort_by(|a, b| a.dts.total_cmp(&b.dts));
    // Players start a file at its first picture: so does this.
    if let Some(origin) = samples.iter().filter(|s| s.video).map(|s| s.pts).reduce(f64::min) {
        if origin > 0.0 {
            for sample in &mut samples {
                sample.pts -= origin;
                sample.dts -= origin;
            }
        }
    }
    (init, samples)
}

/// Length-prefixed NALs → start codes; parameter sets in front of keyframes.
fn annex_b(track: &Track, payload: &[u8], sync: bool) -> (Vec<u8>, bool) {
    if track.codec == Codec::Av1 {
        return (payload.to_vec(), sync);
    }
    let mut keyframe = false;
    let mut body = Vec::with_capacity(payload.len() + 64);
    let mut at = 0;
    while at + track.nal_length <= payload.len() {
        let mut length = 0usize;
        for byte in &payload[at..at + track.nal_length] {
            length = (length << 8) | *byte as usize;
        }
        at += track.nal_length;
        let Some(nal) = payload.get(at..at + length) else { break };
        at += length;
        if nal.is_empty() {
            continue;
        }
        match track.codec {
            Codec::H264 => {
                let kind = nal[0] & 0x1f;
                // The stream's own parameter sets and delimiters are dropped:
                // the track's go in front of every keyframe.
                if matches!(kind, 7 | 8 | 9) {
                    continue;
                }
                if kind == 5 {
                    keyframe = true;
                }
            }
            _ => {
                let kind = (nal[0] >> 1) & 0x3f;
                if matches!(kind, 32 | 33 | 34 | 35) {
                    continue;
                }
                if (16..=21).contains(&kind) {
                    keyframe = true;
                }
            }
        }
        body.extend_from_slice(&START_CODE);
        body.extend_from_slice(nal);
    }
    if keyframe {
        let mut out = Vec::with_capacity(track.parameter_sets.len() + body.len());
        out.extend_from_slice(&track.parameter_sets);
        out.extend_from_slice(&body);
        (out, true)
    } else {
        (body, false)
    }
}

fn adts(track: &Track, payload: &[u8]) -> Vec<u8> {
    let length = payload.len() + 7;
    let mut out = Vec::with_capacity(length);
    out.push(0xff);
    out.push(0xf1);
    out.push(((track.aac_profile.saturating_sub(1)) << 6) | (track.aac_rate_index << 2) | (track.aac_channels >> 2));
    out.push(((track.aac_channels & 3) << 6) | ((length >> 11) & 3) as u8);
    out.push(((length >> 3) & 0xff) as u8);
    out.push((((length & 7) << 5) | 0x1f) as u8);
    out.push(0xfc);
    out.extend_from_slice(payload);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_init() -> Init {
        parse_init(include_bytes!("../../testdata/live-init.mp4"))
    }

    #[test]
    fn init_describes_both_tracks() {
        let init = sample_init();
        let video = init.video().expect("video track");
        assert_eq!(video.codec, Codec::H264);
        assert_eq!((video.width, video.height), (1280, 720));
        assert!(video.parameter_sets.starts_with(&START_CODE));
        assert_eq!(video.parameter_sets[4] & 0x1f, 7, "SPS first");
        let audio = init.audio().expect("audio track");
        assert_eq!(audio.sample_rate, 48000);
        assert_eq!(audio.aac_channels, 2);
    }

    #[test]
    fn segment_yields_ordered_samples() {
        let init = sample_init();
        let samples = parse_segment(&init, include_bytes!("../../testdata/live-seg1.m4s"));
        let video: Vec<&Sample> = samples.iter().filter(|s| s.video).collect();
        let audio: Vec<&Sample> = samples.iter().filter(|s| !s.video).collect();
        // Two seconds at 60 fps and 48 kHz.
        assert!((115..=125).contains(&video.len()), "video frames: {}", video.len());
        assert!((90..=98).contains(&audio.len()), "audio frames: {}", audio.len());
        assert!(video[0].keyframe);
        assert!(video[0].data.starts_with(&START_CODE));
        assert_eq!(video[0].data[4] & 0x1f, 7, "keyframe starts with SPS");
        assert!(video.iter().filter(|s| s.keyframe).count() >= 1);
        assert!(samples.windows(2).all(|w| w[0].dts <= w[1].dts));
        assert!(audio.iter().all(|s| s.data[0] == 0xff && s.data[1] == 0xf1));
        let span = video.last().unwrap().dts - video[0].dts;
        assert!((1.9..2.1).contains(&span), "span {span}");
        // The next segment continues the same timeline.
        let next = parse_segment(&init, include_bytes!("../../testdata/live-seg2.m4s"));
        let gap = next.iter().find(|s| s.video).unwrap().dts - video.last().unwrap().dts;
        assert!((0.01..0.03).contains(&gap), "gap {gap}");
    }

    #[test]
    fn adts_header_carries_the_length() {
        let init = sample_init();
        let frame = adts(init.audio().unwrap(), &[0u8; 100]);
        let length = ((frame[3] as usize & 3) << 11) | ((frame[4] as usize) << 3) | (frame[5] as usize >> 5);
        assert_eq!(length, 107);
        assert_eq!((frame[2] >> 2) & 0xf, 3, "48 kHz");
    }

    #[test]
    fn truncated_input_is_survived() {
        let init = sample_init();
        let whole = include_bytes!("../../testdata/live-seg1.m4s");
        for cut in [0, 7, 100, 500, whole.len() / 2] {
            let _ = parse_segment(&init, &whole[..cut]);
        }
        let _ = parse_init(&include_bytes!("../../testdata/live-init.mp4")[..300]);
    }
}

#[cfg(test)]
mod dump {
    /// `cargo test dump_elementary -- --ignored`: writes the demuxed streams
    /// to /tmp for ffprobe.
    #[test]
    #[ignore]
    fn dump_elementary() {
        let init = super::parse_init(include_bytes!("../../testdata/live-init.mp4"));
        let mut video = Vec::new();
        let mut audio = Vec::new();
        for segment in [&include_bytes!("../../testdata/live-seg1.m4s")[..], &include_bytes!("../../testdata/live-seg2.m4s")[..]] {
            for sample in super::parse_segment(&init, segment) {
                if sample.video { video.extend(sample.data) } else { audio.extend(sample.data) }
            }
        }
        std::fs::write("/tmp/twx/out.h264", video).unwrap();
        std::fs::write("/tmp/twx/out.aac", audio).unwrap();
    }
}
