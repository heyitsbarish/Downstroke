//! Codec for Rabit Extended `.tbt` data (`<?rbt ... ?>` Draft v1).
//!
//! Stores extended metadata, section markers, track titles/colors/capo, and
//! true MIDI CC7 (Track Volume) / CC11 (Expression) automation inside the
//! standard `.tbt` Comments string without changing the binary `.tbt` layout.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::model::{ExtendedMeta, Song, SongSection, Track};

pub const OPEN_TAG: &str = "<?rbt - Rabit extended data - please do not edit";
pub const CLOSE_TAG: &str = "?>";
pub const SCHEMA_VERSION: u64 = 1;
pub const MAX_COMMENT_BYTES: usize = 65_535;
pub const DEFAULT_PADDING_LINES: usize = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntegrityStatus {
    None,
    Match,
    Modified,
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrityInfo {
    pub tracks: usize,
    pub spaces: usize,
    pub bars: usize,
    pub bar_hash: String,
}

#[derive(Clone, Debug)]
pub struct ExtractedExtData {
    pub user_comment: String,
    pub has_block: bool,
    pub integrity_status: IntegrityStatus,
    pub stored_integrity: Option<IntegrityInfo>,
    pub warnings: Vec<String>,
    pub schema_version: u64,
    pub meta: ExtendedMeta,
    pub sections: Vec<SongSection>,
    pub tracks: BTreeMap<usize, TrackExtPayload>,
    pub unknown_top: Map<String, Value>,
}

impl Default for ExtractedExtData {
    fn default() -> Self {
        Self {
            user_comment: String::new(),
            has_block: false,
            integrity_status: IntegrityStatus::None,
            stored_integrity: None,
            warnings: Vec::new(),
            schema_version: SCHEMA_VERSION,
            meta: ExtendedMeta::default(),
            sections: Vec::new(),
            tracks: BTreeMap::new(),
            unknown_top: Map::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TrackExtPayload {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub color: Option<String>,
    pub capo: Option<u8>,
    pub initial_cc7: Option<u8>,
    pub initial_cc11: Option<u8>,
    pub ui_collapsed: Option<bool>,
    pub ui_hide_text: Option<bool>,
    pub cc7: BTreeMap<usize, u8>,
    pub cc7_sp: BTreeMap<usize, u8>,
    pub cc11: BTreeMap<usize, u8>,
    pub cc11_sp: BTreeMap<usize, u8>,
    pub delay_sp: BTreeMap<usize, crate::delay::DelayFx>,
    pub titles: BTreeMap<usize, String>,
    pub colors: BTreeMap<usize, String>,
    pub unknown: Map<String, Value>,
}

/// Validates and normalizes `#RRGGBB` (also accepting `#RGB` or bare 6-digit hex).
pub fn normalize_hex_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut chars = hex.chars();
        let r = chars.next()?;
        let g = chars.next()?;
        let b = chars.next()?;
        return Some(format!("#{r}{r}{g}{g}{b}{b}").to_ascii_uppercase());
    }
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("#{}", hex.to_ascii_uppercase()));
    }
    None
}

/// Parses a `#RRGGBB` string into `[r, g, b]`.
pub fn parse_hex_rgb(hex: &str) -> Option<[u8; 3]> {
    let norm = normalize_hex_color(hex)?;
    let s = &norm[1..];
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some([r, g, b])
}

/// Computes deterministic 32-bit FNV-1a integrity fingerprint over song bar layout.
pub fn compute_bar_hash(track_count: usize, plain_space_count: usize, sorted_bars: &[usize]) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    let feed_u32 = |h: &mut u32, val: u32| {
        for byte in val.to_le_bytes() {
            *h ^= byte as u32;
            *h = h.wrapping_mul(0x0100_0193);
        }
    };
    feed_u32(&mut hash, track_count as u32);
    feed_u32(&mut hash, plain_space_count as u32);
    feed_u32(&mut hash, sorted_bars.len() as u32);
    for &p in sorted_bars {
        feed_u32(&mut hash, p as u32);
    }
    format!("fnv1a:{hash:08x}")
}

