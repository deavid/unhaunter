use bevy::prelude::*;
use noise::{NoiseFn, Perlin};

/// Perlin noise resource with precomputed lookup table for fast access
#[derive(Resource, Debug)]
pub struct PerlinNoise {
    values: Vec<Vec<f32>>,
    resolution: f32,
    size: usize,
}

impl PerlinNoise {
    /// Create a new PerlinNoise with precomputed lookup table
    /// Uses a large table size and fine resolution to work for all use cases
    pub fn new(seed: u32) -> Self {
        const SIZE: usize = 4000;
        const RESOLUTION: f32 = 0.01;
        Self::new_with_size(seed, SIZE, RESOLUTION)
    }

    /// Create a new PerlinNoise with a small precomputed lookup table to save memory
    pub fn new_low_mem(seed: u32) -> Self {
        const SIZE: usize = 512;
        const RESOLUTION: f32 = 0.01;
        Self::new_with_size(seed, SIZE, RESOLUTION)
    }

    fn new_with_size(seed: u32, size: usize, resolution: f32) -> Self {
        let perlin = Perlin::new(seed);
        let mut values = vec![vec![0.0; size]; size];

        for (x, row) in values.iter_mut().enumerate() {
            for (y, value) in row.iter_mut().enumerate() {
                *value =
                    perlin.get([x as f64 * resolution as f64, y as f64 * resolution as f64]) as f32;
            }
        }

        debug!(
            "Precomputed Perlin noise lookup table initialized: {}x{} at resolution {} (~{} MB)",
            size,
            size,
            resolution,
            (size * size * 4) / 1_000_000
        );

        Self {
            values,
            resolution,
            size,
        }
    }

    fn wrap_index(&self, coord: f32) -> usize {
        if self.size <= 1 {
            return 0;
        }
        let max_idx = (self.size - 1) as f64;
        let period = max_idx * 2.0;
        let scaled = coord as f64 / self.resolution as f64;
        if !scaled.is_finite() {
            return 0;
        }
        let t = scaled.rem_euclid(period);
        let folded = if t <= max_idx { t } else { period - t };
        (folded.round() as usize).min(self.size - 1)
    }

    /// Get noise value from precomputed table
    pub fn get(&self, x: f32, y: f32) -> f32 {
        if !x.is_finite()
            || !y.is_finite()
            || self.size == 0
            || !self.resolution.is_finite()
            || self.resolution == 0.0
        {
            return 0.0;
        }
        let xi = self.wrap_index(x);
        let yi = self.wrap_index(y);
        self.values[xi][yi]
    }
}

impl Default for PerlinNoise {
    fn default() -> Self {
        Self::new(1)
    }
}

// Noise frequency constants
pub const SHORT_TERM_NOISE_FREQ: f32 = 0.2;
pub const LONG_TERM_NOISE_FREQ: f32 = 0.01;

#[cfg(test)]
mod tests {
    use super::PerlinNoise;

    #[test]
    fn get_is_continuous_across_table_boundaries() {
        let noise = PerlinNoise::new_low_mem(42);
        let bound = noise.size as f32 * noise.resolution;
        let eps = 1e-3;

        for y in [0.0_f32, 1.23, 2.5, -1.7, bound * 0.5] {
            let left = noise.get(bound - eps, y);
            let right = noise.get(bound + eps, y);
            assert!(
                (left - right).abs() < 1e-6,
                "discontinuity across X boundary at y={y}: left={left}, right={right}"
            );

            let bottom = noise.get(y, bound - eps);
            let top = noise.get(y, bound + eps);
            assert!(
                (bottom - top).abs() < 1e-6,
                "discontinuity across Y boundary at x={y}: bottom={bottom}, top={top}"
            );

            // Also verify reflection around max valid index (size - 1) * resolution.
            let max_coord = (noise.size - 1) as f32 * noise.resolution;
            let pre_max = noise.get(max_coord - eps, y);
            let post_max = noise.get(max_coord + eps, y);
            assert!(
                (pre_max - post_max).abs() < 1e-6,
                "discontinuity across max index at y={y}: pre={pre_max}, post={post_max}"
            );

            // Period-boundary continuity around 0.0.
            let neg_eps = noise.get(-eps, y);
            let pos_eps = noise.get(eps, y);
            assert!(
                (neg_eps - pos_eps).abs() < 1e-6,
                "discontinuity across 0 at y={y}: neg={neg_eps}, pos={pos_eps}"
            );
        }
    }

    #[test]
    fn get_negative_coordinates_do_not_saturate_to_zero() {
        let noise = PerlinNoise::new_low_mem(42);
        let y = 0.75;
        let v0 = noise.get(0.0, y);
        let vn1 = noise.get(-1.0, y);
        let vn2 = noise.get(-2.0, y);
        let vn3 = noise.get(-3.0, y);

        assert_ne!(vn1, v0, "x=-1.0 collapsed to x=0.0");
        assert_ne!(vn2, v0, "x=-2.0 collapsed to x=0.0");
        assert_ne!(vn3, v0, "x=-3.0 collapsed to x=0.0");
        assert_ne!(vn1, vn2, "x=-1.0 and x=-2.0 should be distinct");
        assert_ne!(vn2, vn3, "x=-2.0 and x=-3.0 should be distinct");
        assert_ne!(vn1, vn3, "x=-1.0 and x=-3.0 should be distinct");

        // Symmetric ping-pong reflection means -x matches +x.
        assert_eq!(vn1, noise.get(1.0, y));
        assert_eq!(vn2, noise.get(2.0, y));
        assert_eq!(vn3, noise.get(3.0, y));
    }

    #[test]
    fn get_non_finite_inputs_return_zero() {
        let noise = PerlinNoise::new_low_mem(42);
        let bad_values = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        for bad in bad_values {
            assert_eq!(noise.get(bad, 1.0), 0.0);
            assert_eq!(noise.get(1.0, bad), 0.0);
            assert_eq!(noise.get(bad, bad), 0.0);
        }
    }
}
