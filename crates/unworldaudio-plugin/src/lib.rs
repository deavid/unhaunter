//! Vertical world-audio plugin for Unhaunter.
//!
//! Owns grounded mundane house soundscape cues (wood creaks, pipe knocks, window
//! rattles, appliance clicks, per-floor refrigerator hum) and the unified Spec 21 v3
//! `ExteriorMasterBus` 4-tap weather audio, binaural portals, and 3D azimuthal thunder.

pub(crate) mod debug_mixer_hud;
pub(crate) mod mundane_house;
pub mod plugin;
pub(crate) mod weather_bus;
