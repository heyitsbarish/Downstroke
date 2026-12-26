use crate::model::{
    track_fx, AtrRatio, BarLine, InstrumentKind, Metadata, Song, Track, TrackEffectChange,
    TrackSpace, GM_INSTRUMENTS, MUTED_STRING, OPEN_STRING_TO_MIDI_NOTE,
    OPEN_STRING_TO_MIDI_NOTE_LE6A, STOPPED_STRING,
};
use crate::delay::{DelayFx, Repeat};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{Read, Write};

const HAS_ALTERNATE_TIME_REGIONS_MASK: u8 = 0b0001_0000;
const DOUBLE_BAR_MASK_GE70: u8 = 0b0000_0001;
const OPEN_REPEAT_MASK_GE70: u8 = 0b0000_0010;
const CLOSE_REPEAT_MASK_GE70: u8 = 0b0000_0100;

const BAR_SINGLE_LE6F: u8 = 1;
const BAR_CLOSE_LE6F: u8 = 2;
const BAR_OPEN_LE6F: u8 = 3;
const BAR_DOUBLE_LE6F: u8 = 4;

const TBT_TICKS_PER_BEAT: i128 = 192;
const TBT_TICKS_PER_SPACE: i128 = 48;
const MICROS_PER_MINUTE: i128 = 60_000_000;

pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
    label: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8], label: &'a str) -> Self {
        Self { buf, pos: 0, label }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, count: usize) -> Result<&'a [u8], String> {
        let rem = self.remaining();
        if rem < count {
            return Err(format!(
                "Unexpected end of .tbt [{}] at {} (needed {}, {} left)",
                self.label, self.pos, count, rem
            ));
        }
        let start = self.pos;
        self.pos += count;
        Ok(&self.buf[start..self.pos])
    }

    fn read_u16_le(&mut self) -> Result<u16, String> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32_le(&mut self) -> Result<u32, String> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_pascal1(&mut self) -> Result<String, String> {
        let len = self.read_bytes(1)?[0] as usize;
        let raw = self.read_bytes(len)?;
        Ok(decode_ascii(raw))
    }

    fn read_pascal2(&mut self) -> Result<String, String> {
        let len = self.read_u16_le()? as usize;
        let raw = self.read_bytes(len)?;
        Ok(decode_ascii(raw))
    }
}

fn decode_ascii(raw: &[u8]) -> String {
    let trimmed = raw
        .iter()
        .rposition(|&b| b != 0)
        .map_or(&raw[..0], |end| &raw[..=end]);
    trimmed.iter().map(|&b| b as char).collect()
}

fn encode_ascii(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| if (c as u32) <= 255 { c as u8 } else { b'?' })
        .collect()
}

fn write_pascal2(out: &mut Vec<u8>, s: &str) {
    let bytes = encode_ascii(s);
    let len = bytes.len().min(u16::MAX as usize) as u16;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&bytes[..len as usize]);
}