pub fn compute_song_integrity(song: &Song) -> IntegrityInfo {
    let bars = song.sorted_bar_starts();
    let bar_hash = compute_bar_hash(song.tracks.len(), song.plain_space_count, &bars);
    IntegrityInfo {
        tracks: song.tracks.len(),
        spaces: song.plain_space_count,
        bars: bars.len(),
        bar_hash,
    }
}

/// Verifies stored integrity against the loaded song structure.
pub fn verify_integrity(stored: Option<&IntegrityInfo>, song: &Song) -> IntegrityStatus {
    let Some(s) = stored else {
        return IntegrityStatus::Missing;
    };
    let current = compute_song_integrity(song);
    if s.tracks == current.tracks
        && s.spaces == current.spaces
        && s.bars == current.bars
        && s.bar_hash.eq_ignore_ascii_case(&current.bar_hash)
    {
        IntegrityStatus::Match
    } else {
        IntegrityStatus::Modified
    }
}

fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// Escapes non-ASCII Unicode characters (using surrogate pairs above U+FFFF)
/// and `?>` sequences so embedded JSON is strict 7-bit ASCII and cannot close early.
fn escape_json_ascii(json: &str) -> String {
    let mut out = String::with_capacity(json.len() + 32);
    let chars: Vec<char> = json.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '>' && i > 0 && chars[i - 1] == '?' {
            out.push_str("\\u003e");
        } else if ch == '\n' {
            out.push_str("\r\n");
        } else if (ch as u32) <= 0x7E {
            out.push(ch);
        } else {
            let mut buf = [0u16; 2];
            for code_unit in ch.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{code_unit:04X}"));
            }
        }
    }
    out
}

fn parse_cc_events(val: Option<&Value>) -> BTreeMap<usize, u8> {
    let mut out = BTreeMap::new();
    let Some(arr) = val.and_then(Value::as_array) else {
        return out;
    };
    for item in arr {
        if let Some(pair) = item.as_array() {
            if pair.len() >= 2 {
                if let (Some(sp), Some(v)) = (pair[0].as_u64(), pair[1].as_u64()) {
                    out.insert(sp as usize, v.min(127) as u8);
                }
            }
        }
    }
    out
}

fn parse_string_events(val: Option<&Value>, is_color: bool) -> BTreeMap<usize, String> {
    let mut out = BTreeMap::new();
    let Some(arr) = val.and_then(Value::as_array) else {
        return out;
    };
    for item in arr {
        if let Some(pair) = item.as_array() {
            if pair.len() >= 2 {
                if let (Some(sp), Some(s)) = (pair[0].as_u64(), pair[1].as_str()) {
                    if is_color {
                        if s.is_empty() {
                            out.insert(sp as usize, String::new());
                        } else if let Some(norm) = normalize_hex_color(s) {
                            out.insert(sp as usize, norm);
                        }
                    } else {
                        out.insert(sp as usize, s.to_string());
                    }
                }
            }
        }
    }
    out
}

