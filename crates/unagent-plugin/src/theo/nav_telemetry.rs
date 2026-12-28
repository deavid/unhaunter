//! 12 Hz navigation-anomaly ring buffer for Theo v3.
//!
//! Keeps a 1-second (`12`-sample) RAM pre-buffer and dumps it whenever either:
//! - **Blocked walk:** Theo intends to move (`|move_intent| > 0.1`) but `actual_dp < 0.015` for
//!   3 consecutive samples (`0.25s`). Intentional stillness (`move_intent == 0`) never triggers.
//! - **Ping-pong (useless walk):** Over a rolling 5-second (`60`-sample) window, `path_len >= 4.0`
//!   tiles while `net_disp / path_len < 0.25`.
//!
//! Once triggered, continues streaming samples until 1 full second (`12` samples) of clean
//! motion or intentional stillness elapses.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::OnceLock;

use bevy::prelude::*;
use unspatial_core::boardposition::BoardPosition;

pub const SAMPLE_INTERVAL_SECS: f64 = 1.0 / 12.0;
pub const PRE_BUFFER_LEN: usize = 12;
pub const POST_CLEAR_LEN: usize = 12;
pub const PING_PONG_WINDOW_LEN: usize = 60;
pub const BLOCKED_CONSECUTIVE_TICKS: usize = 3;
pub const MOVE_INTENT_THRESHOLD: f32 = 0.10;
pub const BLOCKED_DP_THRESHOLD: f32 = 0.015;
pub const PING_PONG_MIN_PATH_LEN: f32 = 4.0;
pub const PING_PONG_MAX_EFFICIENCY: f32 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavAnomalyKind {
    BlockedWalk,
    PingPong,
}

impl NavAnomalyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BlockedWalk => "blocked_walk",
            Self::PingPong => "ping_pong",
        }
    }
}

/// Snapshot of Theo's intent vs. actual displacement on a single 12 Hz tick.
#[derive(Clone, Debug)]
pub struct NavTelemetrySample {
    pub t_secs: f64,
    pub pos: Vec3,
    pub move_intent: Vec2,
    pub actual_dp: f32,
    pub aim_dir: Vec2,
    pub phase: String,
    pub nav_target: String,
    pub path_idx: usize,
    pub next_tile: Option<BoardPosition>,
    pub interact_door: Option<u64>,
    pub retry_count: u8,
    pub blacklist_len: usize,
}

impl NavTelemetrySample {
    pub fn format_line(&self, reason: &str) -> String {
        format!(
            "THEO_NAV_ANOMALY[{reason}] t={:.2}s pos=({:.3},{:.3},{:.2}) intent=({:.2},{:.2}) dp={:.3} aim=({:.2},{:.2}) phase={} target={} idx={} next={:?} door={:?} retry={} bl={}",
            self.t_secs,
            self.pos.x,
            self.pos.y,
            self.pos.z,
            self.move_intent.x,
            self.move_intent.y,
            self.actual_dp,
            self.aim_dir.x,
            self.aim_dir.y,
            self.phase,
            self.nav_target,
            self.path_idx,
            self.next_tile,
            self.interact_door,
            self.retry_count,
            self.blacklist_len,
        )
    }
}

/// Fixed-rate ring buffer that detects blocked walks and ping-pong loops with zero false
/// positives on intentional stillness (`move_intent == 0`).
#[derive(Default)]
pub struct NavAnomalyRecorder {
    last_sample_t: Option<f64>,
    last_pos: Option<Vec3>,
    pre_buffer: VecDeque<NavTelemetrySample>,
    ping_pong_window: VecDeque<(Vec3, f32)>,
    blocked_streak: usize,
    active_kind: Option<NavAnomalyKind>,
    clean_streak: usize,
    sink_file: Option<File>,
}

impl Clone for NavAnomalyRecorder {
    fn clone(&self) -> Self {
        Self {
            last_sample_t: self.last_sample_t,
            last_pos: self.last_pos,
            pre_buffer: self.pre_buffer.clone(),
            ping_pong_window: self.ping_pong_window.clone(),
            blocked_streak: self.blocked_streak,
            active_kind: self.active_kind,
            clean_streak: self.clean_streak,
            sink_file: None,
        }
    }
}