fn inflate_zlib(slice: &[u8], section: &str) -> Result<Vec<u8>, String> {
    const MAX_TBT_INFLATE_BYTES: usize = 64 * 1024 * 1024;
    let decoder = ZlibDecoder::new(slice);
    let mut out = Vec::new();
    decoder
        .take((MAX_TBT_INFLATE_BYTES + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|e| format!("Failed to decompress .tbt {section} zlib stream: {e}"))?;
    if out.len() > MAX_TBT_INFLATE_BYTES {
        return Err(format!(
            ".tbt {section} decompressed size exceeds {MAX_TBT_INFLATE_BYTES} bytes safety limit"
        ));
    }
    Ok(out)
}

fn deflate_zlib(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(data)
        .map_err(|e| format!("Failed to compress .tbt stream: {e}"))?;
    encoder
        .finish()
        .map_err(|e| format!("Failed to finish .tbt zlib stream: {e}"))
}

fn read_delta_list_expanded(
    r: &mut Cursor<'_>,
    target_units: usize,
    default_val: u8,
) -> Result<Vec<u8>, String> {
    const MAX_DELTA_UNITS: usize = 10_000_000;
    if target_units == 0 {
        return Ok(Vec::new());
    }
    if target_units > MAX_DELTA_UNITS {
        return Err(format!(
            ".tbt DeltaList target_units {target_units} exceeds safety limit ({MAX_DELTA_UNITS})"
        ));
    }
    let mut acc = Vec::new();
    let mut unit_count = 0usize;
    let mut scan_pos = 0usize;

    while unit_count < target_units && r.remaining() >= 2 {
        let pair_count = r.read_u16_le()? as usize;
        let chunk = r.read_bytes(pair_count.saturating_mul(2))?;
        acc.extend_from_slice(chunk);

        while scan_pos < acc.len() {
            if acc[scan_pos] != 0 {
                if scan_pos + 2 > acc.len() {
                    break;
                }
                unit_count = unit_count.saturating_add(acc[scan_pos] as usize);
                scan_pos += 2;
            } else {
                if scan_pos + 4 > acc.len() {
                    break;
                }
                let inc = u16::from_le_bytes([acc[scan_pos + 1], acc[scan_pos + 2]]) as usize;
                unit_count = unit_count.saturating_add(inc);
                scan_pos += 4;
            }
        }
    }

    let mut out = vec![default_val; target_units];
    let mut unit = 0usize;
    let mut i = 0usize;
    while i < acc.len() {
        let (inc, payload) = if acc[i] != 0 {
            if i + 2 > acc.len() {
                break;
            }
            let inc = acc[i] as usize;
            let val = acc[i + 1];
            i += 2;
            (inc, val)
        } else {
            if i + 4 > acc.len() {
                break;
            }
            let inc = u16::from_le_bytes([acc[i + 1], acc[i + 2]]) as usize;
            let val = acc[i + 3];
            i += 4;
            (inc, val)
        };
        if inc > 0 && unit < target_units {
            let end = unit.saturating_add(inc).min(target_units);
            out[unit..end].fill(payload);
        }
        unit = unit.saturating_add(inc);
    }
    Ok(out)
}

fn write_delta_list(out: &mut Vec<u8>, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    let mut chunk_bytes: Vec<u8> = Vec::new();
    let mut pair_count: u16 = 0;

    let flush = |out: &mut Vec<u8>, chunk: &mut Vec<u8>, pairs: &mut u16| {
        if *pairs == 0 {
            return;
        }
        out.extend_from_slice(&pairs.to_le_bytes());
        out.extend_from_slice(chunk);
        chunk.clear();
        *pairs = 0;
    };

    let mut idx = 0usize;
    while idx < data.len() {
        let val = data[idx];
        let mut run = 1usize;
        while idx + run < data.len() && data[idx + run] == val && run < 65535 {
            run += 1;
        }
        if run <= 255 {
            if pair_count + 1 > 30000 {
                flush(out, &mut chunk_bytes, &mut pair_count);
            }
            chunk_bytes.push(run as u8);
            chunk_bytes.push(val);
            pair_count += 1;
        } else {
            if pair_count + 2 > 30000 {
                flush(out, &mut chunk_bytes, &mut pair_count);
            }
            let run16 = (run as u16).to_le_bytes();
            chunk_bytes.push(0x00);
            chunk_bytes.push(run16[0]);
            chunk_bytes.push(run16[1]);
            chunk_bytes.push(val);
            pair_count += 2;
        }
        idx += run;
    }
    flush(out, &mut chunk_bytes, &mut pair_count);
}

fn infer_instrument_kind(
    string_count: u8,
    is_drum: bool,
    clean_program: u8,
    tuning: &[i8; 8],
) -> InstrumentKind {
    if is_drum {
        return InstrumentKind::Drums6;
    }
    match string_count {
        4 => InstrumentKind::Bass4,
        5 => {
            if clean_program == 105 || tuning[0] == 10 {
                InstrumentKind::Banjo5
            } else {
                InstrumentKind::Bass5
            }
        }
        7 => InstrumentKind::Guitar7,
        8 => InstrumentKind::Guitar8,
        _ => InstrumentKind::Guitar6,
    }
}

pub fn parse_tbt_file(data: &[u8]) -> Result<Song, String> {
    if data.len() < 64 {
        return Err(format!("Invalid .tbt file: expected >= 64 bytes, got {}", data.len()));
    }
    if &data[0..3] != b"TBT" {
        return Err("Invalid .tbt file: missing 'TBT' magic header".to_string());
    }

    let ver = data[0x03];
    let tempo1 = data[0x04];
    let track_count = data[0x05] as usize;
    let feature_bitfield = data[0x0B];
    let bar_count_hdr = u16::from_le_bytes([data[0x28], data[0x29]]) as usize;
    let space_count_hdr = u16::from_le_bytes([data[0x2A], data[0x2B]]) as usize;
    let tempo2 = u16::from_le_bytes([data[0x2E], data[0x2F]]);
    let compressed_meta_len = u32::from_le_bytes([data[0x30], data[0x31], data[0x32], data[0x33]]) as usize;
    let crc32_body = u32::from_le_bytes([data[0x34], data[0x35], data[0x36], data[0x37]]);
    let total_byte_count = u32::from_le_bytes([data[0x38], data[0x39], data[0x3A], data[0x3B]]) as usize;
    let crc32_hdr = u32::from_le_bytes([data[0x3C], data[0x3D], data[0x3E], data[0x3F]]);

    let file_slice = if ver >= 0x68 && total_byte_count >= 64 && total_byte_count <= data.len() {
        &data[..total_byte_count]
    } else {
        data
    };

    if ver >= 0x68 {
        let actual_hdr_crc = crc32_ieee(&file_slice[..60]);
        if actual_hdr_crc != crc32_hdr {
            return Err(format!(
                "Corrupted .tbt header CRC-32 (expected 0x{crc32_hdr:08X}, got 0x{actual_hdr_crc:08X})"
            ));
        }
        let actual_body_crc = crc32_ieee(&file_slice[64..]);
        if actual_body_crc != crc32_body {
            return Err(format!(
                "Corrupted .tbt payload CRC-32 (expected 0x{crc32_body:08X}, got 0x{actual_body_crc:08X})"
            ));
        }
    }

    let (meta_buf_owned, body_offset) = if ver >= 0x6e {
        let meta_end = 64usize
            .checked_add(compressed_meta_len)
            .ok_or("Overflow computing metadata end")?;
        if meta_end > file_slice.len() {
            return Err("Invalid compressed metadata length".to_string());
        }
        (inflate_zlib(&file_slice[64..meta_end], "metadata")?, meta_end)
    } else {
        (file_slice[64..].to_vec(), 64usize)
    };

    let mut mr = Cursor::new(&meta_buf_owned, "metadata");

    const MAX_TBT_SPACES: usize = 500_000;

    let space_counts: Vec<usize> = if ver >= 0x70 {
        let raw = mr.read_bytes(4 * track_count)?;
        let mut counts = Vec::with_capacity(track_count);
        for i in 0..track_count {
            let sc = u32::from_le_bytes([
                raw[i * 4],
                raw[i * 4 + 1],
                raw[i * 4 + 2],
                raw[i * 4 + 3],
            ]) as usize;
            if sc > MAX_TBT_SPACES {
                return Err(format!(
                    ".tbt track {i} space_count {sc} exceeds safety limit ({MAX_TBT_SPACES})"
                ));
            }
            counts.push(sc);
        }
        counts
    } else if ver == 0x6f {
        vec![space_count_hdr; track_count]
    } else {
        vec![4000usize; track_count]
    };

    let string_count_blk = mr.read_bytes(track_count)?.to_vec();
    let clean_guitar_blk = mr.read_bytes(track_count)?.to_vec();
    let muted_guitar_blk = mr.read_bytes(track_count)?.to_vec();
    let volume_blk = mr.read_bytes(track_count)?.to_vec();

    let (mod_blk, pb_blk) = if ver >= 0x71 {
        let m = mr.read_bytes(track_count)?.to_vec();
        let pb_raw = mr.read_bytes(2 * track_count)?;
        let pb: Vec<i16> = (0..track_count)
            .map(|i| i16::from_le_bytes([pb_raw[i * 2], pb_raw[i * 2 + 1]]))
            .collect();
        (m, pb)
    } else {
        (vec![0u8; track_count], vec![0i16; track_count])
    };

    let (transpose_blk, midi_bank_blk, reverb_blk, chorus_blk) = if ver >= 0x6e {
        (
            mr.read_bytes(track_count)?.to_vec(),
            mr.read_bytes(track_count)?.to_vec(),
            mr.read_bytes(track_count)?.to_vec(),
            mr.read_bytes(track_count)?.to_vec(),
        )
    } else {
        (
            vec![0u8; track_count],
            vec![0u8; track_count],
            vec![0u8; track_count],
            vec![0u8; track_count],
        )
    };

    let (pan_blk, highest_note_blk) = if ver >= 0x6b {
        (
            mr.read_bytes(track_count)?.to_vec(),
            mr.read_bytes(track_count)?.to_vec(),
        )
    } else {
        (vec![0x40u8; track_count], vec![24u8; track_count])
    };

    let (disp_midi_blk, midi_chan_blk) = if ver >= 0x6a {
        (
            mr.read_bytes(track_count)?.to_vec(),
            mr.read_bytes(track_count)?.to_vec(),
        )
    } else {
        (vec![0u8; track_count], vec![0xFFu8; track_count])
    };

    let top_line_blk = mr.read_bytes(track_count)?.to_vec();
    let bottom_line_blk = mr.read_bytes(track_count)?.to_vec();

    let tuning_slots = if ver >= 0x6b { 8usize } else { 6usize };
    let tuning_raw = mr.read_bytes(tuning_slots * track_count)?;
    let drum_blk = mr.read_bytes(track_count)?.to_vec();

    let metadata = if ver >= 0x6e {
        Metadata {
            title: mr.read_pascal2().unwrap_or_default(),
            artist: mr.read_pascal2().unwrap_or_default(),
            album: mr.read_pascal2().unwrap_or_default(),
            transcribed_by: mr.read_pascal2().unwrap_or_default(),
            comment: mr.read_pascal2().unwrap_or_default(),
            ext_meta: Default::default(),
        }
    } else {
        Metadata {
            title: mr.read_pascal1().unwrap_or_default(),
            artist: mr.read_pascal1().unwrap_or_default(),
            album: String::new(),
            transcribed_by: String::new(),
            comment: mr.read_pascal1().unwrap_or_default(),
            ext_meta: Default::default(),
        }
    };

    let actual_body_offset = if ver < 0x6e {
        body_offset + mr.pos
    } else {
        body_offset
    };

    let body_bytes = if ver >= 0x6e {
        inflate_zlib(&file_slice[actual_body_offset..], "body")?
    } else {
        file_slice[actual_body_offset..].to_vec()
    };

    let mut br = Cursor::new(&body_bytes, "body");

    // 1. Bar lines
    let mut bar_lines: BTreeMap<usize, BarLine> = BTreeMap::new();
    let plain_space_count: usize;
    if ver >= 0x70 {
        let bar_bytes = br.read_bytes(bar_count_hdr.saturating_mul(6))?;
        let mut sp = 0usize;
        for rec in bar_bytes.chunks_exact(6) {
            let inc = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]) as usize;
            let c = rec[4];
            let v = rec[5];
            {
                let start_entry = bar_lines.entry(sp).or_default();
                if (c & DOUBLE_BAR_MASK_GE70) != 0 {
                    start_entry.is_double_bar = true;
                }
                if (c & OPEN_REPEAT_MASK_GE70) != 0 {
                    start_entry.is_open_repeat = true;
                }
            }
            let end_sp = sp.saturating_add(inc);
            let end_entry = bar_lines.entry(end_sp).or_default();
            if (c & CLOSE_REPEAT_MASK_GE70) != 0 {
                end_entry.is_close_repeat = true;
                end_entry.repeat_count = v.max(1);
            }
            sp = end_sp;
        }
        plain_space_count = sp;
        if plain_space_count > 0 {
            bar_lines.entry(plain_space_count).or_default();
        }
    } else {
        let target_sq = if ver == 0x6f { space_count_hdr } else { 4000 };
        let expanded = read_delta_list_expanded(&mut br, target_sq, 0)?;
        bar_lines.insert(0, BarLine::default());
        for (sp, &b) in expanded.iter().enumerate() {
            if b == 0 {
                continue;
            }
            let change = b & 0x0F;
            let reps = ((b & 0xF0) >> 4).max(1);
            match change {
                BAR_SINGLE_LE6F => {
                    bar_lines.entry(sp + 1).or_default();
                }
                BAR_DOUBLE_LE6F => {
                    bar_lines.entry(sp + 1).or_default().is_double_bar = true;
                }
                BAR_OPEN_LE6F => {
                    bar_lines.entry(sp).or_default().is_open_repeat = true;
                }
                BAR_CLOSE_LE6F => {
                    let entry = bar_lines.entry(sp + 1).or_default();
                    entry.is_close_repeat = true;
                    entry.repeat_count = reps;
                }
                _ => {}
            }
        }
        plain_space_count = target_sq;
    }

    // 2. Notes
    let strings_per_track = if ver >= 0x6b { 8usize } else { 6usize };
    let slots_per_space = strings_per_track * 2 + 4;
    let mut raw_track_streams = Vec::with_capacity(track_count);
    for &sp_count in &space_counts {
        raw_track_streams.push(read_delta_list_expanded(
            &mut br,
            sp_count.saturating_mul(slots_per_space),
            0,
        )?);
    }

    // 3. Alternate Time Regions
    let has_atr = ver >= 0x70 && (feature_bitfield & HAS_ALTERNATE_TIME_REGIONS_MASK) != 0;
    let mut raw_atr_streams: Vec<Option<Vec<u8>>> = Vec::with_capacity(track_count);
    if has_atr {
        for &sp_count in &space_counts {
            raw_atr_streams.push(Some(read_delta_list_expanded(
                &mut br,
                sp_count.saturating_mul(2),
                1,
            )?));
        }
    } else {
        raw_atr_streams.resize(track_count, None);
    }

    // 4. Track Effect Changes
    let mut track_effects_list: Vec<BTreeMap<usize, Vec<TrackEffectChange>>> =
        Vec::with_capacity(track_count);
    if ver >= 0x71 {
        for _ in 0..track_count {
            let mut map: BTreeMap<usize, Vec<TrackEffectChange>> = BTreeMap::new();
            if br.remaining() >= 4 {
                let chunk_len = br.read_u32_le()? as usize;
                let chunk_bytes = br.read_bytes(chunk_len)?;
                let mut cur_sp = 0usize;
                for rec in chunk_bytes.chunks_exact(8) {
                    let inc = u16::from_le_bytes([rec[0], rec[1]]) as usize;
                    let effect_id = u16::from_le_bytes([rec[2], rec[3]]);
                    let value = u16::from_le_bytes([rec[6], rec[7]]);
                    cur_sp = cur_sp.saturating_add(inc);
                    map.entry(cur_sp)
                        .or_default()
                        .push(TrackEffectChange { id: effect_id, value });
                }
            }
            track_effects_list.push(map);
        }
    } else {
        track_effects_list.resize_with(track_count, BTreeMap::new);
    }

    // Assemble Tracks
    let mut tracks = Vec::with_capacity(track_count);
    for i in 0..track_count {
        let cg = clean_guitar_blk[i];
        let clean_program = cg & 0x7F;
        let is_drum = drum_blk[i] != 0;
        let string_count = string_count_blk[i].clamp(1, 8);
        let sp_count = space_counts[i];
        let vsq = &raw_track_streams[i];
        let atr_opt = &raw_atr_streams[i];
        let mut fx_map = track_effects_list[i].clone();

        let mut tuning = [0i8; 8];
        for s in 0..tuning_slots {
            tuning[s] = tuning_raw[i * tuning_slots + s] as i8;
        }

        let mut spaces = Vec::with_capacity(sp_count);
        for sp in 0..sp_count {
            let base = sp * slots_per_space;
            let mut notes = [0u8; 8];
            let mut effects = [0u8; 8];

            for s in 0..strings_per_track {
                let logical = if ver >= 0x6b { s } else { strings_per_track - 1 - s };
                notes[logical] = vsq.get(base + s).copied().unwrap_or(0);
                effects[logical] = vsq.get(base + strings_per_track + s).copied().unwrap_or(0);
            }

            if ver <= 0x70 {
                let fx = vsq.get(base + slots_per_space - 4).copied().unwrap_or(0);
                let fx_val = vsq.get(base + slots_per_space - 1).copied().unwrap_or(0) as u16;
                let mapped = match fx {
                    b'D' => Some((track_fx::STROKE_DOWN, 0)),
                    b'U' => Some((track_fx::STROKE_UP, 0)),
                    b'T' => Some((track_fx::TEMPO, fx_val)),
                    b't' => Some((track_fx::TEMPO, fx_val + 250)),
                    b'I' => Some((track_fx::INSTRUMENT, fx_val)),
                    b'V' => Some((track_fx::VOLUME, fx_val)),
                    b'P' => Some((track_fx::PAN, fx_val)),
                    b'C' => Some((track_fx::CHORUS, fx_val)),
                    b'R' => Some((track_fx::REVERB, fx_val)),
                    _ => None,
                };
                if let Some((id, value)) = mapped {
                    fx_map.entry(sp).or_default().push(TrackEffectChange { id, value });
                }
            }

            let top_b = vsq.get(base + slots_per_space - 3).copied().unwrap_or(0);
            let bot_b = vsq.get(base + slots_per_space - 2).copied().unwrap_or(0);

            let atr = atr_opt.as_ref().and_then(|arr| {
                let den = arr.get(sp * 2).copied().unwrap_or(1).max(1);
                let num = arr.get(sp * 2 + 1).copied().unwrap_or(1).max(1);
                if den == 1 && num == 1 {
                    None
                } else {
                    Some(AtrRatio { den, num })
                }
            });

            spaces.push(TrackSpace {
                notes,
                effects,
                top_text: if (32..=126).contains(&top_b) { Some(top_b) } else { None },
                bottom_text: if (32..=126).contains(&bot_b) { Some(bot_b) } else { None },
                atr,
            });
        }

        if spaces.is_empty() {
            spaces.push(TrackSpace::default());
        }

        tracks.push(Track {
            uid: (i as u64) + 1,
            string_count,
            instrument_kind: infer_instrument_kind(string_count, is_drum, clean_program, &tuning),
            dont_let_ring: (cg & 0x80) != 0,
            clean_program,
            muted_program: muted_guitar_blk[i] & 0x7F,
            volume: volume_blk[i],
            modulation: mod_blk[i],
            pitch_bend: pb_blk[i],
            transpose_half_steps: transpose_blk[i] as i8,
            midi_bank: midi_bank_blk[i],
            reverb: reverb_blk[i],
            chorus: chorus_blk[i],
            pan: pan_blk[i],
            highest_note: highest_note_blk[i].max(1),
            display_midi_notes: disp_midi_blk[i] != 0,
            midi_channel_cfg: midi_chan_blk[i] as i8,
            show_top_line_text: top_line_blk[i] != 0,
            show_bottom_line_text: bottom_line_blk[i] != 0,
            tuning,
            is_drum,
            spaces,
            track_effects: fx_map,
            ui_muted: false,
            ui_solo: false,
            ui_hide_text: false,
            ui_collapsed: false,
            ext_title: None,
            ext_subtitle: None,
            ext_color: None,
            capo: None,
            initial_cc7: None,
            initial_cc11: None,
            ext_cc7: BTreeMap::new(),
            ext_cc11: BTreeMap::new(),
            ext_delay: BTreeMap::new(),
            ext_titles: BTreeMap::new(),
            ext_colors: BTreeMap::new(),
            ext_unknown: serde_json::Map::new(),
        });
    }

    let initial_tempo = if ver >= 0x6e {
        if tempo2 > 0 { tempo2 } else { 120 }
    } else if tempo1 > 0 {
        tempo1 as u16
    } else {
        120
    };

    let mut song = Song {
        version_number: ver,
        initial_tempo,
        metadata,
        bar_lines,
        plain_space_count,
        tracks,
        sections: Vec::new(),
        ext_integrity_status: crate::rbt_ext::IntegrityStatus::None,
        ext_warnings: Vec::new(),
        ext_schema_version: crate::rbt_ext::SCHEMA_VERSION,
        ext_unknown_top: serde_json::Map::new(),
    };

    let ext = crate::rbt_ext::extract(&song.metadata.comment);
    crate::rbt_ext::apply_to_song(&mut song, ext);

    Ok(song)
}