/// Extracts a `<?rbt ... ?>` block from a raw `.tbt` comments string.
/// Returns clean user comments alongside parsed extended fields and any warnings.
pub fn extract(raw_comment: &str) -> ExtractedExtData {
    let norm = normalize_newlines(raw_comment);
    let Some(open_idx) = norm.find(OPEN_TAG) else {
        return ExtractedExtData {
            user_comment: norm,
            ..Default::default()
        };
    };

    let mut result = ExtractedExtData {
        has_block: true,
        ..Default::default()
    };

    // Strip up to 29 trailing newlines introduced before OPEN_TAG
    let prefix = &norm[..open_idx];
    let mut trimmed = prefix;
    let mut stripped = 0usize;
    while stripped < DEFAULT_PADDING_LINES + 1 && trimmed.ends_with('\n') {
        trimmed = &trimmed[..trimmed.len() - 1];
        stripped += 1;
    }
    result.user_comment = trimmed.to_string();

    let after_open = &norm[open_idx + OPEN_TAG.len()..];
    let Some(close_rel) = after_open.find(CLOSE_TAG) else {
        result
            .warnings
            .push("Found <?rbt header in Comments without a closing ?> tag. Extended data could not be parsed.".to_string());
        result.user_comment = norm;
        return result;
    };

    let json_slice = after_open[..close_rel].trim();
    let parsed: Value = match serde_json::from_str(json_slice) {
        Ok(v) => v,
        Err(e) => {
            result
                .warnings
                .push(format!("Could not parse <?rbt JSON payload: {e}"));
            return result;
        }
    };

    let Some(obj) = parsed.as_object() else {
        result
            .warnings
            .push("<?rbt payload is not a JSON object.".to_string());
        return result;
    };

    let known_top = ["v", "integrity", "meta", "sections", "tracks"];
    for (k, v) in obj {
        if !known_top.contains(&k.as_str()) {
            result.unknown_top.insert(k.clone(), v.clone());
        }
    }

    let ver = obj.get("v").and_then(Value::as_u64).unwrap_or(1);
    result.schema_version = ver;
    if ver > SCHEMA_VERSION {
        result.warnings.push(format!(
            "This file uses a newer Rabit extended format version (v{ver}). Known fields were loaded and unknown keys will be preserved."
        ));
    }

    if let Some(ig) = obj.get("integrity").and_then(Value::as_object) {
        let tracks = ig.get("tracks").and_then(Value::as_u64);
        let spaces = ig.get("spaces").and_then(Value::as_u64);
        let bars = ig.get("bars").and_then(Value::as_u64);
        let bar_hash = ig.get("bar_hash").and_then(Value::as_str);
        if let (Some(tracks), Some(spaces), Some(bars), Some(bar_hash)) =
            (tracks, spaces, bars, bar_hash)
        {
            result.stored_integrity = Some(IntegrityInfo {
                tracks: tracks as usize,
                spaces: spaces as usize,
                bars: bars as usize,
                bar_hash: bar_hash.to_string(),
            });
        }
    }

    if let Some(meta_obj) = obj.get("meta").and_then(Value::as_object) {
        let known_meta = ["year", "genre", "url", "copyright", "bpm_decimal", "notes"];
        for (k, v) in meta_obj {
            if !known_meta.contains(&k.as_str()) {
                result.meta.unknown.insert(k.clone(), v.clone());
            }
        }
        if let Some(y) = meta_obj.get("year") {
            result.meta.year = match y {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                _ => String::new(),
            };
        }
        if let Some(s) = meta_obj.get("genre").and_then(Value::as_str) {
            result.meta.genre = s.to_string();
        }
        if let Some(s) = meta_obj.get("url").and_then(Value::as_str) {
            result.meta.url = s.to_string();
        }
        if let Some(s) = meta_obj.get("copyright").and_then(Value::as_str) {
            result.meta.copyright = s.to_string();
        }
        if let Some(bpm) = meta_obj.get("bpm_decimal").and_then(Value::as_f64) {
            if bpm.is_finite() && (20.0..=500.0).contains(&bpm) {
                result.meta.bpm_decimal = Some(bpm);
            }
        }
        if let Some(s) = meta_obj.get("notes").and_then(Value::as_str) {
            result.meta.notes = s.to_string();
        }
    }

    if let Some(sec_arr) = obj.get("sections").and_then(Value::as_array) {
        for item in sec_arr {
            if let Some(so) = item.as_object() {
                let space = so.get("space").and_then(Value::as_u64).unwrap_or(0) as usize;
                let name = so
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if name.is_empty() {
                    continue;
                }
                let color = so
                    .get("color")
                    .and_then(Value::as_str)
                    .and_then(normalize_hex_color);
                result.sections.push(SongSection { space, name, color });
            }
        }
        result.sections.sort_by_key(|s| s.space);
    }

    if let Some(tracks_obj) = obj.get("tracks").and_then(Value::as_object) {
        let known_track = [
            "title",
            "subtitle",
            "color",
            "capo",
            "initial_cc7",
            "initial_cc11",
            "ui",
            "cc7",
            "cc7_sp",
            "cc11",
            "cc11_sp",
            "ds_delay",
            "titles",
            "colors",
        ];
        for (idx_str, val) in tracks_obj {
            let Ok(idx) = idx_str.parse::<usize>() else {
                continue;
            };
            let Some(to) = val.as_object() else {
                continue;
            };
            let mut tp = TrackExtPayload::default();
            for (k, v) in to {
                if !known_track.contains(&k.as_str()) {
                    tp.unknown.insert(k.clone(), v.clone());
                }
            }
            tp.title = to
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            tp.subtitle = to
                .get("subtitle")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            tp.color = to
                .get("color")
                .and_then(Value::as_str)
                .and_then(normalize_hex_color);
            tp.capo = to
                .get("capo")
                .and_then(Value::as_u64)
                .filter(|&c| c > 0)
                .map(|c| c.min(24) as u8);
            tp.initial_cc7 = to
                .get("initial_cc7")
                .and_then(Value::as_u64)
                .map(|v| v.min(127) as u8);
            tp.initial_cc11 = to
                .get("initial_cc11")
                .and_then(Value::as_u64)
                .map(|v| v.min(127) as u8);
            if let Some(ui_obj) = to.get("ui").and_then(Value::as_object) {
                tp.ui_collapsed = ui_obj.get("collapsed").and_then(Value::as_bool);
                tp.ui_hide_text = ui_obj.get("hide_text").and_then(Value::as_bool);
            }
            tp.cc7 = parse_cc_events(to.get("cc7"));
            tp.cc7_sp = parse_cc_events(to.get("cc7_sp"));
            tp.cc11 = parse_cc_events(to.get("cc11"));
            tp.cc11_sp = parse_cc_events(to.get("cc11_sp"));
            tp.delay_sp = to
                .get("ds_delay")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(crate::delay::DelayFx::from_json).collect())
                .unwrap_or_default();
            tp.titles = parse_string_events(to.get("titles"), false);
            tp.colors = parse_string_events(to.get("colors"), true);
            result.tracks.insert(idx, tp);
        }
    }

    result
}

