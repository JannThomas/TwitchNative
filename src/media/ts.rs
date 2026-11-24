//! MPEG transport stream segments, as Twitch still serves some channels and
//! older recordings: 188-byte packets carrying H.264 (already Annex-B) and
//! ADTS AAC. Samples come out in the same shape `mp4` produces.

use super::mp4::Sample;
use std::collections::HashMap;

const PACKET: usize = 188;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Video,
    Audio,
}

#[derive(Default)]
struct Pes {
    data: Vec<u8>,
}

fn timestamp(b: &[u8]) -> f64 {
    let value = ((b[0] as u64 >> 1) & 0x07) << 30 | (b[1] as u64) << 22 | ((b[2] as u64 >> 1) & 0x7f) << 15 | (b[3] as u64) << 7 | (b[4] as u64 >> 1);
    value as f64 / 90_000.0
}

/// A finished PES packet → samples.
fn emit(kind: Kind, pes: &[u8], out: &mut Vec<Sample>) {
    if pes.len() < 9 || pes[0] != 0 || pes[1] != 0 || pes[2] != 1 {
        return;
    }
    let flags = pes[7];
    let header = 9 + pes[8] as usize;
    if header > pes.len() || flags & 0x80 == 0 || pes.len() < 14 {
        return;
    }
    let pts = timestamp(&pes[9..14]);
    let dts = if flags & 0x40 != 0 && pes.len() >= 19 { timestamp(&pes[14..19]) } else { pts };
    let payload = &pes[header..];
    match kind {
        Kind::Video => {
            // An IDR slice (type 5) makes it a keyframe; HEVC isn't served in TS.
            let mut keyframe = false;
            let mut at = 0;
            while at + 4 <= payload.len() {
                if payload[at] == 0 && payload[at + 1] == 0 && payload[at + 2] == 1 {
                    if payload[at + 3] & 0x1f == 5 {
                        keyframe = true;
                        break;
                    }
                    at += 3;
                } else {
                    at += 1;
                }
            }
            out.push(Sample { video: true, pts, dts, duration: 0.0, keyframe, data: payload.to_vec() });
        }
        Kind::Audio => {
            // Several ADTS frames to a packet: one sample each.
            const RATES: [f64; 13] = [96000.0, 88200.0, 64000.0, 48000.0, 44100.0, 32000.0, 24000.0, 22050.0, 16000.0, 12000.0, 11025.0, 8000.0, 7350.0];
            let mut at = 0;
            let mut time = pts;
            while at + 7 <= payload.len() {
                if payload[at] != 0xff || payload[at + 1] & 0xf0 != 0xf0 {
                    at += 1;
                    continue;
                }
                let length = ((payload[at + 3] as usize & 3) << 11) | ((payload[at + 4] as usize) << 3) | (payload[at + 5] as usize >> 5);
                if length < 7 || at + length > payload.len() {
                    break;
                }
                let rate = RATES.get(((payload[at + 2] >> 2) & 0xf) as usize).copied().unwrap_or(48000.0);
                let duration = 1024.0 / rate;
                out.push(Sample { video: false, pts: time, dts: time, duration, keyframe: true, data: payload[at..at + length].to_vec() });
                time += duration;
                at += length;
            }
        }
    }
}

