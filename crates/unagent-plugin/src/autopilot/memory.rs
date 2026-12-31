use bevy::prelude::*;
use std::collections::{HashMap, HashSet};
use unagent_core::{InvestigatorMemorySummary, RoomMemorySummary};
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;
use unlight_core::resources::light_grid::LightGrid;
use unspatial_core::orientation::Orientation;
use unspatial_core::position::Position;

#[derive(Clone, Debug)]
pub(crate) struct RoomMemory {
    pub(crate) name: String,
    pub(crate) visits: u32,
    pub(crate) dwell_secs: f32,
    pub(crate) min_temp_c: Option<f32>,
    pub(crate) max_temp_c: Option<f32>,
    pub(crate) max_emf: Option<f32>,
    pub(crate) glitch_seen: bool,
    #[allow(dead_code)]
    pub(crate) non_orb_evidence_seen: bool,
    pub(crate) anchor_pos: Position,
}

#[derive(Clone, Debug)]
pub(crate) struct KnownObject {
    #[allow(dead_code)]
    pub(crate) entity_bits: u64,
    #[allow(dead_code)]
    pub(crate) entity: Entity,
    #[allow(dead_code)]
    pub(crate) pos: Position,
    #[allow(dead_code)]
    pub(crate) kind: String,
    #[allow(dead_code)]
    pub(crate) is_open: Option<bool>,
    #[allow(dead_code)]
    pub(crate) is_on: Option<bool>,
    #[allow(dead_code)]
    pub(crate) stair_offset: Option<i32>,
    #[allow(dead_code)]
    pub(crate) orientation: Option<Orientation>,
}

/// Summary memory container mirrored by Theo v3 onto `AutopilotState` for `/autopilot`.
#[derive(Default)]
pub(crate) struct InvestigatorMemory {
    pub(crate) visited_rooms: HashMap<String, RoomMemory>,
    pub(crate) known_doors: HashMap<u64, KnownObject>,
    pub(crate) known_switches: HashMap<u64, KnownObject>,
    pub(crate) known_breakers: HashMap<u64, KnownObject>,
    pub(crate) known_hiding_spots: HashMap<u64, KnownObject>,
    pub(crate) known_van_entry: Option<(Entity, Position)>,
    pub(crate) explored_tiles: HashSet<[i32; 3]>,
    pub(crate) confirmed_evidence: Vec<String>,
    pub(crate) confirmed_evidences: HashSet<Evidence>,
    #[allow(dead_code)]
    pub(crate) self_confirmed_evidences: HashSet<Evidence>,
    pub(crate) deduced_ghost: Option<GhostType>,
    pub(crate) possible_ghosts_count: usize,
    pub(crate) repellent_crafted: bool,
    pub(crate) ghost_expelled: bool,
    pub(crate) breach_room: Option<String>,
    #[allow(dead_code)]
    pub(crate) sighted_breach_room: Option<String>,
    pub(crate) mission_phase: String,
    pub(crate) recent_danger_events: Vec<String>,
}

impl InvestigatorMemory {
    pub(crate) fn to_summary(&self) -> InvestigatorMemorySummary {
        let mut visited_rooms: Vec<RoomMemorySummary> = self
            .visited_rooms
            .values()
            .map(|r| RoomMemorySummary {
                name: r.name.clone(),
                visits: r.visits,
                dwell_secs: r.dwell_secs,
                min_temp_c: r.min_temp_c,
                max_temp_c: r.max_temp_c,
                max_emf: r.max_emf,
                glitch_seen: r.glitch_seen,
                anchor_pos: [r.anchor_pos.x, r.anchor_pos.y, r.anchor_pos.z],
            })
            .collect();
        visited_rooms.sort_by(|a, b| a.name.cmp(&b.name));

        InvestigatorMemorySummary {
            visited_rooms,
            known_doors_count: self.known_doors.len(),
            known_switches_count: self.known_switches.len(),
            known_hiding_spots_count: self.known_hiding_spots.len(),
            known_van_entry: self.known_van_entry.map(|(_, p)| [p.x, p.y, p.z]),
            explored_tiles_count: self.explored_tiles.len(),
            confirmed_evidence: self.confirmed_evidence.clone(),
            recent_danger_events: self.recent_danger_events.clone(),
            deduced_ghost: self.deduced_ghost.map(|g| g.name().to_string()),
            confirmed_evidences: {
                let mut v: Vec<String> = self
                    .confirmed_evidences
                    .iter()
                    .map(|e| e.name().to_string())
                    .collect();
                v.sort();
                v
            },
            repellent_crafted: self.repellent_crafted,
            ghost_expelled: self.ghost_expelled,
            possible_ghosts_count: self.possible_ghosts_count,
        }
    }
}