/// Applies parsed extended data onto a freshly parsed `Song`.
pub fn apply_to_song(song: &mut Song, ext: ExtractedExtData) {
    song.metadata.comment = ext.user_comment;
    song.metadata.ext_meta = ext.meta;
    song.ext_unknown_top = ext.unknown_top;
    song.ext_schema_version = ext.schema_version;

    let max_space = song.plain_space_count;
    song.sections = ext
        .sections
        .into_iter()
        .map(|mut s| {
            s.space = s.space.min(max_space);
            s
        })
        .collect();

    for (ti, tp) in ext.tracks {
        if let Some(tr) = song.tracks.get_mut(ti) {
            tr.ext_title = tp.title;
            tr.ext_subtitle = tp.subtitle;
            tr.ext_color = tp.color;
            tr.capo = tp.capo;
            tr.initial_cc7 = tp.initial_cc7.filter(|&v| v != 127);
            tr.initial_cc11 = tp.initial_cc11.filter(|&v| v != 127);
            if let Some(collapsed) = tp.ui_collapsed {
                tr.ui_collapsed = collapsed;
            }
            if let Some(hide_text) = tp.ui_hide_text {
                tr.ui_hide_text = hide_text;
            }
            let tr_max_sp = tr.spaces.len().saturating_sub(1);
            tr.ext_cc7.clear();
            for (plain, v) in tp.cc7 {
                let sp = tr.plain_to_track_space(plain.min(max_space)).min(tr_max_sp);
                tr.ext_cc7.insert(sp, v.min(127));
            }
            for (sp, v) in tp.cc7_sp {
                tr.ext_cc7.insert(sp.min(tr_max_sp), v.min(127));
            }
            tr.ext_cc11.clear();
            for (plain, v) in tp.cc11 {
                let sp = tr.plain_to_track_space(plain.min(max_space)).min(tr_max_sp);
                tr.ext_cc11.insert(sp, v.min(127));
            }
            for (sp, v) in tp.cc11_sp {
                tr.ext_cc11.insert(sp.min(tr_max_sp), v.min(127));
            }
            tr.ext_delay = tp
                .delay_sp
                .into_iter()
                .map(|(sp, d)| (sp.min(tr_max_sp), d))
                .collect();
            tr.ext_titles = tp
                .titles
                .into_iter()
                .map(|(sp, s)| (sp.min(max_space), s))
                .collect();
            tr.ext_colors = tp
                .colors
                .into_iter()
                .map(|(sp, s)| (sp.min(max_space), s))
                .collect();
            tr.ext_unknown = tp.unknown;
        }
    }

    let status = if ext.has_block {
        verify_integrity(ext.stored_integrity.as_ref(), song)
    } else {
        IntegrityStatus::None
    };
    song.ext_integrity_status = status;
    song.ext_warnings = ext.warnings;
    if status == IntegrityStatus::Modified {
        song.ext_warnings.push(
            "This file's bar or track layout changed since its extended data was last saved (likely edited in TabIt). Timeline extended effects and section markers may have shifted."
                .to_string(),
        );
    }
}