/// All samples of a segment, in decode order across tracks.
pub fn parse_segment(data: &[u8]) -> Vec<Sample> {
    let mut samples = Vec::new();
    let mut program_map: Option<u16> = None;
    let mut kinds: HashMap<u16, Kind> = HashMap::new();
    let mut pending: HashMap<u16, Pes> = HashMap::new();
    // Packets start where sync bytes repeat every 188 bytes; a segment that
    // doesn't start on one is searched for the first such place.
    let sync = |from: usize| {
        (from..data.len()).find(|at| data[*at] == 0x47 && (1..3).all(|n| data.get(at + n * PACKET).is_none_or(|b| *b == 0x47))).unwrap_or(data.len())
    };
    let mut at = sync(0);
    while at + PACKET <= data.len() {
        let packet = &data[at..at + PACKET];
        at += PACKET;
        if packet[0] != 0x47 {
            at = sync(at - PACKET + 1);
            continue;
        }
        let start = packet[1] & 0x40 != 0;
        let pid = ((packet[1] as u16 & 0x1f) << 8) | packet[2] as u16;
        let adaptation = (packet[3] >> 4) & 3;
        let mut offset = 4;
        if adaptation & 2 != 0 {
            offset += 1 + packet[4] as usize;
        }
        if adaptation & 1 == 0 || offset >= PACKET {
            continue;
        }
        let payload = &packet[offset..];
        if pid == 0 || Some(pid) == program_map {
            // A table: skip the pointer, read the section.
            if !start || payload.is_empty() {
                continue;
            }
            let section = payload.get(1 + payload[0] as usize..).unwrap_or(&[]);
            if section.len() < 12 {
                continue;
            }
            let length = (((section[1] as usize & 0x0f) << 8) | section[2] as usize).min(section.len().saturating_sub(3));
            let end = (3 + length).saturating_sub(4);
            if pid == 0 {
                // Program association: where the program's map is.
                let mut entry = 8;
                while entry + 4 <= end {
                    let number = ((section[entry] as u16) << 8) | section[entry + 1] as u16;
                    if number != 0 {
                        program_map = Some(((section[entry + 2] as u16 & 0x1f) << 8) | section[entry + 3] as u16);
                        break;
                    }
                    entry += 4;
                }
            } else {
                let info = ((section[10] as usize & 0x0f) << 8) | section[11] as usize;
                let mut entry = 12 + info;
                while entry + 5 <= end {
                    let stream_type = section[entry];
                    let stream_pid = ((section[entry + 1] as u16 & 0x1f) << 8) | section[entry + 2] as u16;
                    let extra = ((section[entry + 3] as usize & 0x0f) << 8) | section[entry + 4] as usize;
                    match stream_type {
                        0x1b => {
                            kinds.insert(stream_pid, Kind::Video);
                        }
                        0x0f => {
                            kinds.insert(stream_pid, Kind::Audio);
                        }
                        _ => {}
                    }
                    entry += 5 + extra;
                }
            }
            continue;
        }
        let Some(kind) = kinds.get(&pid).copied() else { continue };
        let pes = pending.entry(pid).or_default();
        if start {
            if !pes.data.is_empty() {
                emit(kind, &pes.data, &mut samples);
            }
            pes.data.clear();
        }
        if start || !pes.data.is_empty() {
            pes.data.extend_from_slice(payload);
        }
    }
    for (pid, pes) in pending {
        if let (Some(kind), false) = (kinds.get(&pid).copied(), pes.data.is_empty()) {
            emit(kind, &pes.data, &mut samples);
        }
    }
    // Timestamps are 33 bits of 90 kHz and wrap every 26.5 hours: a segment
    // that straddles the wrap continues past it rather than jumping back.
    const WRAP: f64 = 8_589_934_592.0 / 90_000.0;
    let highest = samples.iter().map(|s| s.dts).fold(f64::MIN, f64::max);
    if samples.iter().any(|s| highest - s.dts > WRAP / 2.0) {
        for sample in &mut samples {
            if highest - sample.dts > WRAP / 2.0 {
                sample.dts += WRAP;
                sample.pts += WRAP;
            }
        }
    }
    samples.sort_by(|a, b| a.dts.total_cmp(&b.dts));
    // A picture lasts until the next one is due.
    let video: Vec<usize> = samples.iter().enumerate().filter(|(_, s)| s.video).map(|(i, _)| i).collect();
    let mut last = 1.0 / 60.0;
    for pair in video.windows(2) {
        let duration = samples[pair[1]].dts - samples[pair[0]].dts;
        if duration > 0.0 && duration < 1.0 {
            last = duration;
        }
        samples[pair[0]].duration = last;
    }
    if let Some(index) = video.last() {
        samples[*index].duration = last;
    }
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_yields_ordered_samples() {
        let samples = parse_segment(include_bytes!("../../testdata/live-ts1.ts"));
        let video: Vec<&Sample> = samples.iter().filter(|s| s.video).collect();
        let audio: Vec<&Sample> = samples.iter().filter(|s| !s.video).collect();
        assert!((115..=125).contains(&video.len()), "video frames: {}", video.len());
        assert!((90..=98).contains(&audio.len()), "audio frames: {}", audio.len());
        assert!(video[0].keyframe, "a segment starts on a keyframe");
        assert!(video[0].data.starts_with(&[0, 0, 0, 1]) || video[0].data.starts_with(&[0, 0, 1]));
        assert!(audio.iter().all(|s| s.data[0] == 0xff && s.data[1] & 0xf0 == 0xf0));
        assert!(samples.windows(2).all(|w| w[0].dts <= w[1].dts));
        let span = video.last().unwrap().dts + video.last().unwrap().duration - video[0].dts;
        assert!((1.95..2.05).contains(&span), "span {span}");
        assert!(video.iter().all(|s| s.duration > 0.01 && s.duration < 0.04));
        // The next segment continues the same timeline.
        let next = parse_segment(include_bytes!("../../testdata/live-ts2.ts"));
        let gap = next.iter().find(|s| s.video).unwrap().dts - video.last().unwrap().dts;
        assert!((0.01..0.03).contains(&gap), "gap {gap}");
    }

    #[test]
    fn truncated_and_misaligned_input_is_survived() {
        let whole = include_bytes!("../../testdata/live-ts1.ts");
        for cut in [0, 1, 187, 188, 1000, whole.len() / 2] {
            let _ = parse_segment(&whole[..cut]);
        }
        // Junk in front (with a stray sync byte in it) is skipped.
        let mut shifted = vec![0x00, 0x47, 0x12, 0x34, 0x56];
        shifted.extend_from_slice(whole);
        assert!(parse_segment(&shifted).iter().filter(|s| s.video).count() > 100);
    }

    #[test]
    fn timestamps_continue_across_the_33_bit_wrap() {
        // Rewrite the segment's timestamps to sit just before the wrap.
        let mut data = include_bytes!("../../testdata/live-ts1.ts").to_vec();
        // The wrap falls one second into the segment.
        let first = parse_segment(&data).iter().map(|s| s.dts).fold(f64::MAX, f64::min);
        let shift = (1u64 << 33) - 90_000 - (first * 90_000.0).round() as u64;
        let mut at = 0;
        while at + PACKET <= data.len() {
            let packet = &mut data[at..at + PACKET];
            at += PACKET;
            if packet[1] & 0x40 == 0 || packet[3] & 0x10 == 0 {
                continue;
            }
            let offset = 4 + if packet[3] & 0x20 != 0 { 1 + packet[4] as usize } else { 0 };
            if offset + 19 > PACKET || packet[offset..offset + 3] != [0, 0, 1] {
                continue;
            }
            let flags = packet[offset + 7];
            for (present, field) in [(flags & 0x80 != 0, offset + 9), (flags & 0x40 != 0, offset + 14)] {
                if !present {
                    continue;
                }
                let b = &packet[field..field + 5];
                let value = ((b[0] as u64 >> 1) & 7) << 30 | (b[1] as u64) << 22 | ((b[2] as u64 >> 1) & 0x7f) << 15 | (b[3] as u64) << 7 | (b[4] as u64 >> 1);
                let moved = (value + shift) & ((1 << 33) - 1);
                let marker = packet[field] & 0xf1;
                packet[field] = marker | (((moved >> 30) & 7) << 1) as u8;
                packet[field + 1] = (moved >> 22) as u8;
                packet[field + 2] = ((((moved >> 15) & 0x7f) << 1) | 1) as u8;
                packet[field + 3] = (moved >> 7) as u8;
                packet[field + 4] = (((moved & 0x7f) << 1) | 1) as u8;
            }
        }
        let samples = parse_segment(&data);
        let video: Vec<&Sample> = samples.iter().filter(|s| s.video).collect();
        assert!(video[0].dts > 95_000.0, "starts just before the wrap: {}", video[0].dts);
        assert!(video.windows(2).all(|w| w[1].dts - w[0].dts < 0.1), "no jump back at the wrap");
        let span = video.last().unwrap().dts - video[0].dts;
        assert!((1.9..2.0).contains(&span), "span {span}");
    }

    /// `cargo test dump_ts -- --ignored`: the streams, to /tmp for ffprobe.
    #[test]
    #[ignore]
    fn dump_ts() {
        let (mut video, mut audio) = (Vec::new(), Vec::new());
        for segment in [&include_bytes!("../../testdata/live-ts1.ts")[..], &include_bytes!("../../testdata/live-ts2.ts")[..]] {
            for sample in parse_segment(segment) {
                if sample.video { video.extend(sample.data) } else { audio.extend(sample.data) }
            }
        }
        std::fs::write("/tmp/twx/ts.h264", video).unwrap();
        std::fs::write("/tmp/twx/ts.aac", audio).unwrap();
    }
}
