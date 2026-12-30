//! Pure-Rust procedural weather particle micro-textures and `24x24` dark-UI stencil glyphs.
//!
//! Zero external `.png` or `.aseprite` assets are used (Spec 21 v3 §0.3). Every texture is
//! deterministically rasterized into an RGBA8 [`Image`] with pure white RGB `(255, 255, 255)`
//! and an anti-aliased alpha channel so world lighting and `ImageNode.color` tint cleanly.

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

/// Dimension (width & height in texels) of every procedural weather and Van power UI icon.
pub const WEATHER_ICON_SIZE: u32 = 24;

/// Marker component excluding procedural world weather particles/splashes from
/// `sprites.rs`'s `f = 0.11`/frame lighting smoothing lag.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct WeatherWorldVisual;

/// Canonical procedural weather glyph identifiers (Spec 21 v3 §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WeatherArtGlyph {
    ClearMoon,
    PartlyCloudy,
    Overcast,
    WindSteady,
    WindGusts,
    Drizzle,
    RainSteady,
    RainPouring,
    Thunderstorm,
    SleetMix,
    Snow,
}

impl WeatherArtGlyph {
    pub const ALL: [Self; 11] = [
        Self::ClearMoon,
        Self::PartlyCloudy,
        Self::Overcast,
        Self::WindSteady,
        Self::WindGusts,
        Self::Drizzle,
        Self::RainSteady,
        Self::RainPouring,
        Self::Thunderstorm,
        Self::SleetMix,
        Self::Snow,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ClearMoon => "CLEAR MOON",
            Self::PartlyCloudy => "PARTLY CLOUDY",
            Self::Overcast => "OVERCAST",
            Self::WindSteady => "WIND STEADY",
            Self::WindGusts => "WIND GUSTS",
            Self::Drizzle => "DRIZZLE",
            Self::RainSteady => "RAIN STEADY",
            Self::RainPouring => "RAIN POURING",
            Self::Thunderstorm => "THUNDERSTORM",
            Self::SleetMix => "SLEET MIX",
            Self::Snow => "SNOW",
        }
    }
}

/// Canonical procedural Van shore-power / UPS glyph identifiers (Spec 21 v3 §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VanPowerArtGlyph {
    ShorePowerOk,
    ShorePowerSag,
    UpsBattery4,
    UpsBattery3,
    UpsBattery2,
    UpsBattery1,
    UpsDepleted,
}

impl VanPowerArtGlyph {
    pub const ALL: [Self; 7] = [
        Self::ShorePowerOk,
        Self::ShorePowerSag,
        Self::UpsBattery4,
        Self::UpsBattery3,
        Self::UpsBattery2,
        Self::UpsBattery1,
        Self::UpsDepleted,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ShorePowerOk => "SHORE OK",
            Self::ShorePowerSag => "SHORE SAG",
            Self::UpsBattery4 => "UPS 4/4",
            Self::UpsBattery3 => "UPS 3/4",
            Self::UpsBattery2 => "UPS 2/4",
            Self::UpsBattery1 => "UPS 1/4",
            Self::UpsDepleted => "UPS EMPTY",
        }
    }
}

/// Startup resource holding handles to all 6 procedural world weather particle textures.
#[derive(Resource, Debug, Clone)]
pub struct WeatherParticleTextures {
    pub rain_filament: Handle<Image>,
    pub splash_crown: Handle<Image>,
    pub splash_ring_iso: Handle<Image>,
    pub snow_flakes: [Handle<Image>; 3],
}

impl WeatherParticleTextures {
    pub fn create(images: &mut Assets<Image>) -> Self {
        let [s2, s3, s4] = build_snow_flake_images();
        Self {
            rain_filament: images.add(build_rain_filament_image()),
            splash_crown: images.add(build_splash_crown_image()),
            splash_ring_iso: images.add(build_splash_ring_iso_image()),
            snow_flakes: [images.add(s2), images.add(s3), images.add(s4)],
        }
    }
}

/// Startup resource holding handles to all 15 procedural `24x24` weather & Van power UI icons.
#[derive(Resource, Debug, Clone)]
pub struct WeatherUiIcons {
    weather: HashMap<WeatherArtGlyph, Handle<Image>>,
    power: HashMap<VanPowerArtGlyph, Handle<Image>>,
}

impl WeatherUiIcons {
    pub fn create(images: &mut Assets<Image>) -> Self {
        let mut weather = HashMap::with_capacity(WeatherArtGlyph::ALL.len());
        for glyph in WeatherArtGlyph::ALL {
            weather.insert(glyph, images.add(build_weather_icon_image(glyph)));
        }
        let mut power = HashMap::with_capacity(VanPowerArtGlyph::ALL.len());
        for glyph in VanPowerArtGlyph::ALL {
            power.insert(glyph, images.add(build_van_power_icon_image(glyph)));
        }
        Self { weather, power }
    }

    pub fn weather_handle(&self, glyph: WeatherArtGlyph) -> Handle<Image> {
        self.weather[&glyph].clone()
    }