fn build_track_json(tr: &Track) -> Option<Value> {
    let mut obj = tr.ext_unknown.clone();
    if let Some(t) = tr.ext_title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("title".to_string(), Value::String(t.to_string()));
    }
    if let Some(st) = tr.ext_subtitle.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("subtitle".to_string(), Value::String(st.to_string()));
    }
    if let Some(c) = tr.ext_color.as_deref().and_then(normalize_hex_color) {
        obj.insert("color".to_string(), Value::String(c));
    }
    if let Some(capo) = tr.capo.filter(|&c| c > 0) {
        obj.insert("capo".to_string(), Value::Number(capo.min(24).into()));
    }
    if let Some(cc7) = tr.initial_cc7.filter(|&v| v != 127) {
        obj.insert("initial_cc7".to_string(), Value::Number(cc7.min(127).into()));
    }
    if let Some(cc11) = tr.initial_cc11.filter(|&v| v != 127) {
        obj.insert("initial_cc11".to_string(), Value::Number(cc11.min(127).into()));
    }
    if !tr.ext_cc7.is_empty() {
        let mut anchor_arr: Vec<Value> = Vec::new();
        let mut sub_arr: Vec<Value> = Vec::new();
        for (&sp, &v) in &tr.ext_cc7 {
            let plain = tr.track_space_to_plain(sp);
            if tr.plain_to_track_space(plain) == sp {
                anchor_arr.push(Value::Array(vec![plain.into(), v.min(127).into()]));
            } else {
                sub_arr.push(Value::Array(vec![sp.into(), v.min(127).into()]));
            }
        }
        if !anchor_arr.is_empty() {
            obj.insert("cc7".to_string(), Value::Array(anchor_arr));
        }
        if !sub_arr.is_empty() {
            obj.insert("cc7_sp".to_string(), Value::Array(sub_arr));
        }
    }
    if !tr.ext_cc11.is_empty() {
        let mut anchor_arr: Vec<Value> = Vec::new();
        let mut sub_arr: Vec<Value> = Vec::new();
        for (&sp, &v) in &tr.ext_cc11 {
            let plain = tr.track_space_to_plain(sp);
            if tr.plain_to_track_space(plain) == sp {
                anchor_arr.push(Value::Array(vec![plain.into(), v.min(127).into()]));
            } else {
                sub_arr.push(Value::Array(vec![sp.into(), v.min(127).into()]));
            }
        }
        if !anchor_arr.is_empty() {
            obj.insert("cc11".to_string(), Value::Array(anchor_arr));
        }
        if !sub_arr.is_empty() {
            obj.insert("cc11_sp".to_string(), Value::Array(sub_arr));
        }
    }
    if !tr.ext_delay.is_empty() {
        let arr = tr.ext_delay.iter().map(|(&sp, d)| d.to_json(sp)).collect();
        obj.insert("ds_delay".to_string(), Value::Array(arr));
    }
    if !tr.ext_titles.is_empty() {
        let arr: Vec<Value> = tr
            .ext_titles
            .iter()
            .map(|(&sp, s)| Value::Array(vec![sp.into(), Value::String(s.clone())]))
            .collect();
        obj.insert("titles".to_string(), Value::Array(arr));
    }
    if !tr.ext_colors.is_empty() {
        let arr: Vec<Value> = tr
            .ext_colors
            .iter()
            .map(|(&sp, s)| Value::Array(vec![sp.into(), Value::String(s.clone())]))
            .collect();
        obj.insert("colors".to_string(), Value::Array(arr));
    }
    if obj.is_empty() {
        None
    } else {
        Some(Value::Object(obj))
    }
}