/// Serializes `Song` into a compliant TabIt v0x72 `.tbt` binary file.
pub fn write_tbt_file(song: &Song) -> Result<Vec<u8>, String> {
    let version_number = 0x72u8;
    let track_count = song.tracks.len().min(255);
    let has_any_atr = song
        .tracks
        .iter()
        .any(|t| t.spaces.iter().any(|sp| sp.atr.is_some_and(|a| !a.is_normal())));
    let feature_bitfield = 0b0000_1011 | if has_any_atr { HAS_ALTERNATE_TIME_REGIONS_MASK } else { 0 };

    let mut bar_positions: BTreeSet<usize> = BTreeSet::new();
    bar_positions.insert(0);
    for (&k, &bl) in &song.bar_lines {
        if k < song.plain_space_count
            || (k == song.plain_space_count && (bl.is_double_bar || bl.is_open_repeat))
        {
            bar_positions.insert(k);
        }
    }
    let sorted_bars: Vec<usize> = bar_positions.into_iter().collect();
    let bar_count = sorted_bars.len() as u16;

    // 1. Metadata
    let mut meta = Vec::new();
    for tr in song.tracks.iter().take(track_count) {
        meta.extend_from_slice(&(tr.spaces.len() as u32).to_le_bytes());
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.string_count);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push((if tr.dont_let_ring { 0x80 } else { 0 }) | (tr.clean_program & 0x7F));
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.muted_program & 0x7F);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.volume & 0x7F);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.modulation & 0x7F);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.extend_from_slice(&tr.pitch_bend.to_le_bytes());
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.transpose_half_steps as u8);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.midi_bank & 0x7F);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.reverb & 0x7F);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.chorus & 0x7F);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.pan & 0x7F);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.highest_note);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(if tr.display_midi_notes { 1 } else { 0 });
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(tr.midi_channel_cfg as u8);
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(if tr.show_top_line_text { 1 } else { 0 });
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(if tr.show_bottom_line_text { 1 } else { 0 });
    }
    for tr in song.tracks.iter().take(track_count) {
        for &off in &tr.tuning {
            meta.push(off as u8);
        }
    }
    for tr in song.tracks.iter().take(track_count) {
        meta.push(if tr.is_drum { 1 } else { 0 });
    }

    let encoded_comment = crate::rbt_ext::encode_comment_for_save(song)?;
    write_pascal2(&mut meta, &song.metadata.title);
    write_pascal2(&mut meta, &song.metadata.artist);
    write_pascal2(&mut meta, &song.metadata.album);
    write_pascal2(&mut meta, &song.metadata.transcribed_by);
    write_pascal2(&mut meta, &encoded_comment);

    let compressed_meta = deflate_zlib(&meta)?;

    // 2. Body
    let mut body = Vec::new();
    for idx in 0..sorted_bars.len() {
        let pos = sorted_bars[idx];
        let next_pos = sorted_bars
            .get(idx + 1)
            .copied()
            .unwrap_or(song.plain_space_count);
        let inc = (next_pos.saturating_sub(pos)) as u32;
        let start_bl = song.bar_lines.get(&pos).copied().unwrap_or_default();
        let end_bl = song.bar_lines.get(&next_pos).copied().unwrap_or_default();
        let mut c = 0u8;
        let mut v = 0u8;
        if start_bl.is_double_bar {
            c |= DOUBLE_BAR_MASK_GE70;
        }
        if start_bl.is_open_repeat {
            c |= OPEN_REPEAT_MASK_GE70;
        }
        if next_pos > pos && end_bl.is_close_repeat {
            c |= CLOSE_REPEAT_MASK_GE70;
            v = end_bl.repeat_count.max(1);
        }
        body.extend_from_slice(&inc.to_le_bytes());
        body.push(c);
        body.push(v);
    }

    for tr in song.tracks.iter().take(track_count) {
        let mut flat = vec![0u8; tr.spaces.len() * 20];
        for (sp_idx, sp) in tr.spaces.iter().enumerate() {
            let base = sp_idx * 20;
            flat[base..base + 8].copy_from_slice(&sp.notes);
            flat[base + 8..base + 16].copy_from_slice(&sp.effects);
            flat[base + 17] = sp.top_text.unwrap_or(0);
            flat[base + 18] = sp.bottom_text.unwrap_or(0);
        }
        write_delta_list(&mut body, &flat);
    }

    if has_any_atr {
        for tr in song.tracks.iter().take(track_count) {
            let mut flat = vec![1u8; tr.spaces.len() * 2];
            for (sp_idx, sp) in tr.spaces.iter().enumerate() {
                if let Some(atr) = sp.atr {
                    flat[sp_idx * 2] = atr.den.max(1);
                    flat[sp_idx * 2 + 1] = atr.num.max(1);
                }
            }
            write_delta_list(&mut body, &flat);
        }
    }

    for tr in song.tracks.iter().take(track_count) {
        let mut eff_bytes = Vec::new();
        let mut prev_sp = 0usize;
        for (&sp, list) in &tr.track_effects {
            for (k, eff) in list.iter().enumerate() {
                let inc = if k == 0 { sp.saturating_sub(prev_sp) } else { 0 };
                prev_sp = sp;
                eff_bytes.extend_from_slice(&(inc as u16).to_le_bytes());
                eff_bytes.extend_from_slice(&eff.id.to_le_bytes());
                eff_bytes.extend_from_slice(&0x0002u16.to_le_bytes());
                eff_bytes.extend_from_slice(&eff.value.to_le_bytes());
            }
        }
        body.extend_from_slice(&(eff_bytes.len() as u32).to_le_bytes());
        body.extend_from_slice(&eff_bytes);
    }

    let compressed_body = deflate_zlib(&body)?;
    let total_byte_count = 64 + compressed_meta.len() + compressed_body.len();

    let mut last_non_empty = 0u16;
    for tr in &song.tracks {
        for (sp_idx, sp) in tr.spaces.iter().enumerate().rev() {
            if sp.notes.iter().any(|&n| n != 0) {
                last_non_empty = last_non_empty.max(sp_idx.min(u16::MAX as usize) as u16);
                break;
            }
        }
    }

    let mut out = vec![0u8; total_byte_count];
    out[64..64 + compressed_meta.len()].copy_from_slice(&compressed_meta);
    out[64 + compressed_meta.len()..].copy_from_slice(&compressed_body);

    let crc32_body = crc32_ieee(&out[64..]);
    out[0..3].copy_from_slice(b"TBT");
    out[3] = version_number;
    out[4] = song.initial_tempo.clamp(1, 255) as u8;
    out[5] = track_count as u8;
    out[6] = 3;
    out[7..10].copy_from_slice(b"2.0");
    out[0x0B] = feature_bitfield;
    out[0x28..0x2A].copy_from_slice(&bar_count.to_le_bytes());
    out[0x2A..0x2C].copy_from_slice(&(song.plain_space_count.min(u16::MAX as usize) as u16).to_le_bytes());
    out[0x2C..0x2E].copy_from_slice(&last_non_empty.to_le_bytes());
    out[0x2E..0x30].copy_from_slice(&song.initial_tempo.clamp(30, 500).to_le_bytes());
    out[0x30..0x34].copy_from_slice(&(compressed_meta.len() as u32).to_le_bytes());
    out[0x34..0x38].copy_from_slice(&crc32_body.to_le_bytes());
    out[0x38..0x3C].copy_from_slice(&(total_byte_count as u32).to_le_bytes());
    let crc32_hdr = crc32_ieee(&out[..60]);
    out[0x3C..0x40].copy_from_slice(&crc32_hdr.to_le_bytes());

    Ok(out)
}

