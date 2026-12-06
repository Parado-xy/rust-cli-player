//! Equalizer preset import for JSON arrays, legacy preset files, binary `PaP\x01` blobs,
//! and SQLite preset catalogs.

use super::band::{Band, FilterKind};
use super::engine::BandSetting;
use super::preset::{decode_pap1_blob_auto, graphic_band_q, DecodedPreset, PresetDecodeError, Q};
use rusqlite::{params, Connection, OpenFlags};
use serde::Deserialize;
use std::fmt;
use std::io::Read;
use std::path::Path;

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const PAP1_MAGIC: &[u8; 4] = b"PaP\x01";

/// An imported equalizer preset with its display name and origin label.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedPreset {
    pub name: String,
    pub source: String,
    pub preset: DecodedPreset,
}

#[derive(Debug)]
pub enum ImportError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Sqlite(rusqlite::Error),
    Decode(PresetDecodeError),
    InvalidBand(String),
    UnsupportedFormat(String),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Json(e) => write!(f, "JSON parse error: {e}"),
            Self::Sqlite(e) => write!(f, "SQLite error: {e}"),
            Self::Decode(e) => write!(f, "binary preset decode error: {e}"),
            Self::InvalidBand(msg) => write!(f, "invalid band definition: {msg}"),
            Self::UnsupportedFormat(path) => write!(f, "unsupported preset format: {path}"),
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Json(e) => Some(e),
            Self::Sqlite(e) => Some(e),
            Self::Decode(e) => Some(e),
            Self::InvalidBand(_) | Self::UnsupportedFormat(_) => None,
        }
    }
}

impl From<std::io::Error> for ImportError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for ImportError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

impl From<rusqlite::Error> for ImportError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

impl From<PresetDecodeError> for ImportError {
    fn from(e: PresetDecodeError) -> Self {
        Self::Decode(e)
    }
}

#[derive(Deserialize)]
struct JsonPreset {
    name: String,
    #[serde(default)]
    preamp: f32,
    #[serde(default)]
    parametric: bool,
    #[serde(default)]
    bands: Vec<JsonBand>,
}

#[derive(Deserialize)]
struct JsonBand {
    #[serde(rename = "type")]
    filter_type: i32,
    #[serde(default)]
    channels: i32,
    frequency: f32,
    #[serde(default)]
    q: f32,
    #[serde(default)]
    gain: f32,
}

fn path_label(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}

fn path_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path_label(path))
}

fn default_q_for_type(raw_type: i32, default_graphic_q: f32) -> f32 {
    match raw_type {
        0 => 0.8,
        1 => 0.6,
        2 => default_graphic_q,
        _ => Q,
    }
}

fn convert_json_preset(raw: JsonPreset, source: &str) -> Result<NamedPreset, ImportError> {
    let graphic_count = raw.bands.iter().filter(|b| b.filter_type == 2).count();
    let default_graphic_q = if graphic_count > 0 {
        graphic_band_q(graphic_count)
    } else {
        Q
    };

    let mut bands = Vec::with_capacity(raw.bands.len());
    for (idx, b) in raw.bands.into_iter().enumerate() {
        if FilterKind::from_raw(b.filter_type).is_none() {
            return Err(ImportError::InvalidBand(format!(
                "band {idx} has unknown filter type {}",
                b.filter_type
            )));
        }
        if !b.frequency.is_finite() || b.frequency.round() <= 0.0 {
            return Err(ImportError::InvalidBand(format!(
                "band {idx} has invalid frequency {}",
                b.frequency
            )));
        }
        if !b.gain.is_finite() {
            return Err(ImportError::InvalidBand(format!(
                "band {idx} has non-finite gain"
            )));
        }
        let q = if b.q.is_finite() && b.q > 0.0 {
            b.q
        } else {
            default_q_for_type(b.filter_type, default_graphic_q)
        };
        bands.push(BandSetting {
            band: Band {
                frequency: b.frequency.round() as i32,
                q,
                r#type: b.filter_type,
                channels: b.channels,
            },
            gain_db: b.gain,
        });
    }

    let preamp_db = if raw.preamp.is_finite() {
        raw.preamp
    } else {
        0.0
    };

    Ok(NamedPreset {
        name: raw.name,
        source: source.to_owned(),
        preset: DecodedPreset {
            parametric: raw.parametric,
            preamp_db,
            bands,
        },
    })
}

