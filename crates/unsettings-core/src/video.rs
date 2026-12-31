use bevy::prelude::*;
use enum_iterator::Sequence;
use serde::{Deserialize, Serialize};

#[derive(Component, Resource, Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(default)]
pub struct VideoSettings {
    pub window_size: WindowSize,
    pub aspect_ratio: AspectRatio,
    pub ui_scale: Scale,
    pub font_scale: Scale,
    pub max_upscale_factor: UpscaleFactorChoice,
    pub quality: VideoQuality,
}

#[expect(non_camel_case_types)]
#[derive(Debug, Clone, Copy)]
pub enum VideoSettingsValue {
    window_size(WindowSize),
    aspect_ratio(AspectRatio),
    ui_scale(Scale),
    font_scale(Scale),
    max_upscale_factor(UpscaleFactorChoice),
    quality(VideoQuality),
}

#[derive(
    Reflect,
    Component,
    Serialize,
    Deserialize,
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    Sequence,
    strum::Display,
    strum::EnumIter,
)]
pub enum VideoQuality {
    #[strum(to_string = "Very Low")]
    VeryLow,
    Low,
    Medium,
    #[default]
    High,
}

impl VideoQuality {
    pub fn to_quality_factor3(&self) -> f32 {
        match self {
            VideoQuality::High => 1.0,
            VideoQuality::Medium => 0.3,
            VideoQuality::Low => 0.1,
            VideoQuality::VeryLow => 0.05,
        }
    }
    pub fn to_quality_factor2(&self) -> f32 {
        match self {
            VideoQuality::High => 1.0,
            VideoQuality::Medium => 0.5,
            VideoQuality::Low => 0.25,
            VideoQuality::VeryLow => 0.1,
        }
    }
    pub fn to_quality_factor1(&self) -> f32 {
        match self {
            VideoQuality::High => 1.0,
            VideoQuality::Medium => 0.707,
            VideoQuality::Low => 0.5,
            VideoQuality::VeryLow => 0.3,
        }
    }
}

#[derive(
    Reflect,
    Component,
    Serialize,
    Deserialize,
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    Sequence,
    strum::Display,
    strum::EnumIter,
)]
pub enum UpscaleFactorChoice {
    #[default]
    #[strum(to_string = "Native (1x)")]
    Native,
    #[strum(to_string = "2x")]
    Upscale2x,
    #[strum(to_string = "3x")]
    Upscale3x,
    #[strum(to_string = "4x")]
    Upscale4x,
    #[strum(to_string = "6x")]
    Upscale6x,
}

impl UpscaleFactorChoice {
    pub fn factor(&self) -> u32 {
        match self {
            UpscaleFactorChoice::Native => 1,
            UpscaleFactorChoice::Upscale2x => 2,
            UpscaleFactorChoice::Upscale3x => 3,
            UpscaleFactorChoice::Upscale4x => 4,
            UpscaleFactorChoice::Upscale6x => 6,
        }
    }
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            window_size: WindowSize::Medium,
            aspect_ratio: AspectRatio::Ar16_9,
            ui_scale: Scale::Scale100,
            font_scale: Scale::Scale100,
            max_upscale_factor: UpscaleFactorChoice::Upscale6x,
            quality: VideoQuality::High,
        }
    }
}

impl VideoSettings {
    /// Applies the lowest in-memory graphics quality settings (suitable for
    /// software-rendered captures like Mesa `lavapipe`).
    pub fn apply_low_graphics(&mut self) {
        self.quality = VideoQuality::VeryLow;
        self.max_upscale_factor = UpscaleFactorChoice::Native;
    }
}

#[derive(
    Reflect, Component, Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, Sequence,
)]
pub enum WindowSize {
    Small,
    #[default]
    Medium,
    Big,
}

#[derive(
    Reflect, Component, Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, Sequence,
)]
pub enum AspectRatio {
    Ar4_3,
    #[default]
    Ar16_10,
    Ar16_9,
}
#[derive(
    Reflect, Component, Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, Sequence,
)]
pub enum Scale {
    Scale080,
    Scale090,
    #[default]
    Scale100,
    Scale110,
    Scale120,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_low_graphics_sets_low_quality_and_native_upscale_only() {
        let mut settings = VideoSettings {
            window_size: WindowSize::Big,
            aspect_ratio: AspectRatio::Ar16_10,
            ui_scale: Scale::Scale120,
            font_scale: Scale::Scale090,
            max_upscale_factor: UpscaleFactorChoice::Upscale6x,
            quality: VideoQuality::High,
        };

        settings.apply_low_graphics();

        assert_eq!(settings.quality, VideoQuality::VeryLow);
        assert_eq!(settings.max_upscale_factor, UpscaleFactorChoice::Native);
        assert_eq!(settings.window_size, WindowSize::Big);
        assert_eq!(settings.aspect_ratio, AspectRatio::Ar16_10);
        assert_eq!(settings.ui_scale, Scale::Scale120);
        assert_eq!(settings.font_scale, Scale::Scale090);
    }

    #[test]
    fn v0_3_1_video_settings_ron_deserializes_with_defaults() {
        let v031_ron = r#"VideoSettings(
    window_size: Big,
    aspect_ratio: Ar16_9,
    ui_scale: Scale110,
    font_scale: Scale090,
)"#;

        let parsed: VideoSettings =
            ron::from_str(v031_ron).expect("v0.3.1 VideoSettings RON must deserialize");

        assert_eq!(parsed.window_size, WindowSize::Big);
        assert_eq!(parsed.aspect_ratio, AspectRatio::Ar16_9);
        assert_eq!(parsed.ui_scale, Scale::Scale110);
        assert_eq!(parsed.font_scale, Scale::Scale090);
        assert_eq!(parsed.max_upscale_factor, UpscaleFactorChoice::Upscale6x);
        assert_eq!(parsed.quality, VideoQuality::High);
    }
}