/// Builds the JSON payload value for a song, or `None` if no extended data is used
/// (so the saved file reverts cleanly to classic `.tbt`).
pub fn build_payload_value(song: &Song) -> Option<Value> {
    let mut meta_obj = song.metadata.ext_meta.unknown.clone();
    let em = &song.metadata.ext_meta;
    let year_trim = em.year.trim();
    if !year_trim.is_empty() {
        if let Ok(n) = year_trim.parse::<i64>() {
            meta_obj.insert("year".to_string(), Value::Number(n.into()));
        } else {
            meta_obj.insert("year".to_string(), Value::String(year_trim.to_string()));
        }
    }
    if !em.genre.trim().is_empty() {
        meta_obj.insert("genre".to_string(), Value::String(em.genre.trim().to_string()));
    }
    if !em.url.trim().is_empty() {
        meta_obj.insert("url".to_string(), Value::String(em.url.trim().to_string()));
    }
    if !em.copyright.trim().is_empty() {
        meta_obj.insert(
            "copyright".to_string(),
            Value::String(em.copyright.trim().to_string()),
        );
    }
    if let Some(bpm) = em.bpm_decimal {
        if bpm.is_finite() && (20.0..=500.0).contains(&bpm) {
            if let Some(num) = serde_json::Number::from_f64(bpm) {
                meta_obj.insert("bpm_decimal".to_string(), Value::Number(num));
            }
        }
    }
    if !em.notes.trim().is_empty() {
        meta_obj.insert("notes".to_string(), Value::String(em.notes.trim().to_string()));
    }

    let mut sections_arr = Vec::new();
    let mut sorted_sections = song.sections.clone();
    sorted_sections.sort_by_key(|s| s.space);
    for sec in sorted_sections {
        if sec.name.trim().is_empty() {
            continue;
        }
        let mut so = Map::new();
        so.insert("space".to_string(), sec.space.into());
        so.insert("name".to_string(), Value::String(sec.name.trim().to_string()));
        if let Some(c) = sec.color.as_deref().and_then(normalize_hex_color) {
            so.insert("color".to_string(), Value::String(c));
        }
        sections_arr.push(Value::Object(so));
    }

    let mut tracks_obj = Map::new();
    for (idx, tr) in song.tracks.iter().enumerate() {
        if let Some(tv) = build_track_json(tr) {
            tracks_obj.insert(idx.to_string(), tv);
        }
    }

    let has_content = !meta_obj.is_empty()
        || !sections_arr.is_empty()
        || !tracks_obj.is_empty()
        || !song.ext_unknown_top.is_empty();
    if !has_content {
        return None;
    }

    let mut root = song.ext_unknown_top.clone();
    root.insert(
        "v".to_string(),
        Value::Number(song.ext_schema_version.max(SCHEMA_VERSION).into()),
    );

    let ig = compute_song_integrity(song);
    let mut ig_obj = Map::new();
    ig_obj.insert("tracks".to_string(), ig.tracks.into());
    ig_obj.insert("spaces".to_string(), ig.spaces.into());
    ig_obj.insert("bars".to_string(), ig.bars.into());
    ig_obj.insert("bar_hash".to_string(), Value::String(ig.bar_hash));
    root.insert("integrity".to_string(), Value::Object(ig_obj));

    if !meta_obj.is_empty() {
        root.insert("meta".to_string(), Value::Object(meta_obj));
    }
    if !sections_arr.is_empty() {
        root.insert("sections".to_string(), Value::Array(sections_arr));
    }
    if !tracks_obj.is_empty() {
        root.insert("tracks".to_string(), Value::Object(tracks_obj));
    }

    Some(Value::Object(root))
}