/// Parse a JSON preset array (or single JSON preset object) into [`NamedPreset`] entries.
/// Supports both graphic (`parametric: false`) and parametric (`parametric: true`) presets.
pub fn parse_json_presets(json: &str, source: &str) -> Result<Vec<NamedPreset>, ImportError> {
    let trimmed = json.trim_start_matches('\u{feff}').trim();
    let raw_presets: Vec<JsonPreset> = if trimmed.starts_with('{') {
        vec![serde_json::from_str::<JsonPreset>(trimmed)?]
    } else {
        serde_json::from_str::<Vec<JsonPreset>>(trimmed)?
    };
    raw_presets
        .into_iter()
        .map(|raw| convert_json_preset(raw, source))
        .collect()
}

/// Load a JSON preset file from disk.
pub fn load_json_presets(path: &Path) -> Result<Vec<NamedPreset>, ImportError> {
    let text = std::fs::read_to_string(path)?;
    let source = path_label(path);
    parse_json_presets(&text, &source)
}

/// Load a legacy `.pa-eq-preset` file (JSON array or raw `PaP\x01` payload).
pub fn load_legacy_presets(path: &Path) -> Result<Vec<NamedPreset>, ImportError> {
    let bytes = std::fs::read(path)?;
    let source = path_label(path);
    if bytes.starts_with(PAP1_MAGIC) {
        let preset = decode_pap1_blob_auto(&bytes)?;
        return Ok(vec![NamedPreset {
            name: path_stem(path),
            source,
            preset,
        }]);
    }
    let text = String::from_utf8(bytes)
        .map_err(|e| ImportError::UnsupportedFormat(format!("{}: {e}", path.display())))?;
    parse_json_presets(&text, &source)
}

fn open_sqlite_readonly(db_path: &Path) -> Result<Connection, ImportError> {
    Ok(Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?)
}

fn escape_like_pattern(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 2);
    out.push('%');
    for ch in query.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('%');
    out
}

/// Return the total number of presets stored in a SQLite `eq_presets` catalog.
pub fn count_sqlite_presets(db_path: &Path) -> Result<usize, ImportError> {
    let conn = open_sqlite_readonly(db_path)?;
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM eq_presets", [], |row| row.get(0))?;
    Ok(count.max(0) as usize)
}

/// Search a SQLite `eq_presets` catalog of `PaP\x01` blobs by case-insensitive substring
/// on `name` or `meta`, returning up to `limit` decoded presets.
pub fn search_sqlite_presets(
    db_path: &Path,
    query: &str,
    limit: usize,
) -> Result<Vec<NamedPreset>, ImportError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let conn = open_sqlite_readonly(db_path)?;
    let fallback_source = path_label(db_path);
    let trimmed = query.trim();
    let sql_limit = i64::try_from(limit).unwrap_or(i64::MAX);

    let mut rows_out = Vec::new();
    if trimmed.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT name, COALESCE(meta, ''), data_blob FROM eq_presets ORDER BY _id ASC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![sql_limit], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        for row in rows {
            let (name, meta, blob) = row?;
            let preset = decode_pap1_blob_auto(&blob)?;
            let source = if meta.is_empty() {
                fallback_source.clone()
            } else {
                meta
            };
            rows_out.push(NamedPreset {
                name,
                source,
                preset,
            });
        }
    } else {
        let pattern = escape_like_pattern(trimmed);
        let mut stmt = conn.prepare(
            "SELECT name, COALESCE(meta, ''), data_blob FROM eq_presets \
             WHERE name LIKE ?1 ESCAPE '\\' OR meta LIKE ?1 ESCAPE '\\' \
             ORDER BY name COLLATE NOCASE ASC, _id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, sql_limit], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        for row in rows {
            let (name, meta, blob) = row?;
            let preset = decode_pap1_blob_auto(&blob)?;
            let source = if meta.is_empty() {
                fallback_source.clone()
            } else {
                meta
            };
            rows_out.push(NamedPreset {
                name,
                source,
                preset,
            });
        }
    }
    Ok(rows_out)
}

