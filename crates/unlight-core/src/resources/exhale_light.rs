use bevy::prelude::*;

/// Transient omnidirectional light pulse emitted during the mission-cleared exhale.
#[derive(Debug, Clone, Copy)]
pub struct ExhaleLightPulse {
    pub pos: [f32; 3],
    pub age_secs: f32,
    pub duration_secs: f32,
    pub radius: f32,
    pub color: [f32; 3],
    pub intensity: f32,
}

/// Active mission-exhale light pulses shared between ghost presentation and lighting presentation.
#[derive(Resource, Default, Debug, Clone)]
pub struct ExhaleLightPulses {
    pub pulses: Vec<ExhaleLightPulse>,
}

/// Envelope for an `ExhaleLightPulse`:
/// - `0.0..=0.6s`: fast ease-out rise from `0.0` to `1.0`
/// - `0.6..=duration_secs`: smooth decay from `1.0` to `0.0`
/// - outside `[0.0, duration_secs)`: `0.0`
pub fn pulse_intensity(pulse: &ExhaleLightPulse) -> f32 {
    if pulse.duration_secs <= 0.0 || pulse.age_secs < 0.0 || pulse.age_secs >= pulse.duration_secs {
        return 0.0;
    }

    let rise_secs = 0.6_f32.min(pulse.duration_secs * 0.5);
    let env = if pulse.age_secs < rise_secs {
        let u = (pulse.age_secs / rise_secs).clamp(0.0, 1.0);
        1.0 - (1.0 - u) * (1.0 - u)
    } else {
        let decay_span = (pulse.duration_secs - rise_secs).max(0.001);
        let u = ((pulse.age_secs - rise_secs) / decay_span).clamp(0.0, 1.0);
        let smooth = u * u * (3.0 - 2.0 * u);
        1.0 - smooth
    };

    pulse.intensity * env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_intensity_rises_peaks_and_decays_to_zero() {
        let make = |age_secs| ExhaleLightPulse {
            pos: [0.0, 0.0, 0.0],
            age_secs,
            duration_secs: 4.0,
            radius: 7.5,
            color: [0.9, 0.95, 1.0],
            intensity: 2.8,
        };

        assert_eq!(pulse_intensity(&make(-0.1)), 0.0);
        assert_eq!(pulse_intensity(&make(0.0)), 0.0);
        let mid_rise = pulse_intensity(&make(0.3));
        assert!(mid_rise > 0.0 && mid_rise < 2.8);
        let peak = pulse_intensity(&make(0.6));
        assert!((peak - 2.8).abs() < 1e-5, "expected peak 2.8, got {peak}");

        let mut prev = peak;
        for step in 7..=40 {
            let t = step as f32 * 0.1;
            let val = pulse_intensity(&make(t));
            assert!(val <= prev + 1e-6, "expected monotonic decay at t={t}");
            prev = val;
        }
        assert_eq!(pulse_intensity(&make(4.0)), 0.0);
        assert_eq!(pulse_intensity(&make(5.0)), 0.0);
    }
}