/// Estimates the final encoded `.tbt` comments byte count for UI budget display.
pub fn estimate_comment_bytes(song: &Song) -> usize {
    match encode_comment_for_save(song) {
        Ok(s) => s.len(),
        Err(_) => MAX_COMMENT_BYTES + 1,
    }
}

/// Produces the final `.tbt` comment string ready for `write_pascal2`.
/// If the song uses no extended fields, returns the plain user comment (classic `.tbt`).
pub fn encode_comment_for_save(song: &Song) -> Result<String, String> {
    let clean_comment = extract(&song.metadata.comment).user_comment;
    let trimmed_user = clean_comment.replace('\n', "\r\n");

    let Some(payload) = build_payload_value(song) else {
        return Ok(trimmed_user);
    };

    let assemble = |json_str: &str, pad_lines: usize| -> String {
        let escaped = escape_json_ascii(json_str);
        let pad = if trimmed_user.is_empty() {
            "\r\n".repeat(pad_lines)
        } else {
            "\r\n".repeat(pad_lines + 1)
        };
        format!("{trimmed_user}{pad}{OPEN_TAG}\r\n{escaped}\r\n{CLOSE_TAG}")
    };

    // 1. Try pretty-printed JSON with full 28 blank lines of padding
    let pretty = serde_json::to_string_pretty(&payload)
        .map_err(|e| format!("Failed to serialize extended data: {e}"))?;
    let candidate = assemble(&pretty, DEFAULT_PADDING_LINES);
    if candidate.len() <= MAX_COMMENT_BYTES {
        return Ok(candidate);
    }

    // 2. Fallback: compact JSON with progressively smaller padding down to 1 blank line
    let compact = serde_json::to_string(&payload)
        .map_err(|e| format!("Failed to serialize extended data: {e}"))?;
    for pad in [DEFAULT_PADDING_LINES, 8, 2, 1] {
        let c = assemble(&compact, pad);
        if c.len() <= MAX_COMMENT_BYTES {
            return Ok(c);
        }
    }

    Err(format!(
        "Extended song data plus comments exceeds TabIt's 65,535-byte Comments limit ({} bytes). Shorten comments or thin out automation events before saving.",
        assemble(&compact, 1).len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_hash_is_deterministic() {
        let h1 = compute_bar_hash(3, 256, &[0, 16, 32, 48]);
        let h2 = compute_bar_hash(3, 256, &[0, 16, 32, 48]);
        assert_eq!(h1, h2);
        assert!(h1.starts_with("fnv1a:"));
        assert_eq!(h1.len(), 14);
    }

    #[test]
    fn ascii_escape_blocks_close_tag_and_unicode() {
        let raw = r#"{"title":"Rock ?> 🎸"}"#;
        let esc = escape_json_ascii(raw);
        assert!(!esc.contains("?>"));
        assert!(esc.contains("\\u003e"));
        assert!(esc.is_ascii());
    }

    #[test]
    fn classic_song_omits_rbt_block() {
        let song = Song::blank(16, 4);
        assert!(build_payload_value(&song).is_none());
    }

    #[test]
    fn roundtrip_extended_block() {
        let mut song = Song::blank(16, 4);
        song.metadata.comment = "Hello TabIt".to_string();
        song.metadata.ext_meta.year = "2026".to_string();
        song.metadata.ext_meta.genre = "Prog Rock".to_string();
        song.metadata.ext_meta.bpm_decimal = Some(124.5);
        song.sections.push(SongSection {
            space: 0,
            name: "Intro".to_string(),
            color: Some("#38D9C0".to_string()),
        });
        song.tracks[0].ext_title = Some("Lead Strat".to_string());
        song.tracks[0].initial_cc7 = Some(108);
        song.tracks[0].ext_cc7.insert(16, 92);
        song.tracks[0].ext_cc11.insert(32, 80);
        song.tracks[0].ext_titles.insert(32, "Heavy".to_string());
        song.tracks[0].ext_colors.insert(32, "#FF6B35".to_string());

        let encoded = encode_comment_for_save(&song).unwrap();
        assert!(encoded.contains(OPEN_TAG));
        assert!(encoded.contains(CLOSE_TAG));
        assert!(encoded.is_ascii());

        let ext = extract(&encoded);
        assert!(ext.has_block);
        assert_eq!(ext.user_comment, "Hello TabIt");
        assert_eq!(ext.meta.year, "2026");
        assert_eq!(ext.meta.bpm_decimal, Some(124.5));
        assert_eq!(ext.sections.len(), 1);
        assert_eq!(ext.tracks[&0].cc7.get(&16), Some(&92));
        assert_eq!(ext.tracks[&0].cc11.get(&32), Some(&80));
        assert_eq!(ext.tracks[&0].titles.get(&32).map(String::as_str), Some("Heavy"));
        assert_eq!(ext.tracks[&0].colors.get(&32).map(String::as_str), Some("#FF6B35"));
    }

    #[test]
    fn roundtrip_atr_extended_cc() {
        use crate::model::{AtrRatio, TrackSpace};
        let mut song = Song::blank(16, 1);
        let ratio = AtrRatio { den: 1, num: 3 };
        let expanded = vec![
            TrackSpace {
                atr: Some(ratio),
                ..TrackSpace::default()
            };
            15
        ];
        song.tracks[0].spaces.splice(0..5, expanded);
        for i in 0..15 {
            song.tracks[0].ext_cc7.insert(i, (i * 8) as u8);
            song.tracks[0].ext_cc11.insert(i, (120 - i * 8) as u8);
        }
        let encoded = encode_comment_for_save(&song).unwrap();
        let ext = extract(&encoded);
        assert_eq!(ext.tracks[&0].cc7.len(), 5);
        assert_eq!(ext.tracks[&0].cc7_sp.len(), 10);
        assert_eq!(ext.tracks[&0].cc11.len(), 5);
        assert_eq!(ext.tracks[&0].cc11_sp.len(), 10);
        let mut reloaded = Song::blank(16, 1);
        reloaded.tracks[0].spaces.splice(
            0..5,
            vec![
                TrackSpace {
                    atr: Some(ratio),
                    ..TrackSpace::default()
                };
                15
            ],
        );
        apply_to_song(&mut reloaded, ext);
        for i in 0..15 {
            assert_eq!(reloaded.tracks[0].ext_cc7.get(&i), Some(&((i * 8) as u8)));
            assert_eq!(
                reloaded.tracks[0].ext_cc11.get(&i),
                Some(&((120 - i * 8) as u8))
            );
        }
    }
}