/// Auto-detect and load presets from a JSON file, legacy `.pa-eq-preset` file,
/// SQLite `.db` catalog, or raw `PaP\x01` binary file.
pub fn load_presets_from_path(path: &Path) -> Result<Vec<NamedPreset>, ImportError> {
    let mut file = std::fs::File::open(path)?;
    let mut header = [0_u8; 32];
    let n = file.read(&mut header)?;
    let head = &header[..n];

    if head.starts_with(SQLITE_MAGIC) {
        return search_sqlite_presets(path, "", usize::MAX);
    }
    if head.starts_with(PAP1_MAGIC) {
        let blob = std::fs::read(path)?;
        let preset = decode_pap1_blob_auto(&blob)?;
        return Ok(vec![NamedPreset {
            name: path_stem(path),
            source: path_label(path),
            preset,
        }]);
    }

    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("pa-eq-preset") => return load_legacy_presets(path),
        Some("json") => return load_json_presets(path),
        Some("db" | "sqlite" | "sqlite3") => return search_sqlite_presets(path, "", usize::MAX),
        _ => {}
    }

    let stripped = head.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(head);
    if let Some(&first) = stripped.iter().find(|b| !b.is_ascii_whitespace()) {
        if first == b'[' || first == b'{' {
            return load_json_presets(path);
        }
    }

    Err(ImportError::UnsupportedFormat(path.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eq::engine::Equalizer;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(tag: &str, ext: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "rust_cli_player_import_{tag}_{}_{nanos}.{ext}",
            std::process::id()
        ))
    }

    fn make_pap1_blob(parametric: bool, preamp_db: f32) -> Vec<u8> {
        let mut blob = Vec::new();
        blob.extend_from_slice(PAP1_MAGIC);
        let hdr = ((parametric as u32) << 16) | 2_u32;
        blob.extend_from_slice(&hdr.to_le_bytes());
        blob.extend_from_slice(&preamp_db.to_le_bytes());
        // Band 0: LowPass tone band (12 bytes)
        blob.extend_from_slice(&0x0000_0000_u32.to_le_bytes());
        blob.extend_from_slice(&0.0_f32.to_le_bytes());
        blob.extend_from_slice(&90_u32.to_le_bytes());
        // Band 1: Peaking band with explicit Q (20 bytes)
        blob.extend_from_slice(&0x0000_7003_u32.to_le_bytes());
        blob.extend_from_slice(&4.5_f32.to_le_bytes());
        blob.extend_from_slice(&1000_u32.to_le_bytes());
        blob.extend_from_slice(&1.41_f32.to_le_bytes());
        blob.extend_from_slice(&0xff11_2233_u32.to_le_bytes());
        blob
    }

    #[test]
    fn parse_synthetic_graphic_and_parametric_json() {
        let json = r#"[
            {
                "name": "Warm Graphic",
                "preamp": -2.5,
                "parametric": false,
                "bands": [
                    { "type": 0, "channels": 0, "frequency": 90, "q": 0.0, "gain": 0.0 },
                    { "type": 1, "channels": 0, "frequency": 10000, "q": 0.0, "gain": 0.0 },
                    { "type": 2, "channels": 0, "frequency": 62, "q": 0.0, "gain": 3.5 },
                    { "type": 2, "channels": 0, "frequency": 1000, "q": 0.0, "gain": -1.25 }
                ]
            },
            {
                "name": "Vocal Parametric",
                "preamp": -1.0,
                "parametric": true,
                "bands": [
                    { "type": 3, "channels": 1, "frequency": 2500, "q": 1.8, "gain": 4.0 },
                    { "type": 4, "channels": 0, "frequency": 105, "q": 0.71, "gain": -2.0 }
                ]
            }
        ]"#;

        let presets = parse_json_presets(json, "synthetic.json").unwrap();
        assert_eq!(presets.len(), 2);

        let g = &presets[0];
        assert_eq!(g.name, "Warm Graphic");
        assert_eq!(g.source, "synthetic.json");
        assert!(!g.preset.parametric);
        assert!((g.preset.preamp_db - (-2.5)).abs() < 1e-6);
        assert_eq!(g.preset.bands.len(), 4);
        assert!((g.preset.bands[0].band.q - 0.8).abs() < 1e-6);
        assert!((g.preset.bands[1].band.q - 0.6).abs() < 1e-6);
        assert!((g.preset.bands[2].band.q - graphic_band_q(2)).abs() < 1e-6);
        assert!((g.preset.bands[2].gain_db - 3.5).abs() < 1e-6);

        let p = &presets[1];
        assert_eq!(p.name, "Vocal Parametric");
        assert!(p.preset.parametric);
        assert_eq!(p.preset.bands[0].band.r#type, 3);
        assert_eq!(p.preset.bands[0].band.channels, 1);
        assert_eq!(p.preset.bands[0].band.frequency, 2500);
        assert!((p.preset.bands[0].band.q - 1.8).abs() < 1e-6);
        assert_eq!(p.preset.bands[1].band.r#type, 4);

        // Verify both presets can be applied cleanly to the DSP engine.
        let mut eq = Equalizer::new(48_000, 2);
        eq.apply_preset(&g.preset).unwrap();
        eq.apply_preset(&p.preset).unwrap();
    }

    #[test]
    fn parse_json_rejects_invalid_band_type_or_frequency() {
        let bad_type = r#"[{"name":"Bad","bands":[{"type":99,"frequency":1000,"q":1.0,"gain":0.0}]}]"#;
        assert!(matches!(
            parse_json_presets(bad_type, "bad.json"),
            Err(ImportError::InvalidBand(_))
        ));

        let bad_freq = r#"[{"name":"Bad","bands":[{"type":3,"frequency":0,"q":1.0,"gain":0.0}]}]"#;
        assert!(matches!(
            parse_json_presets(bad_freq, "bad.json"),
            Err(ImportError::InvalidBand(_))
        ));
    }

    #[test]
    fn load_synthetic_sqlite_and_raw_pap1_via_unified_loader() {
        let db_path = temp_path("catalog", "db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute(
                "CREATE TABLE eq_presets (
                    _id INTEGER PRIMARY KEY,
                    name TEXT,
                    meta TEXT,
                    parametric INTEGER,
                    data_blob BLOB
                )",
                [],
            )
            .unwrap();
            let blob_a = make_pap1_blob(true, -3.0);
            let blob_b = make_pap1_blob(false, 0.0);
            conn.execute(
                "INSERT INTO eq_presets (name, meta, parametric, data_blob) VALUES (?1, ?2, ?3, ?4)",
                params!["HD 650", "Lab A", 1, blob_a],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO eq_presets (name, meta, parametric, data_blob) VALUES (?1, ?2, ?3, ?4)",
                params!["K702", "Lab B", 0, blob_b],
            )
            .unwrap();
        }

        assert_eq!(count_sqlite_presets(&db_path).unwrap(), 2);
        let hits = search_sqlite_presets(&db_path, "hd 650", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "HD 650");
        assert_eq!(hits[0].source, "Lab A");
        assert!(hits[0].preset.parametric);
        assert!((hits[0].preset.preamp_db - (-3.0)).abs() < 1e-6);

        let all = load_presets_from_path(&db_path).unwrap();
        assert_eq!(all.len(), 2);
        let _ = std::fs::remove_file(&db_path);

        let pap_path = temp_path("single", "bin");
        std::fs::write(&pap_path, make_pap1_blob(true, -1.25)).unwrap();
        let loaded = load_presets_from_path(&pap_path).unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].preset.parametric);
        assert!((loaded[0].preset.preamp_db - (-1.25)).abs() < 1e-6);
        let _ = std::fs::remove_file(&pap_path);
    }

    #[test]
    fn real_community_json_and_legacy_presets_if_present() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/EQ-presets/community/PA-CEQ-3.01");

        let graphic_path = base.join("PA-CEQ-3.01-graphic.json");
        if graphic_path.exists() {
            let presets = load_presets_from_path(&graphic_path).unwrap();
            assert_eq!(presets.len(), 1);
            assert_eq!(presets[0].name, "PA-CEQ 3.0");
            assert!(!presets[0].preset.parametric);
            assert_eq!(presets[0].preset.bands.len(), 12);
            let mut eq = Equalizer::new(48_000, 2);
            eq.apply_preset(&presets[0].preset).unwrap();
        }

        let parametric_path = base.join("PA-CEQ-3.01-parametric.json");
        if parametric_path.exists() {
            let presets = load_presets_from_path(&parametric_path).unwrap();
            assert_eq!(presets.len(), 1);
            assert_eq!(presets[0].name, "PA-CEQ 3 Parametric");
            assert!(presets[0].preset.parametric);
            assert_eq!(presets[0].preset.bands.len(), 8);
            let mut eq = Equalizer::new(48_000, 2);
            eq.apply_preset(&presets[0].preset).unwrap();
        }

        let legacy_path = base.join("PA-CEQ-3.01-legacy.pa-eq-preset");
        if legacy_path.exists() {
            let presets = load_legacy_presets(&legacy_path).unwrap();
            assert_eq!(presets.len(), 1);
            assert_eq!(presets[0].name, "PA-CEQ 3 Parametric");
            assert!(presets[0].preset.parametric);
            assert_eq!(presets[0].preset.bands.len(), 8);
            let unified = load_presets_from_path(&legacy_path).unwrap();
            assert_eq!(unified, presets);
        }
    }

    #[test]
    fn real_sqlite_catalog_if_present() {
        let db_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/EQ-presets/official/auto_eq.db");
        if !db_path.exists() {
            return;
        }
        let total = count_sqlite_presets(&db_path).unwrap();
        assert_eq!(total, 20_531);

        assert!(search_sqlite_presets(&db_path, "Salnotes", 0).unwrap().is_empty());

        let hits = search_sqlite_presets(&db_path, "Salnotes Zero", 10).unwrap();
        assert!(!hits.is_empty());
        assert!(hits.len() <= 10);
        let mut eq = Equalizer::new(48_000, 2);
        for item in &hits {
            assert!(!item.name.is_empty());
            assert!(!item.source.is_empty());
            assert!(!item.preset.bands.is_empty());
            eq.apply_preset(&item.preset).unwrap();
        }

        let all = load_presets_from_path(&db_path).unwrap();
        assert_eq!(all.len(), 20_531);
    }

    #[test]
    fn parse_single_json_object_and_reject_unsupported_file() {
        let single = r#"{"name":"Solo","preamp":1.0,"parametric":true,"bands":[{"type":3,"frequency":1000,"q":1.2,"gain":2.5}]}"#;
        let parsed = parse_json_presets(single, "solo.json").unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "Solo");
        assert!(parsed[0].preset.parametric);

        let bad_path = temp_path("unknown", "txt");
        std::fs::write(&bad_path, b"not a preset format").unwrap();
        assert!(matches!(
            load_presets_from_path(&bad_path),
            Err(ImportError::UnsupportedFormat(_))
        ));
        let _ = std::fs::remove_file(&bad_path);
    }
}