fn append_hex_block(out: &mut String, bytes: &[u8], base_offset: usize, max_bytes: usize) {
    let shown = bytes.len().min(max_bytes);
    for row_start in (0..shown).step_by(16) {
        let row_end = (row_start + 16).min(shown);
        let _ = write!(out, "  {:04X}: ", base_offset + row_start);
        for i in 0..16 {
            if row_start + i < row_end {
                let _ = write!(out, "{:02X} ", bytes[row_start + i]);
            } else {
                out.push_str("   ");
            }
            if i == 7 {
                out.push(' ');
            }
        }
        out.push_str(" |");
        for &b in &bytes[row_start..row_end] {
            let ch = if (32..=126).contains(&b) { b as char } else { '.' };
            out.push(ch);
        }
        out.push_str("|\n");
    }
    if bytes.len() > shown {
        let _ = writeln!(out, "  ... ({} more bytes omitted)", bytes.len() - shown);
    }
}

fn inspect_delta_list_for_debug(
    r: &mut Cursor<'_>,
    target_units: usize,
    out: &mut String,
    label: &str,
) {
    let start_pos = r.pos;
    let mut acc = Vec::new();
    let mut unit_count = 0usize;
    let mut scan_pos = 0usize;
    let mut chunk_summaries = Vec::new();

    while unit_count < target_units && r.remaining() >= 2 {
        let pair_count = match r.read_u16_le() {
            Ok(p) => p as usize,
            Err(e) => {
                let _ = writeln!(out, "  {label}: error reading pair_count: {e}");
                return;
            }
        };
        let chunk_byte_len = pair_count.saturating_mul(2);
        let chunk = match r.read_bytes(chunk_byte_len) {
            Ok(c) => c,
            Err(e) => {
                let _ = writeln!(
                    out,
                    "  {label}: error reading chunk (pair_count={pair_count}): {e}"
                );
                return;
            }
        };
        let mut preview = String::new();
        for &b in chunk.iter().take(24) {
            let _ = write!(preview, "{b:02X} ");
        }
        if chunk.len() > 24 {
            preview.push_str("...");
        }
        chunk_summaries.push(format!(
            "pair_count={pair_count} ({chunk_byte_len} bytes) [{preview}]"
        ));
        acc.extend_from_slice(chunk);

        while scan_pos < acc.len() {
            if acc[scan_pos] != 0 {
                if scan_pos + 2 > acc.len() {
                    break;
                }
                unit_count = unit_count.saturating_add(acc[scan_pos] as usize);
                scan_pos += 2;
            } else {
                if scan_pos + 4 > acc.len() {
                    break;
                }
                let inc = u16::from_le_bytes([acc[scan_pos + 1], acc[scan_pos + 2]]) as usize;
                unit_count = unit_count.saturating_add(inc);
                scan_pos += 4;
            }
        }
    }

    let mut non_zero_records = Vec::new();
    let mut unit = 0usize;
    let mut i = 0usize;
    while i < acc.len() {
        if acc[i] != 0 {
            if i + 2 > acc.len() {
                break;
            }
            let inc = acc[i] as usize;
            let val = acc[i + 1];
            i += 2;
            if val != 0 && non_zero_records.len() < 16 {
                non_zero_records.push(format!("@{unit} (+{inc}) = 0x{val:02X}"));
            }
            unit = unit.saturating_add(inc);
        } else {
            if i + 4 > acc.len() {
                break;
            }
            let inc = u16::from_le_bytes([acc[i + 1], acc[i + 2]]) as usize;
            let val = acc[i + 3];
            i += 4;
            if val != 0 && non_zero_records.len() < 16 {
                non_zero_records.push(format!("@{unit} (+{inc}) = 0x{val:02X}"));
            }
            unit = unit.saturating_add(inc);
        }
    }

    let _ = writeln!(
        out,
        "  {label}: body[{}..{}] ({} bytes), target_units={}, decoded_units={}, chunks={}",
        start_pos,
        r.pos,
        r.pos.saturating_sub(start_pos),
        target_units,
        unit_count,
        chunk_summaries.len()
    );
    for (ci, cs) in chunk_summaries.iter().take(6).enumerate() {
        let _ = writeln!(out, "    chunk[{ci}]: {cs}");
    }
    if chunk_summaries.len() > 6 {
        let _ = writeln!(
            out,
            "    ... ({} more chunks)",
            chunk_summaries.len() - 6
        );
    }
    if !non_zero_records.is_empty() {
        let _ = writeln!(
            out,
            "    sample non-zero entries: {}",
            non_zero_records.join(", ")
        );
    }
}

