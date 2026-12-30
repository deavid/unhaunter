//! ## Gear Module
//!
//! This module defines the gear system for the game, including:
//!
//! * Different types of gear available to the player.
//!
//! * A common interface for interacting with gear (`GearUsable` trait).
//!
//! * Functions for updating gear state based on player actions and game conditions.
//!
//! * Visual representations of gear using sprites and animations.
//!
//! The gear system allows players to equip and use various tools to investigate
//! paranormal activity, gather evidence, and ultimately banish ghosts.
pub mod assets;
pub mod catalog;
pub mod components;
pub mod difficulty_ext;
pub mod drop_placement;
pub mod events;
pub mod messages;
pub mod resources;
pub mod types;
pub mod ui;