impl std::fmt::Debug for NavAnomalyRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NavAnomalyRecorder")
            .field("active_kind", &self.active_kind)
            .field("blocked_streak", &self.blocked_streak)
            .field("clean_streak", &self.clean_streak)
            .field("pre_buffer_len", &self.pre_buffer.len())
            .finish()
    }
}

fn telemetry_file_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        std::env::var("THEO_NAV_TELEMETRY_FILE")
            .ok()
            .filter(|s| !s.is_empty())
    })
    .as_deref()
}

impl NavAnomalyRecorder {
    pub fn reset(&mut self) {
        self.last_sample_t = None;
        self.last_pos = None;
        self.pre_buffer.clear();
        self.ping_pong_window.clear();
        self.blocked_streak = 0;
        self.active_kind = None;
        self.clean_streak = 0;
    }

    /// Returns true when at least `SAMPLE_INTERVAL_SECS` (`1/12 s`) has elapsed since the last sample.
    pub fn should_sample(&self, now_secs: f64) -> bool {
        self.last_sample_t
            .is_none_or(|prev| now_secs - prev >= SAMPLE_INTERVAL_SECS - 1e-4)
    }

    /// Records a 12 Hz sample, returning any newly emitted anomaly lines (for testing/inspection).
    pub fn record(&mut self, mut sample: NavTelemetrySample) -> Vec<String> {
        let mut emitted = Vec::new();
        let dp = self
            .last_pos
            .map_or(0.0, |prev| sample.pos.distance(prev));
        sample.actual_dp = dp;
        self.last_pos = Some(sample.pos);
        self.last_sample_t = Some(sample.t_secs);

        let intending_move = sample.move_intent.length() > MOVE_INTENT_THRESHOLD;
        let is_blocked_tick = intending_move && dp < BLOCKED_DP_THRESHOLD;

        if is_blocked_tick {
            self.blocked_streak += 1;
        } else {
            self.blocked_streak = 0;
        }

        if intending_move {
            self.ping_pong_window.push_back((sample.pos, dp));
            while self.ping_pong_window.len() > PING_PONG_WINDOW_LEN {
                self.ping_pong_window.pop_front();
            }
        } else {
            // Intentional stillness breaks any useless-walk streak.
            self.ping_pong_window.clear();
        }

        let is_ping_pong = self.check_ping_pong();
        let triggered = if self.blocked_streak >= BLOCKED_CONSECUTIVE_TICKS {
            Some(NavAnomalyKind::BlockedWalk)
        } else if is_ping_pong {
            Some(NavAnomalyKind::PingPong)
        } else {
            None
        };

        if let Some(kind) = triggered {
            self.clean_streak = 0;
            if self.active_kind.is_none() {
                self.active_kind = Some(kind);
                let tag = format!("START:{}", kind.as_str());
                for pre in &self.pre_buffer {
                    emitted.push(pre.format_line(&tag));
                }
                self.pre_buffer.clear();
            }
            emitted.push(sample.format_line(kind.as_str()));
        } else if let Some(kind) = self.active_kind {
            emitted.push(sample.format_line(&format!("TAIL:{}", kind.as_str())));
            self.clean_streak += 1;
            if self.clean_streak >= POST_CLEAR_LEN {
                emitted.push(sample.format_line(&format!("END:{}", kind.as_str())));
                self.active_kind = None;
                self.clean_streak = 0;
            }
        } else {
            self.pre_buffer.push_back(sample);
            while self.pre_buffer.len() > PRE_BUFFER_LEN {
                self.pre_buffer.pop_front();
            }
        }

        if !emitted.is_empty() {
            self.flush_lines(&emitted);
        }
        emitted
    }

    fn check_ping_pong(&self) -> bool {
        if self.ping_pong_window.len() < PING_PONG_WINDOW_LEN / 2 {
            return false;
        }
        let path_len: f32 = self.ping_pong_window.iter().map(|(_, dp)| *dp).sum();
        if path_len < PING_PONG_MIN_PATH_LEN {
            return false;
        }
        let (Some((first_pos, _)), Some((last_pos, _))) =
            (self.ping_pong_window.front(), self.ping_pong_window.back())
        else {
            return false;
        };
        let net_disp = last_pos.distance(*first_pos);
        (net_disp / path_len) < PING_PONG_MAX_EFFICIENCY
    }