/// Generates a full forensic binary diagnostic report for any `.tbt` buffer (opened or saved).
pub fn dump_tbt_debug_report(data: &[u8], source_label: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "=== RABIT .TBT BINARY DIAGNOSTIC REPORT ===");
    let _ = writeln!(out, "Source: {source_label}");
    let _ = writeln!(out, "File Size: {} bytes", data.len());
    out.push('\n');

    if data.len() < 64 {
        let _ = writeln!(out, "ERROR: File shorter than 64-byte header ({} bytes)", data.len());
        append_hex_block(&mut out, data, 0, data.len());
        return out;
    }

    let _ = writeln!(out, "--- RAW HEADER (0x00..0x3F) ---");
    append_hex_block(&mut out, &data[..64], 0, 64);

    let ver = data[0x03];
    let tempo1 = data[0x04];
    let track_count = data[0x05] as usize;
    let ver_str_len = data[0x06] as usize;
    let feature_bitfield = data[0x0B];
    let bar_count_hdr = u16::from_le_bytes([data[0x28], data[0x29]]) as usize;
    let space_count_hdr = u16::from_le_bytes([data[0x2A], data[0x2B]]) as usize;
    let last_non_empty = u16::from_le_bytes([data[0x2C], data[0x2D]]);
    let tempo2 = u16::from_le_bytes([data[0x2E], data[0x2F]]);
    let compressed_meta_len =
        u32::from_le_bytes([data[0x30], data[0x31], data[0x32], data[0x33]]) as usize;
    let crc32_body = u32::from_le_bytes([data[0x34], data[0x35], data[0x36], data[0x37]]);
    let total_byte_count =
        u32::from_le_bytes([data[0x38], data[0x39], data[0x3A], data[0x3B]]) as usize;
    let crc32_hdr = u32::from_le_bytes([data[0x3C], data[0x3D], data[0x3E], data[0x3F]]);

    let file_slice = if ver >= 0x68 && total_byte_count >= 64 && total_byte_count <= data.len() {
        &data[..total_byte_count]
    } else {
        data
    };
    let actual_hdr_crc = crc32_ieee(&file_slice[..60]);
    let actual_body_crc = crc32_ieee(&file_slice[64..]);

    let _ = writeln!(out, "\n--- DECODED HEADER FIELDS ---");
    let _ = writeln!(out, "0x00..0x03 magic: {:?}", &data[0..3]);
    let _ = writeln!(out, "0x03 version: 0x{ver:02X} ({ver})");
    let _ = writeln!(out, "0x04 tempo1: {tempo1}");
    let _ = writeln!(out, "0x05 track_count: {track_count}");
    let _ = writeln!(
        out,
        "0x06..0x0A ver_str_raw: {:02X?} (len_byte={ver_str_len}, text={:?})",
        &data[0x06..0x0B],
        decode_ascii(&data[0x07..0x07 + ver_str_len.min(4)])
    );
    let _ = writeln!(
        out,
        "0x0B feature_bitfield: 0x{feature_bitfield:02X} (0b{feature_bitfield:08b})"
    );
    let _ = write!(out, "0x0C..0x27 extra_header_bytes:");
    for b in &data[0x0C..0x28] {
        let _ = write!(out, " {b:02X}");
    }
    out.push('\n');
    let _ = writeln!(out, "0x28..0x2A bar_count_hdr: {bar_count_hdr}");
    let _ = writeln!(out, "0x2A..0x2C space_count_hdr: {space_count_hdr}");
    let _ = writeln!(
        out,
        "0x2C..0x2E last_non_empty: {last_non_empty} (0x{last_non_empty:04X})"
    );
    let _ = writeln!(out, "0x2E..0x30 tempo2: {tempo2}");
    let _ = writeln!(out, "0x30..0x34 compressed_meta_len: {compressed_meta_len}");
    let _ = writeln!(
        out,
        "0x34..0x38 crc32_body: stored=0x{crc32_body:08X} actual=0x{actual_body_crc:08X} match={}",
        crc32_body == actual_body_crc
    );
    let _ = writeln!(
        out,
        "0x38..0x3C total_byte_count: header={total_byte_count} actual_len={}",
        data.len()
    );
    let _ = writeln!(
        out,
        "0x3C..0x40 crc32_hdr: stored=0x{crc32_hdr:08X} actual=0x{actual_hdr_crc:08X} match={}",
        crc32_hdr == actual_hdr_crc
    );

    let (meta_buf_owned, body_offset) = if ver >= 0x6e {
        let meta_end = 64usize.saturating_add(compressed_meta_len).min(file_slice.len());
        let comp_slice = &file_slice[64..meta_end];
        let _ = writeln!(
            out,
            "\n--- COMPRESSED METADATA (file[64..{meta_end}], {} bytes) ---",
            comp_slice.len()
        );
        append_hex_block(&mut out, comp_slice, 64, 64);
        match inflate_zlib(comp_slice, "metadata") {
            Ok(v) => (v, meta_end),
            Err(e) => {
                let _ = writeln!(out, "METADATA INFLATE ERROR: {e}");
                return out;
            }
        }
    } else {
        (file_slice[64..].to_vec(), 64usize)
    };

    let _ = writeln!(
        out,
        "\n--- DECOMPRESSED METADATA ({} bytes) ---",
        meta_buf_owned.len()
    );
    append_hex_block(&mut out, &meta_buf_owned, 0, 2048);

    let mut mr = Cursor::new(&meta_buf_owned, "metadata");
    let mut space_counts = Vec::new();
    let meta_parse_res: Result<(), String> = (|| {
        space_counts = if ver >= 0x70 {
            let raw = mr.read_bytes(4 * track_count)?;
            (0..track_count)
                .map(|i| {
                    u32::from_le_bytes([raw[i * 4], raw[i * 4 + 1], raw[i * 4 + 2], raw[i * 4 + 3]])
                        as usize
                })
                .collect()
        } else if ver == 0x6f {
            vec![space_count_hdr; track_count]
        } else {
            vec![4000usize; track_count]
        };
        let _ = writeln!(out, "meta.space_counts: {space_counts:?}");
        let sc = mr.read_bytes(track_count)?.to_vec();
        let cg = mr.read_bytes(track_count)?.to_vec();
        let mg = mr.read_bytes(track_count)?.to_vec();
        let vol = mr.read_bytes(track_count)?.to_vec();
        let _ = writeln!(out, "meta.string_count: {sc:?}");
        let _ = writeln!(out, "meta.clean_guitar: {cg:?}");
        let _ = writeln!(out, "meta.muted_guitar: {mg:?}");
        let _ = writeln!(out, "meta.volume: {vol:?}");
        if ver >= 0x71 {
            let m = mr.read_bytes(track_count)?.to_vec();
            let pb_raw = mr.read_bytes(2 * track_count)?;
            let pb: Vec<i16> = (0..track_count)
                .map(|i| i16::from_le_bytes([pb_raw[i * 2], pb_raw[i * 2 + 1]]))
                .collect();
            let _ = writeln!(out, "meta.modulation: {m:?}");
            let _ = writeln!(out, "meta.pitch_bend: {pb:?}");
        }
        if ver >= 0x6e {
            let trn: Vec<i8> = mr.read_bytes(track_count)?.iter().map(|&b| b as i8).collect();
            let bnk = mr.read_bytes(track_count)?.to_vec();
            let rev = mr.read_bytes(track_count)?.to_vec();
            let cho = mr.read_bytes(track_count)?.to_vec();
            let _ = writeln!(out, "meta.transpose: {trn:?}");
            let _ = writeln!(out, "meta.midi_bank: {bnk:?}");
            let _ = writeln!(out, "meta.reverb: {rev:?}");
            let _ = writeln!(out, "meta.chorus: {cho:?}");
        }
        if ver >= 0x6b {
            let pan = mr.read_bytes(track_count)?.to_vec();
            let hn = mr.read_bytes(track_count)?.to_vec();
            let _ = writeln!(out, "meta.pan: {pan:?}");
            let _ = writeln!(out, "meta.highest_note: {hn:?}");
        }
        if ver >= 0x6a {
            let dm = mr.read_bytes(track_count)?.to_vec();
            let mc: Vec<i8> = mr.read_bytes(track_count)?.iter().map(|&b| b as i8).collect();
            let _ = writeln!(out, "meta.disp_midi: {dm:?}");
            let _ = writeln!(out, "meta.midi_chan: {mc:?}");
        }
        let tl = mr.read_bytes(track_count)?.to_vec();
        let bl = mr.read_bytes(track_count)?.to_vec();
        let _ = writeln!(out, "meta.top_line_text: {tl:?}");
        let _ = writeln!(out, "meta.bottom_line_text: {bl:?}");
        let tuning_slots = if ver >= 0x6b { 8usize } else { 6usize };
        let tun_raw = mr.read_bytes(tuning_slots * track_count)?;
        let tun_signed: Vec<i8> = tun_raw.iter().map(|&b| b as i8).collect();
        let _ = writeln!(out, "meta.tuning ({tuning_slots} slots/trk): {tun_signed:?}");
        let dr = mr.read_bytes(track_count)?.to_vec();
        let _ = writeln!(out, "meta.is_drum: {dr:?}");
        if ver >= 0x6e {
            let title = mr.read_pascal2()?;
            let artist = mr.read_pascal2()?;
            let album = mr.read_pascal2()?;
            let trans = mr.read_pascal2()?;
            let comment = mr.read_pascal2()?;
            let _ = writeln!(
                out,
                "meta.strings: title={title:?} artist={artist:?} album={album:?} by={trans:?} comment_len={}",
                comment.len()
            );
        } else {
            let title = mr.read_pascal1()?;
            let artist = mr.read_pascal1()?;
            let comment = mr.read_pascal1()?;
            let _ = writeln!(
                out,
                "meta.strings: title={title:?} artist={artist:?} comment_len={}",
                comment.len()
            );
        }
        Ok(())
    })();
    if let Err(e) = meta_parse_res {
        let _ = writeln!(out, "METADATA PARSE ERROR: {e}");
    }
    let _ = writeln!(
        out,
        "meta.cursor_pos: {} / {} (trailing_unread={})",
        mr.pos,
        meta_buf_owned.len(),
        mr.remaining()
    );
    if ver >= 0x6e && mr.remaining() > 0 {
        let _ = writeln!(out, "METADATA TRAILING BYTES:");
        append_hex_block(&mut out, &meta_buf_owned[mr.pos..], mr.pos, 512);
    }

    let actual_body_offset = if ver < 0x6e {
        body_offset + mr.pos
    } else {
        body_offset
    };
    let comp_body = &file_slice[actual_body_offset..];
    let _ = writeln!(
        out,
        "\n--- COMPRESSED BODY (file[{actual_body_offset}..{}], {} bytes) ---",
        file_slice.len(),
        comp_body.len()
    );
    append_hex_block(&mut out, comp_body, actual_body_offset, 64);

    let body_bytes = if ver >= 0x6e {
        match inflate_zlib(comp_body, "body") {
            Ok(v) => v,
            Err(e) => {
                let _ = writeln!(out, "BODY INFLATE ERROR: {e}");
                return out;
            }
        }
    } else {
        comp_body.to_vec()
    };

    let _ = writeln!(
        out,
        "\n--- DECOMPRESSED BODY ({} bytes) ---",
        body_bytes.len()
    );
    append_hex_block(&mut out, &body_bytes, 0, 256);

    let mut br = Cursor::new(&body_bytes, "body");
    if ver >= 0x70 {
        let _ = writeln!(
            out,
            "\n[Body Section 1: Bar Lines] (bar_count_hdr={bar_count_hdr}, body_pos={})",
            br.pos
        );
        match br.read_bytes(bar_count_hdr.saturating_mul(6)) {
            Ok(bar_bytes) => {
                let mut sp = 0usize;
                let mut total_inc = 0usize;
                for (idx, rec) in bar_bytes.chunks_exact(6).enumerate() {
                    let inc = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]) as usize;
                    let c = rec[4];
                    let v = rec[5];
                    if idx < 40 || idx + 10 >= bar_count_hdr {
                        let _ = writeln!(
                            out,
                            "  bar[{idx:3}]: sp={sp:4} inc={inc:3} c=0x{c:02X} v={v:2} raw={:02X?}",
                            rec
                        );
                    } else if idx == 40 {
                        let _ = writeln!(out, "  ... ({} bars omitted) ...", bar_count_hdr - 50);
                    }
                    sp = sp.saturating_add(inc);
                    total_inc = total_inc.saturating_add(inc);
                }
                let _ = writeln!(
                    out,
                    "  bars_summary: sum_inc={total_inc}, header.space_count_hdr={space_count_hdr}, end_pos={}",
                    br.pos
                );
            }
            Err(e) => {
                let _ = writeln!(out, "  BAR LINES ERROR: {e}");
                return out;
            }
        }
    } else {
        let target_sq = if ver == 0x6f { space_count_hdr } else { 4000 };
        let _ = writeln!(out, "\n[Body Section 1: Legacy Bar Lines DeltaList]");
        inspect_delta_list_for_debug(&mut br, target_sq, &mut out, "legacy_bars");
    }

    let strings_per_track = if ver >= 0x6b { 8usize } else { 6usize };
    let slots_per_space = strings_per_track * 2 + 4;
    let _ = writeln!(
        out,
        "\n[Body Section 2: Track Notes/Effects] (strings_per_track={strings_per_track}, slots_per_space={slots_per_space})"
    );
    for (ti, &sp_count) in space_counts.iter().enumerate() {
        inspect_delta_list_for_debug(
            &mut br,
            sp_count.saturating_mul(slots_per_space),
            &mut out,
            &format!("track[{ti}].notes"),
        );
    }

    let has_atr = ver >= 0x70 && (feature_bitfield & HAS_ALTERNATE_TIME_REGIONS_MASK) != 0;
    let _ = writeln!(out, "\n[Body Section 3: ATR] (has_atr={has_atr})");
    if has_atr {
        for (ti, &sp_count) in space_counts.iter().enumerate() {
            inspect_delta_list_for_debug(
                &mut br,
                sp_count.saturating_mul(2),
                &mut out,
                &format!("track[{ti}].atr"),
            );
        }
    }

    if ver >= 0x71 {
        let _ = writeln!(out, "\n[Body Section 4: Track Effect Changes]");
        for ti in 0..track_count {
            if br.remaining() < 4 {
                let _ = writeln!(
                    out,
                    "  track[{ti}].fx: EOF before 4-byte chunk_len ({} bytes left)",
                    br.remaining()
                );
                break;
            }
            let pos0 = br.pos;
            let chunk_len = br.read_u32_le().unwrap_or(0) as usize;
            match br.read_bytes(chunk_len) {
                Ok(chunk_bytes) => {
                    let _ = writeln!(
                        out,
                        "  track[{ti}].fx: body[{pos0}..{}], chunk_len={chunk_len} ({} records, rem={})",
                        br.pos,
                        chunk_bytes.len() / 8,
                        chunk_bytes.len() % 8
                    );
                    if !chunk_bytes.is_empty() {
                        append_hex_block(&mut out, chunk_bytes, pos0 + 4, 256);
                        let mut cur_sp = 0usize;
                        for (ri, rec) in chunk_bytes.chunks_exact(8).take(24).enumerate() {
                            let inc = u16::from_le_bytes([rec[0], rec[1]]) as usize;
                            let eid = u16::from_le_bytes([rec[2], rec[3]]);
                            let unk = u16::from_le_bytes([rec[4], rec[5]]);
                            let val = u16::from_le_bytes([rec[6], rec[7]]);
                            cur_sp = cur_sp.saturating_add(inc);
                            let _ = writeln!(
                                out,
                                "    fx[{ri}]: sp={cur_sp} (+{inc}) id=0x{eid:04X} unk=0x{unk:04X} val={val} (0x{val:04X})"
                            );
                        }
                    }
                }
                Err(e) => {
                    let _ = writeln!(out, "  track[{ti}].fx ERROR: {e}");
                    break;
                }
            }
        }
    }

    let _ = writeln!(
        out,
        "\n--- BODY END SUMMARY ---\nbody.cursor_pos: {} / {} (trailing_unread={})",
        br.pos,
        body_bytes.len(),
        br.remaining()
    );
    if br.remaining() > 0 {
        let _ = writeln!(out, "UNREAD TRAILING BODY BYTES:");
        append_hex_block(&mut out, &body_bytes[br.pos..], br.pos, 1024);
    }

    out
}

