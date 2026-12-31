use bevy::prelude::Vec2;

pub(crate) const ASPHYXIA_RECOVER_IMMEDIATE: f32 = 4.0;
pub(crate) const ASPHYXIA_RECOVER_ACUTE: f32 = 5.0;
pub(crate) const ASPHYXIA_VAN_MAX_RECOVERY_SECS: f32 = 30.0;

pub(crate) const HIDE_QUIET_CLEAR_SECS: f32 = 5.0;
pub(crate) const HIDE_MAX_DURATION_SECS: f32 = 35.0;

/// Return `true` when `breach_xy` lies directly between `player_xy` and `van_xy`.
pub(crate) fn path_crosses_breach(player_xy: Vec2, van_xy: Vec2, breach_xy: Option<Vec2>) -> bool {
    let Some(b) = breach_xy else {
        return false;
    };
    let seg = van_xy - player_xy;
    let len_sq = seg.length_squared();
    if len_sq <= 1e-4 {
        return false;
    }
    let t = (b - player_xy).dot(seg) / len_sq;
    if !(0.05..0.95).contains(&t) {
        return false;
    }
    let proj = player_xy + seg * t;
    (b - proj).length() <= 3.5
}

/// Return `true` when Van recovery has cleared sufficiently to re-enter the house.
pub(crate) fn is_van_recovery_complete(
    recovering_from_asphyxia: bool,
    asphyxia_immediate: f32,
    asphyxia_acute: f32,
    quiet_elapsed_secs: f64,
    sanity: f32,
    in_truck_recovery_secs: f32,
) -> bool {
    if recovering_from_asphyxia {
        (asphyxia_immediate < ASPHYXIA_RECOVER_IMMEDIATE
            && asphyxia_acute < ASPHYXIA_RECOVER_ACUTE
            && quiet_elapsed_secs > 5.0)
            || in_truck_recovery_secs >= ASPHYXIA_VAN_MAX_RECOVERY_SECS
    } else {
        (quiet_elapsed_secs > 10.0 && sanity >= 70.0) || in_truck_recovery_secs >= 18.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn van_recovery_hysteresis_waits_for_clear_thresholds_or_timeout() {
        assert!(!is_van_recovery_complete(true, 4.0, 3.0, 8.0, 90.0, 10.0));
        assert!(!is_van_recovery_complete(true, 2.0, 5.0, 8.0, 90.0, 10.0));
        assert!(!is_van_recovery_complete(true, 2.0, 3.0, 4.0, 90.0, 10.0));
        assert!(is_van_recovery_complete(true, 3.9, 4.9, 5.1, 60.0, 6.0));
        assert!(is_van_recovery_complete(true, 8.0, 7.0, 2.0, 60.0, 30.0));
    }

    #[test]
    fn path_crosses_breach_detects_blocking_segment_only() {
        let player = Vec2::new(8.0, 0.0);
        let van = Vec2::new(0.0, 0.0);
        assert!(path_crosses_breach(player, van, Some(Vec2::new(4.0, 0.0))));
        assert!(path_crosses_breach(player, van, Some(Vec2::new(4.0, 3.0))));
        assert!(!path_crosses_breach(
            player,
            van,
            Some(Vec2::new(12.0, 0.0))
        ));
        assert!(!path_crosses_breach(player, van, Some(Vec2::new(4.0, 4.0))));
        assert!(!path_crosses_breach(player, van, None));
    }
}