/// Extract Celsius temperature from thermometer status text, ignoring ambient flashlight lines.
pub(crate) fn parse_temperature_c(status_text: &str) -> Option<f32> {
    let lower = status_text.to_ascii_lowercase();
    if !lower.contains("temperature") && !lower.contains("thermometer") {
        return None;
    }

    let search_slice = if let Some(idx) = lower.find("temperature:") {
        &status_text[idx + "temperature:".len()..]
    } else {
        status_text
    };

    for marker in ["ºC", "°C", "ºc", "°c"] {
        if let Some(pos) = search_slice.find(marker) {
            let before = search_slice[..pos].trim_end_matches([' ', '\t', ']', '>', '<']);
            if let Some(val) = extract_trailing_float(before) {
                return Some(val);
            }
        }
    }

    // Fallback for unit-less strings like "Temperature: -2.3"
    if let Some(idx) = lower.find("temperature:") {
        let after = status_text[idx + "temperature:".len()..].trim();
        let token = after
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+');
        if token.chars().any(|c| c.is_ascii_digit())
            && let Ok(val) = token.parse::<f32>()
            && val.is_finite()
        {
            return Some(val);
        }
    }

    None
}

/// Extract EMF level or milligauss reading from EMF meter status text.
pub(crate) fn parse_emf_level(status_text: &str) -> Option<f32> {
    let lower = status_text.to_ascii_lowercase();
    if !lower.contains("emf") && !(lower.contains("reading:") && lower.contains("mg")) {
        return None;
    }

    // Check explicit EMF level tags like "EMF: 5", "EMF Level 3", ">[EMF5]<"
    let mut scan_from = 0;
    while let Some(rel) = lower[scan_from..].find("emf") {
        let after_idx = scan_from + rel + 3;
        let rest = lower[after_idx..].trim_start_matches([':', ' ', '\t']);
        let rest = rest
            .strip_prefix("level")
            .map(|s| s.trim_start())
            .unwrap_or(rest);
        let digits: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        if digits.chars().any(|c| c.is_ascii_digit())
            && let Ok(val) = digits.parse::<f32>()
            && val.is_finite()
        {
            return Some(val);
        }
        scan_from = after_idx;
    }

    // Fallback: parse numeric reading before "mg" (e.g. "Reading: 4.2 mG")
    if let Some(mg_pos) = lower.find("mg") {
        let before = status_text[..mg_pos].trim_end();
        if let Some(val) = extract_trailing_float(before) {
            return Some(val);
        }
    }

    None
}

/// Extract Geiger counter CPM reading from status text, ignoring EMI/ERR0R states.
pub(crate) fn parse_geiger_cpm(status_text: &str) -> Option<f32> {
    let lower = status_text.to_ascii_lowercase();
    if !lower.contains("geiger") {
        return None;
    }
    if lower.contains("err0r")
        || lower.contains("error")
        || lower.contains("fault")
        || lower.contains("interference")
        || lower.contains("calibrating")
        || lower.contains("signal lost")
        || lower.contains("reacquiring")
    {
        return None;
    }

    let cpm_pos = lower.find("cpm")?;
    let before = status_text[..cpm_pos].trim_end_matches([' ', '\t', ']', '>', '<']);
    let val = extract_trailing_float(before)?;
    if val >= 0.0 { Some(val) } else { None }
}

/// Detect Spirit Box EVP confirmation while not glitching.
pub(crate) fn detect_spirit_box_evp(status_text: &str) -> bool {
    let lower = status_text.to_ascii_lowercase();
    if status_text.contains('?')
        || lower.contains("--lost--")
        || lower.contains("chaotic")
        || lower.contains("impossi")
        || lower.contains("static")
        || lower.contains("err0r")
        || lower.contains("error")
        || lower.contains("fault")
    {
        return false;
    }
    lower.contains("response detected") || lower.contains("evp detected")
}

/// Sample fair local room lux from `LightGrid.light_field` around `pos` (3x3 on the same floor).
pub(crate) fn sample_local_lux(light_grid: &LightGrid, pos: Position) -> Option<f32> {
    let bp = pos.to_board_position();
    let dim = light_grid.light_field.dim();
    if dim.0 == 0 || dim.1 == 0 || dim.2 == 0 {
        return None;
    }
    let mut max_lux: Option<f32> = None;
    for dy in -1..=1_i64 {
        for dx in -1..=1_i64 {
            let x = bp.x + dx;
            let y = bp.y + dy;
            if x < 0 || y < 0 || bp.z < 0 {
                continue;
            }
            let idx = (x as usize, y as usize, bp.z as usize);
            if let Some(cell) = light_grid.light_field.get(idx) {
                max_lux = Some(max_lux.map_or(cell.lux, |cur| cur.max(cell.lux)));
            }
        }
    }
    max_lux
}

/// Detect EVP Recorder capture while not glitching.
/// Never matches bare `"EVP"` so glitched `"--EVP D??E*T?D--"` cannot false-match.
pub(crate) fn detect_recorder_evp(status_text: &str) -> bool {
    let lower = status_text.to_ascii_lowercase();
    if status_text.contains('?')
        || lower.contains("error")
        || lower.contains("interference")
        || lower.contains("malfunction")
        || lower.contains("d??e")
    {
        return false;
    }
    status_text.contains("[CAPTURED x") || status_text.contains("- EVP RECORDED")
}