fn write_vlq(out: &mut Vec<u8>, mut v: u32) {
    let mut stack = [0u8; 5];
    let mut n = 0usize;
    stack[n] = (v & 0x7F) as u8;
    n += 1;
    v >>= 7;
    while v > 0 {
        stack[n] = ((v & 0x7F) as u8) | 0x80;
        n += 1;
        v >>= 7;
    }
    for i in (0..n).rev() {
        out.push(stack[i]);
    }
}

fn push_meta_ev(evs: &mut Vec<Vec<u8>>, delta: i128, meta_type: u8, payload: &[u8]) {
    let mut raw = Vec::new();
    write_vlq(&mut raw, delta.max(0) as u32);
    raw.push(0xFF);
    raw.push(meta_type);
    write_vlq(&mut raw, payload.len() as u32);
    raw.extend_from_slice(payload);
    evs.push(raw);
}

fn push_msg_ev(evs: &mut Vec<Vec<u8>>, delta: i128, bytes: &[u8]) {
    let mut raw = Vec::new();
    write_vlq(&mut raw, delta.max(0) as u32);
    raw.extend_from_slice(bytes);
    evs.push(raw);
}

fn tempo_bytes(bpm: u16) -> [u8; 3] {
    let micros = (MICROS_PER_MINUTE / (bpm.max(1) as i128)) as u32;
    [
        ((micros >> 16) & 0xFF) as u8,
        ((micros >> 8) & 0xFF) as u8,
        (micros & 0xFF) as u8,
    ]
}

/// Collects a track's Delay repeats into a MIDI track of their own.
struct EchoTrack {
    channels: Vec<u8>,
    /// The channels are the repeats' own, not the track's.
    reserved: bool,
    fx: Option<DelayFx>,
    pan: u8,
    bank_selects: bool,
    separate: bool,
    /// The last delay that was on (its repeats may outlast it).
    timing: Option<DelayFx>,
    /// Controller and program changes: (tick, message).
    controls: Vec<(i128, Vec<u8>)>,
    held: [Vec<(i128, u8, Repeat)>; 8],
    /// (channel, note, start, end, velocity)
    notes: Vec<(u8, u8, i128, i128, u8)>,
}

impl EchoTrack {
    fn new(tr: &Track, track_ch: u8, own: &[u8], bank_selects: bool) -> Self {
        let mut me = Self {
            channels: if own.is_empty() { vec![track_ch] } else { own.to_vec() },
            reserved: !own.is_empty(),
            fx: None,
            pan: tr.pan & 0x7F,
            bank_selects,
            separate: crate::delay::needs_separate_channels(tr),
            timing: None,
            controls: Vec::new(),
            held: Default::default(),
            notes: Vec::new(),
        };
        if own.is_empty() {
            return me;
        }
        if bank_selects && tr.midi_bank != 0 {
            me.control(0, 0.0, 0xB0, &[0x00, tr.midi_bank & 0x7F]);
        }
        me.control(0, 0.0, 0xC0, &[tr.clean_program & 0x7F]);
        for (cc, value) in [
            (0x07, 127),
            (0x0A, tr.pan & 0x7F),
            (0x5B, tr.reverb & 0x7F),
            (0x5D, tr.chorus & 0x7F),
            (0x01, tr.modulation & 0x7F),
            (0x65, 0),
            (0x64, 0),
            (0x06, 24),
            (0x26, 0),
        ] {
            me.control(0, 0.0, 0xB0, &[cc, value]);
        }
        me.bend(0, 0.0, tr.pitch_bend);
        me
    }

