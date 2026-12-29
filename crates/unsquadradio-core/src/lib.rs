use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use uuid::Uuid;

pub const SQUAD_RADIO_MAX_TEXT_CHARS: usize = 140;
pub const SQUAD_RADIO_MAX_VISIBLE_LINES: usize = 5;
pub const SQUAD_RADIO_LINE_TTL_SECS: f32 = 10.0;
pub const SQUAD_RADIO_FADE_SECS: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RadioCallout {
    BreachHere,
    LightsOffHere,
    HuntTakeCover,
    RegroupAtVan,
    NeedHelpHere,
    ReadyToExpel,
}

impl RadioCallout {
    pub const ALL: [RadioCallout; 6] = [
        Self::BreachHere,
        Self::LightsOffHere,
        Self::HuntTakeCover,
        Self::RegroupAtVan,
        Self::NeedHelpHere,
        Self::ReadyToExpel,
    ];

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::BreachHere => "Breach / Activity",
            Self::LightsOffHere => "Lights OFF here",
            Self::HuntTakeCover => "Hunt! Take cover",
            Self::RegroupAtVan => "Regroup at Van",
            Self::NeedHelpHere => "Come here / Help",
            Self::ReadyToExpel => "Ready to expel",
        }
    }

    pub fn format_message(&self, room: Option<&str>) -> String {
        let r = room
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("here");
        match self {
            Self::BreachHere => format!("Breach / activity in {r}!"),
            Self::LightsOffHere => format!("Lights OFF in {r}!"),
            Self::HuntTakeCover => "Hunt! Take cover!".to_string(),
            Self::RegroupAtVan => "Regroup at the Van.".to_string(),
            Self::NeedHelpHere => format!("Come here / need help in {r}!"),
            Self::ReadyToExpel => "Crafting / ready to expel!".to_string(),
        }
    }
}

/// Collapses newlines/control characters to single spaces, trims, and clamps to
/// [`SQUAD_RADIO_MAX_TEXT_CHARS`] Unicode scalar values.
pub fn sanitize_radio_text(raw: &str) -> String {
    let mut collapsed = String::with_capacity(raw.len().min(SQUAD_RADIO_MAX_TEXT_CHARS * 4));
    let mut pending_space = false;

    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !collapsed.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                collapsed.push(' ');
                pending_space = false;
            }
            collapsed.push(ch);
        }
    }

    collapsed
        .chars()
        .take(SQUAD_RADIO_MAX_TEXT_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

#[derive(Message, Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ClientRadioMessage {
    pub callout: Option<RadioCallout>,
    pub room: Option<String>,
    pub text: String,
}

#[derive(Message, Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ServerRadioBroadcast {
    pub sender_uuid: Uuid,
    pub sender_name: String,
    pub sender_tint: u8,
    pub callout: Option<RadioCallout>,
    pub room: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SquadRadioEntry {
    pub sender_uuid: Uuid,
    pub sender_name: String,
    pub sender_tint: u8,
    pub callout: Option<RadioCallout>,
    pub room: Option<String>,
    pub text: String,
    pub age_secs: f32,
}

impl SquadRadioEntry {
    pub fn alpha(&self) -> f32 {
        if self.age_secs >= SQUAD_RADIO_LINE_TTL_SECS {
            return 0.0;
        }
        let fade_start = SQUAD_RADIO_LINE_TTL_SECS - SQUAD_RADIO_FADE_SECS;
        if self.age_secs <= fade_start {
            1.0
        } else {
            ((SQUAD_RADIO_LINE_TTL_SECS - self.age_secs) / SQUAD_RADIO_FADE_SECS).clamp(0.0, 1.0)
        }
    }

    pub fn display_line(&self) -> String {
        format!("[{}]: {}", self.sender_name, self.text)
    }
}

#[derive(Resource, Debug, Default, Clone)]
pub struct RecentSquadRadioLog {
    pub entries: VecDeque<SquadRadioEntry>,
}

impl RecentSquadRadioLog {
    pub fn push(&mut self, msg: ServerRadioBroadcast) {
        self.entries.push_back(SquadRadioEntry {
            sender_uuid: msg.sender_uuid,
            sender_name: msg.sender_name,
            sender_tint: msg.sender_tint,
            callout: msg.callout,
            room: msg.room,
            text: msg.text,
            age_secs: 0.0,
        });
        while self.entries.len() > SQUAD_RADIO_MAX_VISIBLE_LINES {
            self.entries.pop_front();
        }
    }