fn extract_trailing_float(s: &str) -> Option<f32> {
    let start = s
        .rfind(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+')
        .map(|i| i + 1)
        .unwrap_or(0);
    let token = &s[start..];
    if token.chars().any(|c| c.is_ascii_digit()) {
        token.parse::<f32>().ok().filter(|v| v.is_finite())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_temperature_positive_and_negative() {
        assert_eq!(
            parse_temperature_c("Thermometer: ON\nTemperature:  11.9ºC"),
            Some(11.9)
        );
        assert_eq!(parse_temperature_c("Temperature: -2.3°C"), Some(-2.3));
        assert_eq!(
            parse_temperature_c("Thermometer: ON\nTemperature: >[-4.5ºC]<"),
            Some(-4.5)
        );
        assert_eq!(
            parse_temperature_c("Flashlight: ON\nBattery: 100%  15.0ºC"),
            None
        );
        assert_eq!(parse_temperature_c("Temperature: ---.--°C"), None);
    }

    #[test]
    fn parse_emf_readings() {
        assert_eq!(parse_emf_level("EMF: 5"), Some(5.0));
        assert_eq!(parse_emf_level("EMF Meter: ON\nReading: 4.2 mG"), Some(4.2));
        assert_eq!(parse_emf_level("EMF Level 3"), Some(3.0));
        assert_eq!(
            parse_emf_level("EMF Meter:  ON\nReading:   24.5mG >[EMF5]<\nEnergy:     0.123T"),
            Some(5.0)
        );
        assert_eq!(
            parse_emf_level("EMF Meter:  ON\nReading:    0.4mG     \nEnergy:     0.000T"),
            Some(0.4)
        );
        assert_eq!(
            parse_emf_level("EMF Meter:  ON\nReading:    2.1mG   EMF2  \nEnergy:     0.001T"),
            Some(2.0)
        );
        assert_eq!(parse_emf_level("EMF Meter:  OFF\n"), None);
        assert_eq!(parse_temperature_c("Thermometer: OFF\n"), None);
        assert_eq!(parse_emf_level("Flashlight: ON"), None);
    }

    #[test]
    fn parse_geiger_cpm_handles_normal_and_glitch() {
        assert_eq!(
            parse_geiger_cpm("Geiger Counter: ON\nReading: 512.3cpm"),
            Some(512.3)
        );
        assert_eq!(
            parse_geiger_cpm("Geiger Counter: ON\nReading: >[604.0]<cpm"),
            Some(604.0)
        );
        assert_eq!(
            parse_geiger_cpm("Geiger Counter: ON\nReading:   128.4  cpm"),
            Some(128.4)
        );
        assert_eq!(
            parse_geiger_cpm("Geiger Counter:  ON\nReading: ERR0R\nEnergy: ###.###"),
            None
        );
        assert_eq!(
            parse_geiger_cpm("Geiger Counter:  ON\nINTERFERENCE DET---\nCALIBRATING..."),
            None
        );
        assert_eq!(parse_geiger_cpm("Geiger Counter: OFF\n"), None);
        assert_eq!(parse_geiger_cpm("Flashlight: ON"), None);
    }

    #[test]
    fn detect_spirit_box_evp_rejects_glitches() {
        assert!(detect_spirit_box_evp(
            "Spirit Box: ON\n> EVP Detected! < [DARK: READY]"
        ));
        assert!(detect_spirit_box_evp(
            "Spirit Box: ON\n  EVP Detected!   [DARK: READY]"
        ));
        assert!(detect_spirit_box_evp(
            "Spirit Box: ON\n> Response Detected! < [DARK: READY]"
        ));
        assert!(detect_spirit_box_evp("Spirit Box: ON\nResponse Detected!"));
        assert!(!detect_spirit_box_evp(
            "Spirit Box: ON\nScanning.. [DARK: READY]"
        ));
        assert!(!detect_spirit_box_evp("Spirit Box: ON\nSignal: --LOST--"));
        assert!(!detect_spirit_box_evp("Spirit Box: ON\n....?--?---"));
        assert!(!detect_spirit_box_evp("Spirit Box: ON\nMESSAG? IMPOSSI-"));
    }

    #[test]
    fn detect_recorder_evp_never_false_matches_glitched_evp() {
        assert!(detect_recorder_evp(
            "Recorder: ON\n- EVP RECORDED !!! - [CAPTURED x1]"
        ));
        assert!(detect_recorder_evp(
            "Recorder: ON\n- EVP RECORDED - [CAPTURED x2]"
        ));
        assert!(detect_recorder_evp(
            "Recorder: ON\nVolume:  -42dB [CAPTURED x1]"
        ));
        assert!(!detect_recorder_evp(
            "Recorder: ON\nVolume:  -60dB [ARMED - REC]"
        ));
        assert!(!detect_recorder_evp("Recorder: ON\n--EVP D??E*T?D--"));
        assert!(!detect_recorder_evp("Recorder: ON\nVol: ****ERROR****"));
        assert!(!detect_recorder_evp("Recorder: ON\nINTERFERENCE DETE---"));
    }
}