    /// Sends a change to every repeat channel, as late as its repeat.
    fn control(&mut self, tick: i128, bpm: f64, status: u8, data: &[u8]) {
        for (slot, &ch) in self.channels.iter().enumerate() {
            let offset = self.timing.map_or(0, |fx| fx.offset(slot + 1, bpm, TBT_TICKS_PER_SPACE as f64));
            let at = tick + i128::from(offset);
            let mut msg = vec![status | ch];
            msg.extend_from_slice(data);
            // A newer change replaces older ones that would arrive after it.
            let same = |m: &[u8]| m[0] == msg[0] && (status != 0xB0 || m[1] == msg[1]);
            self.controls.retain(|(t, m)| *t <= at || !same(m));
            self.controls.push((at, msg));
        }
    }

    fn bend(&mut self, tick: i128, bpm: f64, cents: i16) {
        let p = (((i32::from(cents) + 2400) * 16383) / 4800).clamp(0, 16383) as u16;
        self.control(tick, bpm, 0xE0, &[(p & 0x7F) as u8, ((p >> 7) & 0x7F) as u8]);
    }

    fn send_pan(&mut self, tick: i128) {
        if !self.reserved {
            return;
        }
        let n = self.channels.len();
        for (slot, &ch) in self.channels.iter().enumerate() {
            let pan = self.fx.map_or(self.pan, |fx| fx.pan_for(slot, n, self.pan));
            self.controls.push((tick, vec![0xB0 | ch, 0x0A, pan]));
        }
    }

    fn set_fx(&mut self, tick: i128, fx: DelayFx) {
        self.fx = Some(fx);
        if fx.is_on() {
            self.timing = Some(fx);
        }
        self.send_pan(tick);
    }

    fn track_effect(&mut self, tick: i128, bpm: f64, e: &TrackEffectChange) {
        if !self.reserved {
            return; // the track's own channel already gets these
        }
        let value = (e.value & 0x7F) as u8;
        match e.id {
            track_fx::INSTRUMENT => {
                if self.bank_selects && (e.value & 0x8000) != 0 {
                    self.control(tick, bpm, 0xB0, &[0x00, ((e.value >> 8) & 0x7F) as u8]);
                }
                self.control(tick, bpm, 0xC0, &[value]);
            }
            track_fx::PAN => {
                self.pan = value;
                self.send_pan(tick);
            }
            track_fx::REVERB => self.control(tick, bpm, 0xB0, &[0x5B, value]),
            track_fx::CHORUS => self.control(tick, bpm, 0xB0, &[0x5D, value]),
            track_fx::MODULATION => self.control(tick, bpm, 0xB0, &[0x01, value]),
            track_fx::PITCH_BEND => self.bend(tick, bpm, e.value as i16),
            _ => {}
        }
    }

    fn note_on(&mut self, string: usize, tick: i128, note: u8, vel: u8, bpm: f64) {
        if let Some(fx) = self.fx {
            let repeats = fx.repeats(vel, bpm, TBT_TICKS_PER_SPACE as f64, self.channels.len(), self.separate && self.reserved);
            self.held[string].extend(repeats.into_iter().map(|r| (tick, note, r)));
        }
    }

    fn release(&mut self, string: usize, tick: i128) {
        for (start, note, r) in std::mem::take(&mut self.held[string]) {
            let at = i128::from(r.offset);
            self.notes.push((self.channels[r.slot], note, start + at, tick + at, r.velocity));
        }
    }

    fn finish(mut self, name: &str) -> Option<Vec<u8>> {
        if self.notes.is_empty() {
            return None;
        }
        // Files can't hold overlapping copies of one pitch reliably: end each at the next.
        self.notes.sort_by_key(|n| (n.0, n.1, n.2));
        for i in 1..self.notes.len() {
            let (ch, note, start, ..) = self.notes[i];
            let prev = &mut self.notes[i - 1];
            if (prev.0, prev.1) == (ch, note) {
                prev.3 = prev.3.min(start);
            }
        }
        // At the same tick: note-offs, then controllers, then note-ons.
        let mut msgs: Vec<(i128, u8, Vec<u8>)> =
            self.controls.into_iter().map(|(tick, msg)| (tick, 1, msg)).collect();
        for (ch, note, start, end, vel) in self.notes {
            if end > start {
                msgs.push((start, 2, vec![0x90 | ch, note, vel]));
                msgs.push((end, 0, vec![0x80 | ch, note, 0]));
            }
        }
        msgs.sort_by_key(|m| (m.0, m.1));
        let mut evs = Vec::new();
        push_meta_ev(&mut evs, 0, 0x03, &encode_ascii(name));
        let mut last = 0i128;
        for (tick, _, msg) in msgs {
            push_msg_ev(&mut evs, tick - last, &msg);
            last = tick;
        }
        push_meta_ev(&mut evs, 0, 0x2F, &[]);
        Some(evs.concat())
    }
}