    fn flush_lines(&mut self, lines: &[String]) {
        for line in lines {
            warn!("{line}");
        }
        if let Some(path) = telemetry_file_path() {
            if self.sink_file.is_none() {
                self.sink_file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .ok();
            }
            if let Some(f) = &mut self.sink_file {
                for line in lines {
                    let _ = writeln!(f, "{line}");
                }
                let _ = f.flush();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_sample(t: f64, pos: Vec3, intent: Vec2) -> NavTelemetrySample {
        NavTelemetrySample {
            t_secs: t,
            pos,
            move_intent: intent,
            actual_dp: 0.0,
            aim_dir: intent.normalize_or_zero(),
            phase: "recover_in_van".to_string(),
            nav_target: "ExteriorVan".to_string(),
            path_idx: 2,
            next_tile: Some(BoardPosition { x: 34, y: 29, z: 0 }),
            interact_door: None,
            retry_count: 1,
            blacklist_len: 0,
        }
    }

    #[test]
    fn intentional_stillness_never_triggers_blocked_walk() {
        let mut rec = NavAnomalyRecorder::default();
        for i in 0..30 {
            let lines = rec.record(mk_sample(
                i as f64 * SAMPLE_INTERVAL_SECS,
                Vec3::new(10.0, 10.0, 0.0),
                Vec2::ZERO,
            ));
            assert!(lines.is_empty(), "must not trigger when move_intent == 0");
        }
    }

    #[test]
    fn blocked_walk_dumps_prebuffer_and_ends_after_1s_clear() {
        let mut rec = NavAnomalyRecorder::default();
        // 6 clean walking ticks fill pre-buffer.
        for i in 0..6 {
            assert!(rec
                .record(mk_sample(
                    i as f64 * SAMPLE_INTERVAL_SECS,
                    Vec3::new(i as f32 * 0.3, 10.0, 0.0),
                    Vec2::X,
                ))
                .is_empty());
        }
        let stuck_pos = Vec3::new(1.5, 10.0, 0.0);
        // 2 blocked ticks don't trigger yet.
        assert!(rec
            .record(mk_sample(6.0 * SAMPLE_INTERVAL_SECS, stuck_pos, Vec2::X))
            .is_empty());
        assert!(rec
            .record(mk_sample(7.0 * SAMPLE_INTERVAL_SECS, stuck_pos, Vec2::X))
            .is_empty());
        // 3rd blocked tick flushes pre-buffer + current tick.
        let dump = rec.record(mk_sample(8.0 * SAMPLE_INTERVAL_SECS, stuck_pos, Vec2::X));
        assert!(dump.iter().any(|l| l.contains("START:blocked_walk")));
        assert!(dump.iter().any(|l| l.contains("[blocked_walk]")));
        // 12 clean ticks close the anomaly window with END.
        let mut ended = false;
        for j in 0..POST_CLEAR_LEN {
            let lines = rec.record(mk_sample(
                (9 + j) as f64 * SAMPLE_INTERVAL_SECS,
                Vec3::new(1.5 + (j + 1) as f32 * 0.3, 10.0, 0.0),
                Vec2::X,
            ));
            if lines.iter().any(|l| l.contains("END:blocked_walk")) {
                ended = true;
            }
        }
        assert!(ended, "expected END:blocked_walk after 1s of clean motion");
    }

    #[test]
    fn ping_pong_detects_useless_back_and_forth() {
        let mut rec = NavAnomalyRecorder::default();
        let mut saw_ping_pong = false;
        for i in 0..40 {
            let phase = (i % 10) as f32;
            let x = if phase < 5.0 {
                34.0 - phase * 0.5
            } else {
                31.5 + (phase - 5.0) * 0.5
            };
            let intent = if phase < 5.0 { Vec2::NEG_X } else { Vec2::X };
            let lines = rec.record(mk_sample(
                i as f64 * SAMPLE_INTERVAL_SECS,
                Vec3::new(x, 29.0, 0.0),
                intent,
            ));
            if lines.iter().any(|l| l.contains("ping_pong")) {
                saw_ping_pong = true;
                break;
            }
        }
        assert!(saw_ping_pong, "expected ping_pong trigger on 34 <-> 31.5 loop");
    }
}