    pub fn power_handle(&self, glyph: VanPowerArtGlyph) -> Handle<Image> {
        self.power[&glyph].clone()
    }
}

fn rgba_image_from_alpha(w: u32, h: u32, alpha: &[u8], sampler: ImageSampler) -> Image {
    assert_eq!(alpha.len(), (w * h) as usize);
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for &a in alpha {
        data.extend_from_slice(&[255, 255, 255, a]);
    }
    let mut img = Image::new(
        Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    img.sampler = sampler;
    img
}

// ---------------------------------------------------------------------------
// 6 Procedural World Particle Micro-Textures
// ---------------------------------------------------------------------------

/// `4x32` RGBA8 tapered rain filament:
/// - `y = 0` is the trailing tail (`alpha = 0.0`).
/// - Smooth `u^1.8` ramp to `alpha = 1.0` specular bead in the leading `15%` head.
/// - Lateral edge columns (`x = 0, 3`) attenuated by `0.65`.
pub fn build_rain_filament_image() -> Image {
    const W: u32 = 4;
    const H: u32 = 32;
    let mut alpha = vec![0u8; (W * H) as usize];
    for y in 0..H {
        let u = y as f32 / (H - 1) as f32;
        let long_a = if u < 0.85 {
            (u / 0.85).powf(1.8)
        } else {
            // Crisp specular bead in the leading 15% head, gentle 1-texel cap at tip.
            let tip_t = (u - 0.85) / 0.15;
            if tip_t > 0.85 {
                1.0 - (tip_t - 0.85) / 0.15 * 0.25
            } else {
                1.0
            }
        };
        for x in 0..W {
            let lat_a = if x == 0 || x == W - 1 { 0.65 } else { 1.0 };
            alpha[(y * W + x) as usize] = (long_a * lat_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    rgba_image_from_alpha(W, H, &alpha, ImageSampler::linear())
}

/// `6x4` RGBA8 crisp 2-dot upward micro-crown droplet glint right at floor impact.
pub fn build_splash_crown_image() -> Image {
    const W: u32 = 6;
    const H: u32 = 4;
    #[rustfmt::skip]
    let alpha: [u8; (W * H) as usize] = [
        0,   240, 0,   0,   240, 0,
        75,  195, 0,   0,   195, 75,
        0,   110, 180, 180, 110, 0,
        0,   0,   255, 255, 0,   0,
    ];
    rgba_image_from_alpha(W, H, &alpha, ImageSampler::nearest())
}

/// `24x12` RGBA8 hollow `2:1` isometric ellipse outline (`rx = 10.5, ry = 5.0`),
/// 100% transparent interior, crisp anti-aliased `~1.0–1.2` texel perimeter ring.
pub fn build_splash_ring_iso_image() -> Image {
    const W: u32 = 24;
    const H: u32 = 12;
    let cx = 11.5_f32;
    let cy = 5.5_f32;
    let rx = 10.5_f32;
    let ry = 5.0_f32;
    let mut alpha = vec![0u8; (W * H) as usize];
    for y in 0..H {
        for x in 0..W {
            let nx = (x as f32 - cx) / rx;
            let ny = (y as f32 - cy) / ry;
            let r = (nx * nx + ny * ny).sqrt();
            // Approximate Euclidean distance to ellipse perimeter in texels via gradient.
            let gx = (x as f32 - cx) / (rx * rx);
            let gy = (y as f32 - cy) / (ry * ry);
            let grad = (gx * gx + gy * gy).sqrt().max(1e-4);
            let dist_px = ((r - 1.0) * r / grad).abs();
            // Crisp ~1.05 texel stroke with smooth 0.65px AA feather.
            let a = (1.0 - (dist_px - 0.35) / 0.70).clamp(0.0, 1.0);
            alpha[(y * W + x) as usize] = (a * 255.0).round() as u8;
        }
    }
    rgba_image_from_alpha(W, H, &alpha, ImageSampler::linear())
}

/// Three crisp pixel-art snow flake sprites: `2x2` speck, `3x3` diamond, `4x4` delicate cross.
pub fn build_snow_flake_images() -> [Image; 3] {
    #[rustfmt::skip]
    let flake_2x2: [u8; 4] = [
        215, 255,
        255, 215,
    ];
    #[rustfmt::skip]
    let flake_3x3: [u8; 9] = [
        0,   205, 0,
        205, 255, 205,
        0,   205, 0,
    ];
    #[rustfmt::skip]
    let flake_4x4: [u8; 16] = [
        0,   190, 190, 0,
        190, 255, 255, 190,
        190, 255, 255, 190,
        0,   190, 190, 0,
    ];
    // Give the 4x4 a slightly more delicate cross silhouette with softer outer corners.
    let mut cross_4x4 = flake_4x4;
    cross_4x4[0] = 65;
    cross_4x4[3] = 65;
    cross_4x4[12] = 65;
    cross_4x4[15] = 65;
    cross_4x4[1] = 225;
    cross_4x4[2] = 225;
    cross_4x4[4] = 225;
    cross_4x4[7] = 225;
    cross_4x4[8] = 225;
    cross_4x4[11] = 225;
    cross_4x4[13] = 225;
    cross_4x4[14] = 225;

    [
        rgba_image_from_alpha(2, 2, &flake_2x2, ImageSampler::nearest()),
        rgba_image_from_alpha(3, 3, &flake_3x3, ImageSampler::nearest()),
        rgba_image_from_alpha(4, 4, &cross_4x4, ImageSampler::nearest()),
    ]
}

// ---------------------------------------------------------------------------
// 24x24 Anti-Aliased SDF Stencil Rasterizer (15 UI Glyphs)
// ---------------------------------------------------------------------------

struct Canvas24 {
    alpha: [f32; (WEATHER_ICON_SIZE * WEATHER_ICON_SIZE) as usize],
}

impl Canvas24 {
    fn new() -> Self {
        Self {
            alpha: [0.0; (WEATHER_ICON_SIZE * WEATHER_ICON_SIZE) as usize],
        }
    }

    #[inline]
    fn idx(x: u32, y: u32) -> usize {
        (y * WEATHER_ICON_SIZE + x) as usize
    }

    #[inline]
    fn set_max(&mut self, x: u32, y: u32, a: f32) {
        if x < WEATHER_ICON_SIZE && y < WEATHER_ICON_SIZE {
            let i = Self::idx(x, y);
            self.alpha[i] = self.alpha[i].max(a.clamp(0.0, 1.0));
        }
    }

    /// Evaluates a signed-distance function across the canvas, drawing a soft AA fill (`d <= 0`).
    fn fill_sdf<F: Fn(f32, f32) -> f32>(&mut self, sdf: F) {
        for y in 0..WEATHER_ICON_SIZE {
            for x in 0..WEATHER_ICON_SIZE {
                let d = sdf(x as f32 + 0.5, y as f32 + 0.5);
                let a = (0.5 - d).clamp(0.0, 1.0);
                if a > 0.0 {
                    self.set_max(x, y, a);
                }
            }
        }
    }

    /// Evaluates a signed-distance function, stroking along `d == 0` with `half_w`.
    fn stroke_sdf<F: Fn(f32, f32) -> f32>(&mut self, half_w: f32, sdf: F) {
        for y in 0..WEATHER_ICON_SIZE {
            for x in 0..WEATHER_ICON_SIZE {
                let d = sdf(x as f32 + 0.5, y as f32 + 0.5).abs() - half_w;
                let a = (0.5 - d).clamp(0.0, 1.0);
                if a > 0.0 {
                    self.set_max(x, y, a);
                }
            }
        }
    }

    /// Punches out an SDF shape with a clean margin so foreground elements occlude background ones.
    fn erase_sdf<F: Fn(f32, f32) -> f32>(&mut self, margin: f32, sdf: F) {
        for y in 0..WEATHER_ICON_SIZE {
            for x in 0..WEATHER_ICON_SIZE {
                let d = sdf(x as f32 + 0.5, y as f32 + 0.5) - margin;
                let keep = (d + 0.5).clamp(0.0, 1.0);
                let i = Self::idx(x, y);
                self.alpha[i] *= keep;
            }
        }
    }

    fn stroke_segment(&mut self, ax: f32, ay: f32, bx: f32, by: f32, half_w: f32) {
        self.fill_sdf(|px, py| sd_segment(px, py, ax, ay, bx, by) - half_w);
    }

    fn fill_circle(&mut self, cx: f32, cy: f32, r: f32) {
        self.fill_sdf(|px, py| sd_circle(px, py, cx, cy, r));
    }

    fn fill_box(&mut self, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) {
        self.fill_sdf(|px, py| sd_rounded_box(px, py, cx, cy, hx, hy, r));
    }

    fn stroke_box(&mut self, cx: f32, cy: f32, hx: f32, hy: f32, r: f32, half_w: f32) {
        self.stroke_sdf(half_w, |px, py| sd_rounded_box(px, py, cx, cy, hx, hy, r));
    }

    /// Draws a crisp 4-point pinpoint star.
    fn draw_star(&mut self, cx: f32, cy: f32, r: f32) {
        self.stroke_segment(cx - r, cy, cx + r, cy, 0.42);
        self.stroke_segment(cx, cy - r, cx, cy + r, 0.42);
        self.fill_circle(cx, cy, 0.65);
    }

    /// Draws a clean symmetric cloud SDF centered around `(cx, cy)` scaled by `s`.
    fn cloud_sdf(px: f32, py: f32, cx: f32, cy: f32, s: f32) -> f32 {
        // Fill bottom gap cleanly with a slightly taller base box so no inner cusp dot forms.
        let base = sd_rounded_box(px, py, cx, cy + 1.9 * s, 6.2 * s, 2.5 * s, 2.2 * s);
        let left = sd_circle(px, py, cx - 3.6 * s, cy + 0.6 * s, 3.3 * s);
        let mid = sd_circle(px, py, cx - 0.1 * s, cy - 1.5 * s, 4.1 * s);
        let right = sd_circle(px, py, cx + 3.9 * s, cy + 0.8 * s, 3.0 * s);
        base.min(left).min(mid).min(right)
    }

    fn draw_cloud(&mut self, cx: f32, cy: f32, s: f32, stroke_half_w: f32) {
        self.erase_sdf(0.85, |px, py| Self::cloud_sdf(px, py, cx, cy, s));
        self.stroke_sdf(stroke_half_w, |px, py| Self::cloud_sdf(px, py, cx, cy, s));
    }

    /// Draws a sleek wind streamline ending in an open curl.
    fn draw_wind_line(
        &mut self,
        x0: f32,
        x1: f32,
        y: f32,
        curl_r: f32,
        curl_up: bool,
        half_w: f32,
    ) {
        self.stroke_segment(x0, y, x1, y, half_w);
        let cy = if curl_up { y - curl_r } else { y + curl_r };
        let start_ang = if curl_up {
            std::f32::consts::FRAC_PI_2
        } else {
            -std::f32::consts::FRAC_PI_2
        };
        let sweep = if curl_up { -3.55_f32 } else { 3.55_f32 };
        let steps = 14;
        let mut prev_x = x1 + curl_r * start_ang.cos();
        let mut prev_y = cy + curl_r * start_ang.sin();
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let ang = start_ang + sweep * t;
            let nx = x1 + curl_r * ang.cos();
            let ny = cy + curl_r * ang.sin();
            self.stroke_segment(prev_x, prev_y, nx, ny, half_w);
            prev_x = nx;
            prev_y = ny;
        }
    }

    fn into_image(mut self) -> Image {
        // Guarantee a crisp >=1px transparent border margin on every 24x24 glyph.
        for i in 0..WEATHER_ICON_SIZE {
            self.alpha[Self::idx(i, 0)] = 0.0;
            self.alpha[Self::idx(i, WEATHER_ICON_SIZE - 1)] = 0.0;
            self.alpha[Self::idx(0, i)] = 0.0;
            self.alpha[Self::idx(WEATHER_ICON_SIZE - 1, i)] = 0.0;
        }
        let bytes: Vec<u8> = self
            .alpha
            .iter()
            .map(|&a| (a.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect();
        rgba_image_from_alpha(
            WEATHER_ICON_SIZE,
            WEATHER_ICON_SIZE,
            &bytes,
            ImageSampler::linear(),
        )
    }
}

#[inline]
fn sd_circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    out + inside - r
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

#[inline]
fn sd_crescent(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    let outer = sd_circle(px, py, cx, cy, r);
    let cutout = sd_circle(px, py, cx + r * 0.48, cy - r * 0.34, r * 0.80);
    outer.max(-cutout)
}

pub fn build_weather_icon_image(glyph: WeatherArtGlyph) -> Image {
    let mut c = Canvas24::new();
    match glyph {
        WeatherArtGlyph::ClearMoon => {
            c.fill_sdf(|px, py| sd_crescent(px, py, 10.6, 12.6, 7.2));
            c.draw_star(17.6, 6.8, 1.8);
            c.draw_star(19.4, 12.8, 1.2);
        }
        WeatherArtGlyph::PartlyCloudy => {
            c.fill_sdf(|px, py| sd_crescent(px, py, 16.0, 7.8, 4.8));
            c.draw_cloud(10.2, 14.2, 0.90, 0.90);
        }
        WeatherArtGlyph::Overcast => {
            c.draw_cloud(13.8, 9.6, 0.72, 0.82);
            c.draw_cloud(10.2, 13.8, 0.92, 0.92);
        }
        WeatherArtGlyph::WindSteady => {
            c.draw_wind_line(3.6, 14.2, 8.6, 2.2, true, 0.88);
            c.draw_wind_line(3.2, 17.8, 12.4, 2.0, false, 0.88);
            c.draw_wind_line(5.2, 12.8, 16.0, 1.9, false, 0.82);
        }
        WeatherArtGlyph::WindGusts => {
            c.draw_wind_line(2.8, 15.0, 8.4, 2.6, true, 0.95);
            c.draw_wind_line(2.8, 18.6, 12.8, 2.2, false, 0.95);
            c.stroke_segment(4.4, 17.4, 10.4, 17.4, 0.82);
            c.stroke_segment(12.2, 17.4, 14.8, 17.4, 0.82);
        }
        WeatherArtGlyph::Drizzle => {
            c.draw_cloud(12.0, 9.4, 0.95, 0.92);
            for (x, y) in [(8.2, 16.6), (12.6, 18.0), (16.4, 16.4)] {
                c.stroke_segment(x, y, x - 0.9, y + 2.0, 0.72);
            }
        }
        WeatherArtGlyph::RainSteady => {
            c.draw_cloud(12.0, 9.0, 0.95, 0.92);
            for (x, y) in [(7.4, 15.6), (10.9, 16.2), (14.4, 15.6), (17.5, 16.2)] {
                c.stroke_segment(x, y, x - 1.5, y + 3.8, 0.78);
            }
        }
        WeatherArtGlyph::RainPouring => {
            c.draw_cloud(12.0, 8.2, 0.98, 0.94);
            for (x, y) in [
                (6.4, 14.2),
                (9.2, 15.0),
                (12.0, 14.2),
                (14.8, 15.0),
                (17.6, 14.2),
            ] {
                c.stroke_segment(x, y, x - 2.0, y + 5.2, 0.78);
            }
        }
        WeatherArtGlyph::Thunderstorm => {
            c.draw_cloud(12.0, 8.2, 0.96, 0.92);
            // Crisp jagged lightning bolt cleanly punched from cloud bottom.
            c.stroke_segment(12.8, 12.2, 9.8, 16.2, 0.92);
            c.stroke_segment(9.8, 16.2, 13.6, 16.2, 0.92);
            c.stroke_segment(13.6, 16.2, 10.6, 20.6, 0.92);
            // Flanking rain ticks.
            c.stroke_segment(6.8, 15.2, 5.6, 18.2, 0.68);
            c.stroke_segment(17.8, 15.2, 16.6, 18.2, 0.68);
        }
        WeatherArtGlyph::SleetMix => {
            c.draw_cloud(12.0, 8.6, 0.94, 0.90);
            // Two slanted rain ticks alternating with two tiny snow crystals.
            c.stroke_segment(7.0, 15.4, 5.8, 19.2, 0.76);
            c.stroke_segment(14.2, 15.4, 13.0, 19.2, 0.76);
            c.draw_star(10.6, 17.8, 1.7);
            c.draw_star(17.8, 17.8, 1.7);
        }
        WeatherArtGlyph::Snow => {
            // Crisp 6-axis symmetric crystalline snowflake.
            let cx = 12.0;
            let cy = 12.0;
            let r = 8.4;
            for k in 0..3 {
                let ang = k as f32 * std::f32::consts::FRAC_PI_3 - std::f32::consts::FRAC_PI_2;
                let dx = ang.cos();
                let dy = ang.sin();
                c.stroke_segment(cx - dx * r, cy - dy * r, cx + dx * r, cy + dy * r, 0.85);
            }
            for k in 0..6 {
                let ang = k as f32 * std::f32::consts::FRAC_PI_3 - std::f32::consts::FRAC_PI_2;
                let bx = cx + ang.cos() * 5.2;
                let by = cy + ang.sin() * 5.2;
                for side in [-1.0_f32, 1.0_f32] {
                    let b_ang = ang + side * 0.85;
                    c.stroke_segment(bx, by, bx + b_ang.cos() * 2.5, by + b_ang.sin() * 2.5, 0.68);
                }
            }
            c.fill_circle(cx, cy, 1.3);
        }
    }
    c.into_image()
}

pub fn build_van_power_icon_image(glyph: VanPowerArtGlyph) -> Image {
    let mut c = Canvas24::new();
    match glyph {
        VanPowerArtGlyph::ShorePowerOk => {
            // Clean AC plug: 2 prongs + body + cord tail.
            c.stroke_segment(9.2, 4.0, 9.2, 8.6, 0.92);
            c.stroke_segment(14.8, 4.0, 14.8, 8.6, 0.92);
            c.fill_box(12.0, 11.4, 5.2, 3.2, 1.6);
            c.fill_box(12.0, 15.2, 2.6, 1.6, 0.8);
            c.stroke_segment(12.0, 16.4, 12.0, 20.0, 0.90);
        }
        VanPowerArtGlyph::ShorePowerSag => {
            // AC plug slightly shifted left + sharp sagging warning bolt at bottom-right.
            c.stroke_segment(7.8, 4.0, 7.8, 8.2, 0.88);
            c.stroke_segment(13.0, 4.0, 13.0, 8.2, 0.88);
            c.stroke_box(10.4, 11.0, 4.8, 3.0, 1.4, 0.88);
            c.stroke_segment(10.4, 14.2, 10.4, 18.8, 0.85);
            c.erase_sdf(0.95, |px, py| sd_circle(px, py, 16.8, 16.2, 3.8));
            // Small sharp sag/voltage bolt.
            c.stroke_segment(17.8, 11.6, 15.0, 16.0, 0.85);
            c.stroke_segment(15.0, 16.0, 18.4, 16.0, 0.85);
            c.stroke_segment(18.4, 16.0, 15.8, 20.2, 0.85);
        }
        VanPowerArtGlyph::UpsBattery4
        | VanPowerArtGlyph::UpsBattery3
        | VanPowerArtGlyph::UpsBattery2
        | VanPowerArtGlyph::UpsBattery1 => {
            let filled = match glyph {
                VanPowerArtGlyph::UpsBattery4 => 4,
                VanPowerArtGlyph::UpsBattery3 => 3,
                VanPowerArtGlyph::UpsBattery2 => 2,
                VanPowerArtGlyph::UpsBattery1 => 1,
                _ => 0,
            };
            // Horizontal battery body with terminal nub + 4 stepped internal bar slots.
            c.stroke_box(11.0, 12.0, 8.0, 4.8, 1.2, 0.85);
            c.fill_box(20.1, 12.0, 1.15, 2.1, 0.45);
            for (i, bx) in [6.3_f32, 9.4, 12.5, 15.6].into_iter().enumerate() {
                if i < filled {
                    c.fill_box(bx, 12.0, 1.0, 2.6, 0.25);
                } else {
                    // Subtle faint empty-slot silhouette so remaining capacity reads clearly.
                    c.fill_sdf(|px, py| sd_rounded_box(px, py, bx, 12.0, 0.9, 2.4, 0.2));
                    let i_slot =
                        |px: f32, py: f32| sd_rounded_box(px, py, bx, 12.0, 0.95, 2.5, 0.2);
                    for y in 0..WEATHER_ICON_SIZE {
                        for x in 0..WEATHER_ICON_SIZE {
                            let d = i_slot(x as f32 + 0.5, y as f32 + 0.5);
                            if d < 0.0 {
                                c.alpha[Canvas24::idx(x, y)] = 0.22;
                            }
                        }
                    }
                }
            }
        }
        VanPowerArtGlyph::UpsDepleted => {
            // Hollow battery outline + bold diagonal slash.
            c.stroke_box(11.0, 12.0, 7.4, 4.8, 1.2, 0.88);
            c.fill_box(19.6, 12.0, 1.2, 2.1, 0.5);
            c.erase_sdf(0.85, |px, py| sd_segment(px, py, 5.2, 18.6, 17.6, 5.4));
            c.stroke_segment(5.2, 18.6, 17.6, 5.4, 1.05);
        }
    }
    c.into_image()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_rgba_bytes(img: &Image) -> &[u8] {
        img.data
            .as_deref()
            .expect("procedural image must have data")
    }

    fn assert_strictly_white_rgb(img: &Image, name: &str) {
        let data = image_rgba_bytes(img);
        for (i, px) in data.as_chunks::<4>().0.iter().enumerate() {
            if px[3] > 0 {
                assert_eq!(
                    &px[0..3],
                    &[255, 255, 255],
                    "{name}: pixel {i} has non-white RGB {:?}",
                    &px[0..3]
                );
            }
        }
    }

    #[test]
    fn particle_textures_have_exact_dimensions_and_hollow_iso_ring() {
        let rain = build_rain_filament_image();
        assert_eq!((rain.width(), rain.height()), (4, 32));
        assert_strictly_white_rgb(&rain, "rain_filament");
        let rdata = image_rgba_bytes(&rain);
        // Tail (row 0) transparent, head (row 30, inner col 1) crisp opaque bead.
        assert_eq!(rdata[3], 0);
        assert!(rdata[((30 * 4 + 1) * 4) + 3] >= 250);
        // Lateral edge attenuated relative to inner column.
        assert!(rdata[((20 * 4) * 4) + 3] < rdata[((20 * 4 + 1) * 4) + 3]);

        let crown = build_splash_crown_image();
        assert_eq!((crown.width(), crown.height()), (6, 4));
        assert_strictly_white_rgb(&crown, "splash_crown");

        let ring = build_splash_ring_iso_image();
        assert_eq!((ring.width(), ring.height()), (24, 12));
        assert_strictly_white_rgb(&ring, "splash_ring_iso");
        let gdata = image_rgba_bytes(&ring);
        let center_a = gdata[((6 * 24 + 12) * 4) + 3];
        assert_eq!(center_a, 0, "splash_ring_iso must be hollow at center");
        let right_edge_a = gdata[((6 * 24 + 22) * 4) + 3];
        let bottom_edge_a = gdata[((10 * 24 + 12) * 4) + 3];
        assert!(right_edge_a > 120, "expected bright ring right perimeter");
        assert!(bottom_edge_a > 120, "expected bright ring bottom perimeter");

        let [s2, s3, s4] = build_snow_flake_images();
        assert_eq!((s2.width(), s2.height()), (2, 2));
        assert_eq!((s3.width(), s3.height()), (3, 3));
        assert_eq!((s4.width(), s4.height()), (4, 4));
        assert_strictly_white_rgb(&s2, "snow_2x2");
        assert_strictly_white_rgb(&s3, "snow_3x3");
        assert_strictly_white_rgb(&s4, "snow_4x4");
    }

    #[test]
    fn all_15_ui_icons_are_24x24_white_monochrome_with_clean_padding() {
        let check_icon = |img: &Image, name: &str| {
            assert_eq!((img.width(), img.height()), (24, 24), "{name}");
            assert_strictly_white_rgb(img, name);
            let data = image_rgba_bytes(img);
            let mut non_empty = 0usize;
            for y in 0..24 {
                for x in 0..24 {
                    let a = data[((y * 24 + x) * 4) + 3];
                    if a > 0 {
                        non_empty += 1;
                        assert!(
                            (1..23).contains(&x) && (1..23).contains(&y),
                            "{name}: pixel ({x},{y}) violates >=1px border margin"
                        );
                    }
                }
            }
            assert!(
                non_empty >= 12,
                "{name}: icon appears empty ({non_empty} px)"
            );
        };

        for glyph in WeatherArtGlyph::ALL {
            check_icon(&build_weather_icon_image(glyph), glyph.label());
        }
        for glyph in VanPowerArtGlyph::ALL {
            check_icon(&build_van_power_icon_image(glyph), glyph.label());
        }
    }

    // Minimal 5x7 uppercase bitmap font for clean labeled audit contact sheets.
    fn glyph_5x7(ch: char) -> [u8; 7] {
        match ch {
            'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
            'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
            'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
            'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
            'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
            'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
            'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
            'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
            'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
            'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
            'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
            'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
            'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
            'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
            'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
            'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
            'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
            'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
            'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
            'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
            '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
            ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
            '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
            '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
            '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
            '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
            '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
            '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
            '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
            '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
            ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
            '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
            _ => [0x00; 7],
        }
    }

    fn draw_text(
        sheet: &mut image::RgbaImage,
        text: &str,
        x0: u32,
        y0: u32,
        scale: u32,
        color: [u8; 4],
    ) {
        let mut cx = x0;
        for ch in text.chars() {
            let rows = glyph_5x7(ch.to_ascii_uppercase());
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..5u32 {
                    if (bits >> (4 - rx)) & 1 == 1 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                let px = cx + rx * scale + sx;
                                let py = y0 + ry as u32 * scale + sy;
                                if px < sheet.width() && py < sheet.height() {
                                    sheet.put_pixel(px, py, image::Rgba(color));
                                }
                            }
                        }
                    }
                }
            }
            cx += 6 * scale;
        }
    }

    fn blit_zoomed(
        sheet: &mut image::RgbaImage,
        src: &Image,
        dst_x: u32,
        dst_y: u32,
        zoom: u32,
        tint: [f32; 3],
    ) {
        let sw = src.width();
        let sh = src.height();
        let data = image_rgba_bytes(src);
        for sy in 0..sh {
            for sx in 0..sw {
                let sa = data[((sy * sw + sx) * 4 + 3) as usize] as f32 / 255.0;
                if sa <= 0.0 {
                    continue;
                }
                for dy in 0..zoom {
                    for dx in 0..zoom {
                        let px = dst_x + sx * zoom + dx;
                        let py = dst_y + sy * zoom + dy;
                        if px >= sheet.width() || py >= sheet.height() {
                            continue;
                        }
                        let bg = sheet.get_pixel(px, py).0;
                        let r = (bg[0] as f32 * (1.0 - sa) + tint[0] * 255.0 * sa).round() as u8;
                        let g = (bg[1] as f32 * (1.0 - sa) + tint[1] * 255.0 * sa).round() as u8;
                        let b = (bg[2] as f32 * (1.0 - sa) + tint[2] * 255.0 * sa).round() as u8;
                        sheet.put_pixel(px, py, image::Rgba([r, g, b, 255]));
                    }
                }
            }
        }
    }

    fn draw_box(sheet: &mut image::RgbaImage, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
        for dx in 0..w {
            sheet.put_pixel(x + dx, y, image::Rgba(color));
            sheet.put_pixel(x + dx, y + h - 1, image::Rgba(color));
        }
        for dy in 0..h {
            sheet.put_pixel(x, y + dy, image::Rgba(color));
            sheet.put_pixel(x + w - 1, y + dy, image::Rgba(color));
        }
    }

    #[test]
    #[ignore = "exports PNG contact sheet to temp dir for manual visual inspection"]
    fn export_weather_procedural_art_audit_contact_sheet() {
        let out_path = std::env::temp_dir().join("weather_procedural_art_audit.png");
        let bg = image::Rgba([0x0B, 0x11, 0x18, 255]); // Midnight slate #0B1118
        let grid_col = [0x1C, 0x2B, 0x3A, 255];
        let label_col = [0xA8, 0xC4, 0xD8, 255];
        let cyan = [0.78_f32, 0.90, 0.98];
        let amber = [1.0_f32, 0.72, 0.22];
        let crimson = [0.96_f32, 0.30, 0.30];

        let cols = 7u32;
        let cell_w = 148u32;
        let cell_h = 136u32;
        let margin = 24u32;
        let sheet_w = margin * 2 + cols * cell_w;
        let sheet_h = 740u32;
        let mut sheet = image::RgbaImage::from_pixel(sheet_w, sheet_h, bg);

        draw_text(
            &mut sheet,
            "SPEC 21 V3 - PURE-RUST PROCEDURAL WEATHER ART AUDIT (4X / 8X)",
            margin,
            16,
            2,
            [0xC6, 0xE6, 0xFA, 255],
        );

        // Section 1: 11 Weather Glyphs (4x zoom = 96x96)
        draw_text(
            &mut sheet,
            "WEATHER ICONS (24X24 AT 4X ZOOM)",
            margin,
            46,
            1,
            label_col,
        );
        for (idx, glyph) in WeatherArtGlyph::ALL.iter().enumerate() {
            let col = idx as u32 % cols;
            let row = idx as u32 / cols;
            let cx = margin + col * cell_w;
            let cy = 62 + row * cell_h;
            draw_box(&mut sheet, cx + 4, cy + 4, cell_w - 8, cell_h - 8, grid_col);
            let tint = match glyph {
                WeatherArtGlyph::Thunderstorm => amber,
                WeatherArtGlyph::WindGusts => [0.90, 0.95, 1.0],
                WeatherArtGlyph::SleetMix => [0.82, 0.90, 1.0],
                _ => cyan,
            };
            let img = build_weather_icon_image(*glyph);
            blit_zoomed(&mut sheet, &img, cx + (cell_w - 96) / 2, cy + 12, 4, tint);
            let text_w = glyph.label().len() as u32 * 6;
            draw_text(
                &mut sheet,
                glyph.label(),
                cx + (cell_w.saturating_sub(text_w)) / 2,
                cy + 114,
                1,
                label_col,
            );
        }

        // Section 2: 7 Van Power Glyphs (4x zoom = 96x96)
        let pow_y = 62 + 2 * cell_h + 18;
        draw_text(
            &mut sheet,
            "VAN POWER ICONS (24X24 AT 4X ZOOM)",
            margin,
            pow_y - 14,
            1,
            label_col,
        );
        for (idx, glyph) in VanPowerArtGlyph::ALL.iter().enumerate() {
            let col = idx as u32;
            let cx = margin + col * cell_w;
            let cy = pow_y;
            draw_box(&mut sheet, cx + 4, cy + 4, cell_w - 8, cell_h - 8, grid_col);
            let tint = match glyph {
                VanPowerArtGlyph::ShorePowerOk
                | VanPowerArtGlyph::UpsBattery4
                | VanPowerArtGlyph::UpsBattery3 => cyan,
                VanPowerArtGlyph::ShorePowerSag | VanPowerArtGlyph::UpsBattery2 => amber,
                VanPowerArtGlyph::UpsBattery1 | VanPowerArtGlyph::UpsDepleted => crimson,
            };
            let img = build_van_power_icon_image(*glyph);
            blit_zoomed(&mut sheet, &img, cx + (cell_w - 96) / 2, cy + 12, 4, tint);
            let text_w = glyph.label().len() as u32 * 6;
            draw_text(
                &mut sheet,
                glyph.label(),
                cx + (cell_w.saturating_sub(text_w)) / 2,
                cy + 114,
                1,
                label_col,
            );
        }

        // Section 3: 6 Particle Micro-Textures (4x and 8x zoom)
        let pt_y = pow_y + cell_h + 26;
        draw_text(
            &mut sheet,
            "WORLD PARTICLE MICRO-TEXTURES (4X AND 8X ZOOM)",
            margin,
            pt_y - 14,
            1,
            label_col,
        );
        let rain = build_rain_filament_image();
        let crown = build_splash_crown_image();
        let ring = build_splash_ring_iso_image();
        let [s2, s3, s4] = build_snow_flake_images();
        let particles: [(&str, &Image, u32); 6] = [
            ("RAIN 4X32 (4X)", &rain, 4),
            ("CROWN 6X4 (8X)", &crown, 8),
            ("ISO RING 24X12 (4X)", &ring, 4),
            ("SNOW 2X2 (8X)", &s2, 8),
            ("SNOW 3X3 (8X)", &s3, 8),
            ("SNOW 4X4 (8X)", &s4, 8),
        ];
        let p_h = 190u32;
        for (idx, (label, img, zoom)) in particles.iter().enumerate() {
            let cx = margin + idx as u32 * cell_w;
            let cy = pt_y;
            draw_box(&mut sheet, cx + 4, cy + 4, cell_w - 8, p_h - 8, grid_col);
            let zw = img.width() * zoom;
            let zh = img.height() * zoom;
            let px = cx + (cell_w.saturating_sub(zw)) / 2;
            let py = cy + (152u32.saturating_sub(zh)) / 2 + 8;
            draw_box(
                &mut sheet,
                px - 1,
                py - 1,
                zw + 2,
                zh + 2,
                [0x24, 0x35, 0x46, 255],
            );
            blit_zoomed(&mut sheet, img, px, py, *zoom, cyan);
            let text_w = label.len() as u32 * 6;
            draw_text(
                &mut sheet,
                label,
                cx + (cell_w.saturating_sub(text_w)) / 2,
                cy + p_h - 24,
                1,
                label_col,
            );
        }

        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        sheet
            .save(&out_path)
            .expect("failed to export weather_procedural_art_audit.png");
    }
}