pub fn export_midi_bytes(
    song: &Song,
    track_indices: &[usize],
    include_muted_strings: bool,
    include_bank_selects: bool,
    include_repeats: bool,
    custom_track_names: Option<&[String]>,
) -> Vec<u8> {
    let channel_map = song.compute_midi_channel_map();
    let seq = song.build_plain_playback_spaces(!include_repeats);
    let echo_channels = crate::delay::echo_channels(song, &channel_map);
    let mut tempo_at_plain = BTreeMap::new();
    let mut encoded_tracks = Vec::new();

    // Track 0: Tempo & Time Signature
    {
        let mut evs = Vec::new();
        let title = if song.metadata.title.is_empty() {
            "Downstroke MIDI - Track 0"
        } else {
            &song.metadata.title
        };
        push_meta_ev(&mut evs, 0, 0x03, &encode_ascii(title));
        push_meta_ev(&mut evs, 0, 0x58, &[4, 2, 24, 8]);
        push_meta_ev(&mut evs, 0, 0x51, &tempo_bytes(song.initial_tempo));

        for tr in &song.tracks {
            let mut acc = 0.0f64;
            for (sp, space) in tr.spaces.iter().enumerate() {
                if let Some(effs) = tr.track_effects.get(&sp) {
                    for e in effs {
                        if e.id == track_fx::TEMPO {
                            tempo_at_plain.insert((acc + 1e-6).floor() as usize, e.value);
                        }
                    }
                }
                acc += space.atr.map_or(1.0, |a| a.factor());
            }
        }

        let mut cur_tick = 0i128;
        let mut last_tick = 0i128;
        for &plain_sp in &seq {
            if let Some(&bpm) = tempo_at_plain.get(&plain_sp) {
                push_meta_ev(&mut evs, cur_tick - last_tick, 0x51, &tempo_bytes(bpm));
                last_tick = cur_tick;
            }
            cur_tick += TBT_TICKS_PER_SPACE;
        }
        push_meta_ev(&mut evs, cur_tick - last_tick, 0x2F, &[]);
        encoded_tracks.push(evs.concat());
    }

    let muted_tick_diff = (TBT_TICKS_PER_BEAT / 32).max(1);
    for &ti in track_indices {
        let Some(tr) = song.tracks.get(ti) else { continue };
        let ch = channel_map[ti];
        let mut evs = Vec::new();
        let mut dont_let_ring = tr.dont_let_ring;
        let mut cur_vel = tr.volume.min(127);

        let name = custom_track_names
            .and_then(|names| names.get(ti))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                format!(
                    "{}: {}",
                    ti + 1,
                    GM_INSTRUMENTS.get(tr.clean_program as usize).copied().unwrap_or("Track")
                )
            });
        push_meta_ev(&mut evs, 0, 0x03, &encode_ascii(&name));
        let mut echo = EchoTrack::new(tr, ch, &echo_channels[ti], include_bank_selects);
        let mut cur_bpm = song.effective_initial_bpm();
        if include_bank_selects && tr.midi_bank != 0 {
            push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x00, tr.midi_bank & 0x7F]);
        }
        push_msg_ev(&mut evs, 0, &[0xC0 | ch, tr.clean_program & 0x7F]);
        push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x07, 127]);
        push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x0A, tr.pan & 0x7F]);
        push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x5B, tr.reverb & 0x7F]);
        push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x5D, tr.chorus & 0x7F]);
        push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x01, tr.modulation & 0x7F]);
        push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x65, 0]);
        push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x64, 0]);
        push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x06, 24]);
        push_msg_ev(&mut evs, 0, &[0xB0 | ch, 0x26, 0]);

        let pb = (((tr.pitch_bend as i32 + 2400) * 16383) / 4800).clamp(0, 16383) as u16;
        push_msg_ev(&mut evs, 0, &[0xE0 | ch, (pb & 0x7F) as u8, ((pb >> 7) & 0x7F) as u8]);

        let str_limit = (tr.string_count as usize).min(8);
        let mut base_offsets = [0i16; 8];
        for s in 0..str_limit {
            let base = if song.version_number >= 0x6b {
                OPEN_STRING_TO_MIDI_NOTE[s]
            } else {
                OPEN_STRING_TO_MIDI_NOTE_LE6A.get(s).copied().unwrap_or(0)
            };
            base_offsets[s] = -0x80 + (tr.tuning[s] as i16) + (tr.transpose_half_steps as i16) + base;
        }

        let plain_to_track = tr.build_plain_to_track_index();
        let mut currently_playing = [0u8; 8];
        let mut tick = 0.0f64;
        let mut last_event_tick = 0i128;

        for &plain_sp in &seq {
            if let Some(&bpm) = tempo_at_plain.get(&plain_sp) {
                cur_bpm = f64::from(bpm);
            }
            let Some(track_spaces) = plain_to_track.get(&plain_sp) else {
                tick += TBT_TICKS_PER_SPACE as f64;
                continue;
            };
            for &sp in track_spaces {
                let space = &tr.spaces[sp];
                let ratio = space.atr.map_or(1.0, |a| a.factor());
                let rounded_tick = tick.round() as i128;

                if let Some(&d) = tr.ext_delay.get(&sp) {
                    echo.set_fx(rounded_tick, d);
                }
                if let Some(effs) = tr.track_effects.get(&sp) {
                    for e in effs {
                        echo.track_effect(rounded_tick, cur_bpm, e);
                        match e.id {
                            track_fx::VOLUME => cur_vel = (e.value & 0x7F) as u8,
                            track_fx::INSTRUMENT => {
                                let bank_flag = (e.value & 0x8000) != 0;
                                let bank = ((e.value >> 8) & 0x7F) as u8;
                                dont_let_ring = (e.value & 0x80) != 0;
                                let prog = (e.value & 0x7F) as u8;
                                if include_bank_selects && bank_flag {
                                    push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0xB0 | ch, 0x00, bank]);
                                    last_event_tick = last_event_tick.max(rounded_tick);
                                }
                                push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0xC0 | ch, prog]);
                                last_event_tick = last_event_tick.max(rounded_tick);
                            }
                            track_fx::PAN => {
                                push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0xB0 | ch, 0x0A, (e.value & 0x7F) as u8]);
                                last_event_tick = last_event_tick.max(rounded_tick);
                            }
                            track_fx::REVERB => {
                                push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0xB0 | ch, 0x5B, (e.value & 0x7F) as u8]);
                                last_event_tick = last_event_tick.max(rounded_tick);
                            }
                            track_fx::CHORUS => {
                                push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0xB0 | ch, 0x5D, (e.value & 0x7F) as u8]);
                                last_event_tick = last_event_tick.max(rounded_tick);
                            }
                            track_fx::MODULATION => {
                                push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0xB0 | ch, 0x01, (e.value & 0x7F) as u8]);
                                last_event_tick = last_event_tick.max(rounded_tick);
                            }
                            track_fx::PITCH_BEND => {
                                let signed = e.value as i16 as i32;
                                let p = (((signed + 2400) * 16383) / 4800).clamp(0, 16383) as u16;
                                push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0xE0 | ch, (p & 0x7F) as u8, ((p >> 7) & 0x7F) as u8]);
                                last_event_tick = last_event_tick.max(rounded_tick);
                            }
                            _ => {}
                        }
                    }
                }

                let any_events = space.notes[..str_limit].iter().any(|&n| n != 0);
                if dont_let_ring && any_events {
                    for s in 0..str_limit {
                        echo.release(s, rounded_tick);
                        let cur = currently_playing[s];
                        if cur != 0 {
                            let off_b = if cur == MUTED_STRING { 0x80 } else { cur };
                            let note = (off_b as i16 + base_offsets[s]).clamp(0, 127) as u8;
                            push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0x80 | ch, note, 0]);
                            last_event_tick = last_event_tick.max(rounded_tick);
                        }
                        let on = space.notes[s];
                        currently_playing[s] = if on >= 0x80 || (on == MUTED_STRING && include_muted_strings) { on } else { 0 };
                    }
                } else {
                    for s in 0..str_limit {
                        let on = space.notes[s];
                        if on == 0 {
                            continue;
                        }
                        echo.release(s, rounded_tick);
                        let cur = currently_playing[s];
                        if cur != 0 {
                            let off_b = if cur == MUTED_STRING { 0x80 } else { cur };
                            let note = (off_b as i16 + base_offsets[s]).clamp(0, 127) as u8;
                            push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0x80 | ch, note, 0]);
                            last_event_tick = last_event_tick.max(rounded_tick);
                        }
                        currently_playing[s] = if on >= 0x80 || (on == MUTED_STRING && include_muted_strings) { on } else { 0 };
                    }
                }

                for s in 0..str_limit {
                    let mut on = space.notes[s];
                    if on == 0 || on == STOPPED_STRING {
                        continue;
                    }
                    if on == MUTED_STRING {
                        if !include_muted_strings {
                            continue;
                        }
                        on = 0x80;
                    }
                    let note = (on as i16 + base_offsets[s]).clamp(0, 127) as u8;
                    let is_soft = space.effects[s] == 0x28;
                    let vel = if is_soft {
                        ((cur_vel as f32 * 0.85).round() as u8).clamp(1, 127)
                    } else {
                        cur_vel.max(1)
                    };
                    push_msg_ev(&mut evs, (rounded_tick - last_event_tick).max(0), &[0x90 | ch, note, vel]);
                    last_event_tick = last_event_tick.max(rounded_tick);
                    echo.note_on(s, rounded_tick, note, vel, cur_bpm);

                    if space.notes[s] == MUTED_STRING {
                        let off_t = rounded_tick + muted_tick_diff;
                        echo.release(s, off_t);
                        push_msg_ev(&mut evs, (off_t - last_event_tick).max(0), &[0x80 | ch, note, 0]);
                        last_event_tick = last_event_tick.max(off_t);
                        currently_playing[s] = 0;
                    }
                }

                tick += (TBT_TICKS_PER_SPACE as f64) * ratio;
            }
        }

        let end_tick = tick.round() as i128;
        for s in 0..str_limit {
            echo.release(s, end_tick);
            let cur = currently_playing[s];
            if cur != 0 {
                let off_b = if cur == MUTED_STRING { 0x80 } else { cur };
                let note = (off_b as i16 + base_offsets[s]).clamp(0, 127) as u8;
                push_msg_ev(&mut evs, (end_tick - last_event_tick).max(0), &[0x80 | ch, note, 0]);
                last_event_tick = last_event_tick.max(end_tick);
            }
        }
        push_meta_ev(&mut evs, (end_tick - last_event_tick).max(0), 0x2F, &[]);
        encoded_tracks.push(evs.concat());
        if let Some(bytes) = echo.finish(&format!("{name} (Delay)")) {
            encoded_tracks.push(bytes);
        }
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&(encoded_tracks.len() as u16).to_be_bytes());
    out.extend_from_slice(&(TBT_TICKS_PER_BEAT as u16).to_be_bytes());
    for trk in encoded_tracks {
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&(trk.len() as u32).to_be_bytes());
        out.extend_from_slice(&trk);
    }
    out
}

pub fn export_ascii_text(song: &Song, line_width: usize, break_at_bar: bool, track_indices: &[usize]) -> String {
    let mut lines = Vec::new();
    if !song.metadata.title.is_empty() {
        lines.push(song.metadata.title.clone());
    }
    if !song.metadata.artist.is_empty() {
        lines.push(format!("By {}", song.metadata.artist));
    }
    if !lines.is_empty() {
        lines.push(String::new());
    }

    let bars = song.sorted_bar_starts();
    let row_len = line_width.clamp(30, 160);

    for &ti in track_indices {
        let Some(tr) = song.tracks.get(ti) else { continue };
        lines.push(format!(
            "Track {}: {}",
            ti + 1,
            GM_INSTRUMENTS.get(tr.clean_program as usize).copied().unwrap_or("Instrument")
        ));
        let mut start_sp = 0usize;
        while start_sp < tr.spaces.len() {
            let mut end_sp = (start_sp + row_len - 4).min(tr.spaces.len());
            if break_at_bar {
                if let Some(&last_bar) = bars.iter().filter(|&&b| b > start_sp && b <= end_sp).last() {
                    end_sp = last_bar;
                }
            }
            for vs in 0..tr.string_count as usize {
                let ls = tr.string_count as usize - 1 - vs;
                let mut row = String::from("|-");
                for sp in start_sp..end_sp {
                    if sp > start_sp && song.bar_lines.contains_key(&sp) {
                        row.push('|');
                    }
                    let n = tr.spaces[sp].notes[ls];
                    let eff = tr.spaces[sp].effects[ls];
                    let eff_ch = if (32..=126).contains(&eff) && eff != 0x28 {
                        Some(eff as char)
                    } else {
                        None
                    };
                    if n == MUTED_STRING {
                        row.push_str("x-");
                    } else if n == STOPPED_STRING {
                        row.push_str("*-");
                    } else if n >= 0x80 {
                        if let Some(c) = eff_ch {
                            row.push(c);
                        }
                        row.push_str(&(n - 0x80).to_string());
                        row.push('-');
                    } else if let Some(c) = eff_ch {
                        row.push(c);
                        row.push('-');
                    } else {
                        row.push_str("--");
                    }
                }
                row.push('|');
                lines.push(row);
            }
            lines.push(String::new());
            start_sp = end_sp;
        }
    }
    lines.join("\n")
}
