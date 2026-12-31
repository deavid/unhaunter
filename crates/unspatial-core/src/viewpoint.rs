use bevy::prelude::*;

use crate::direction::Direction;
use crate::position::Position;

/// Kind of remote camera feed currently viewed via [`ActiveViewpoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteFeedKind {
    /// Stationary tripod/floor-deployed `GearKind::Videocam`.
    Videocam,
    /// Living teammate's shoulder/helmet bodycam (`PlayerSprite`).
    Bodycam,
}

/// Active rendering / visibility / spatial-audio viewpoint mode for the local client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    /// Normal gameplay: centered on `MainPlayer`.
    #[default]
    LocalPlayer,
    /// Watching a remote `Videocam` or teammate `Bodycam` (e.g. Truck `Camera Feed` or spectating).
    RemoteFeed {
        entity: Entity,
        kind: RemoteFeedKind,
    },
}

/// Client-side single-pipeline viewpoint resource read by camera follow, visibility raycasting,
/// exposure adaptation, tile lighting radius, spatial audio attenuation, and visual evidence
/// perception.
///
/// Defaults to [`ViewMode::LocalPlayer`] so single-player and normal field gameplay behave
/// identically when no remote feed is active.
#[derive(Resource, Debug, Clone)]
pub struct ActiveViewpoint {
    pub mode: ViewMode,
    /// Entity currently driving the viewpoint (`MainPlayer` in `LocalPlayer` mode, or the
    /// watched `Videocam` / teammate `PlayerSprite` in `RemoteFeed` mode).
    pub entity: Option<Entity>,
    pub position: Position,
    pub direction: Direction,
    /// Monotonically incremented whenever `mode` or `entity` changes so consumers can perform
    /// instant camera cuts and force a full tile-lighting radius refresh.
    pub generation: u64,
    /// Current `[0.0, 1.0]` RF line-of-transmission interference on the active remote feed
    /// (used to mildly duck/muffle CCTV mic audio during RF link static).
    pub rf_loss: f32,
}

impl Default for ActiveViewpoint {
    fn default() -> Self {
        Self {
            mode: ViewMode::LocalPlayer,
            entity: None,
            position: Position::new_i64(0, 0, 0),
            direction: Direction::zero(),
            generation: 0,
            rf_loss: 0.0,
        }
    }
}

impl ActiveViewpoint {
    /// Returns `true` when currently retargeted onto a remote `Videocam` or teammate `Bodycam`.
    pub fn is_remote_feed(&self) -> bool {
        matches!(self.mode, ViewMode::RemoteFeed { .. })
    }

    /// Returns the active [`RemoteFeedKind`] if in [`ViewMode::RemoteFeed`].
    pub fn remote_kind(&self) -> Option<RemoteFeedKind> {
        match self.mode {
            ViewMode::RemoteFeed { kind, .. } => Some(kind),
            ViewMode::LocalPlayer => None,
        }
    }

    /// Updates the active mode/entity/transform, bumping [`Self::generation`] whenever the target
    /// switches so downstream consumers cut cleanly without lerping across floors.
    pub fn set_target(
        &mut self,
        mode: ViewMode,
        entity: Option<Entity>,
        position: Position,
        direction: Direction,
    ) {
        if self.mode != mode || self.entity != entity {
            self.generation = self.generation.wrapping_add(1);
        }
        self.mode = mode;
        self.entity = entity;
        self.position = position;
        self.direction = direction;
    }

    /// Resets back to [`ViewMode::LocalPlayer`] (bumping `generation` if previously remote).
    pub fn reset_to_local(&mut self) {
        if self.mode != ViewMode::LocalPlayer {
            self.generation = self.generation.wrapping_add(1);
            self.mode = ViewMode::LocalPlayer;
            self.entity = None;
        }
        self.rf_loss = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_viewpoint_bumps_generation_only_on_target_switch() {
        let mut vp = ActiveViewpoint::default();
        assert!(!vp.is_remote_feed());
        assert_eq!(vp.generation, 0);

        let cam_a = Entity::from_bits(10);
        let cam_b = Entity::from_bits(20);

        vp.set_target(
            ViewMode::RemoteFeed {
                entity: cam_a,
                kind: RemoteFeedKind::Videocam,
            },
            Some(cam_a),
            Position::new_i64(5, 6, 1),
            Direction {
                dx: 1.0,
                dy: 0.0,
                dz: 0.0,
            },
        );
        assert!(vp.is_remote_feed());
        assert_eq!(vp.generation, 1);

        // Same entity moving/panning must NOT bump generation.
        vp.set_target(
            ViewMode::RemoteFeed {
                entity: cam_a,
                kind: RemoteFeedKind::Videocam,
            },
            Some(cam_a),
            Position::new_i64(5, 6, 1),
            Direction {
                dx: 0.0,
                dy: 1.0,
                dz: 0.0,
            },
        );
        assert_eq!(vp.generation, 1);

        // Switching to another entity bumps generation.
        vp.set_target(
            ViewMode::RemoteFeed {
                entity: cam_b,
                kind: RemoteFeedKind::Bodycam,
            },
            Some(cam_b),
            Position::new_i64(8, 9, 0),
            Direction::zero(),
        );
        assert_eq!(vp.generation, 2);

        // Returning to local bumps generation once; repeated reset is a no-op.
        vp.reset_to_local();
        assert!(!vp.is_remote_feed());
        assert_eq!(vp.generation, 3);
        vp.reset_to_local();
        assert_eq!(vp.generation, 3);
    }
}