    pub fn tick(&mut self, dt: f32) {
        for entry in &mut self.entries {
            entry.age_secs += dt;
        }
        self.entries
            .retain(|entry| entry.age_secs < SQUAD_RADIO_LINE_TTL_SECS);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Client-local UI state for the `[T]` Squad Radio quick-callout strip.
#[derive(Resource, Debug, Default, Clone)]
pub struct SquadRadioUiState {
    pub menu_open: bool,
    pub prev_pressed: [bool; 6],
    /// True during the single frame `Esc` closed the radio strip so pause does not open.
    pub escape_consumed_frame: bool,
    /// Latched belt slots `[1]`–`[4]` suppressed after being consumed by a radio callout
    /// until the player releases the key.
    pub suppressed_belt_hold: [bool; 4],
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_broadcast(i: u8) -> ServerRadioBroadcast {
        ServerRadioBroadcast {
            sender_uuid: Uuid::from_u128(u128::from(i) + 1),
            sender_name: format!("Agent-{i}"),
            sender_tint: i,
            callout: Some(RadioCallout::BreachHere),
            room: Some("Kitchen".to_string()),
            text: format!("msg {i}"),
        }
    }

    #[test]
    fn radio_callout_format_message_with_and_without_room() {
        assert_eq!(
            RadioCallout::BreachHere.format_message(Some("Kitchen")),
            "Breach / activity in Kitchen!"
        );
        assert_eq!(
            RadioCallout::LightsOffHere.format_message(Some("  Basement  ")),
            "Lights OFF in Basement!"
        );
        assert_eq!(
            RadioCallout::NeedHelpHere.format_message(None),
            "Come here / need help in here!"
        );
        assert_eq!(
            RadioCallout::BreachHere.format_message(Some("   ")),
            "Breach / activity in here!"
        );
        assert_eq!(
            RadioCallout::HuntTakeCover.format_message(Some("Hallway")),
            "Hunt! Take cover!"
        );
        assert_eq!(
            RadioCallout::RegroupAtVan.format_message(None),
            "Regroup at the Van."
        );
        assert_eq!(
            RadioCallout::ReadyToExpel.format_message(None),
            "Crafting / ready to expel!"
        );
    }

    #[test]
    fn recent_squad_radio_log_caps_at_five_and_fades_over_ttl() {
        let mut log = RecentSquadRadioLog::default();
        for i in 1..=7 {
            log.push(make_broadcast(i));
        }
        assert_eq!(log.entries.len(), SQUAD_RADIO_MAX_VISIBLE_LINES);
        assert_eq!(log.entries.front().unwrap().text, "msg 3");
        assert_eq!(log.entries.back().unwrap().text, "msg 7");
        assert_eq!(
            log.entries.back().unwrap().display_line(),
            "[Agent-7]: msg 7"
        );

        let entry = log.entries.front().unwrap();
        assert!((entry.alpha() - 1.0).abs() < 1e-6);

        log.tick(8.0);
        assert_eq!(log.entries.len(), 5);
        assert!((log.entries.front().unwrap().alpha() - 1.0).abs() < 1e-6);

        log.tick(1.0);
        assert_eq!(log.entries.len(), 5);
        assert!((log.entries.front().unwrap().alpha() - 0.5).abs() < 1e-6);

        let expired_entry = SquadRadioEntry {
            age_secs: 10.0,
            ..log.entries.front().unwrap().clone()
        };
        assert_eq!(expired_entry.alpha(), 0.0);

        log.tick(1.0);
        assert!(log.entries.is_empty());
    }

    #[test]
    fn sanitize_radio_text_strips_controls_and_clamps_to_140_chars() {
        assert_eq!(
            sanitize_radio_text("  \n\t Breach\r\nin \x00 Kitchen! \x1b  "),
            "Breach in Kitchen!"
        );
        assert_eq!(sanitize_radio_text(" \n\r\t\x07 "), "");

        let long_input = "a".repeat(200);
        let sanitized = sanitize_radio_text(&long_input);
        assert_eq!(sanitized.chars().count(), SQUAD_RADIO_MAX_TEXT_CHARS);
    }
}
