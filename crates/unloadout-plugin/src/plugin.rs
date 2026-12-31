use bevy::prelude::*;
use uncommon_states_core::UIContextState;
use unlobby_core::states::LobbyScreen;
use unreplicon_core::resources::LocalPlayerRole;

pub use crate::state::{LoadoutStagingContext, LoadoutStagingMode, LoadoutStatusBanner};

/// Shared Equipment Shop, Persistent Locker & Pre-Mission Van Stash plugin (Spec 19).
///
/// Serves both:
/// - `UIContextState::LoadoutStaging` (Solo pre-launch & Main Menu Shop-only mode)
/// - `LobbyScreen::Loadout` (9-player Multiplayer Lobby with contributor pips)
///
/// Also hosts the client-side `LockedVanManifest` escrow mover and `MissionGearSettlement`
/// receiver so settlement always runs on player-bearing nodes regardless of current UI screen.
pub struct UnhaunterLoadoutPlugin;

impl Plugin for UnhaunterLoadoutPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<unprofile_core::events::DepositStakedEvent>()
            .init_resource::<LoadoutStagingContext>()
            .init_resource::<LoadoutStatusBanner>()
            .init_resource::<crate::state::DeployInFlight>()
            .init_resource::<crate::state::StagedMapSeed>()
            .init_resource::<crate::ui::DifficultySyncState>()
            .init_resource::<crate::ui::AutoPackOnEntryPending>()
            .init_resource::<crate::ui::LastRenderedLoadoutFingerprint>()
            .init_resource::<crate::systems::LastReportedLockerSnapshot>()
            // Client-side escrow & settlement sync (runs unconditionally on player nodes)
            .add_systems(
                Update,
                (
                    crate::systems::sync_escrow_on_locked_manifest,
                    crate::systems::receive_mission_gear_settlement,
                    crate::systems::receive_mission_start_rejected,
                    crate::systems::report_locker_snapshot_if_changed
                        .before(crate::ui::handle_auto_pack_on_entry),
                )
                    .run_if(resource_exists::<LocalPlayerRole>),
            )
            // Force locker snapshot resend when entering Lobby or LoadoutStaging
            .add_systems(
                OnEnter(UIContextState::Lobby),
                crate::systems::invalidate_locker_snapshot_cache
                    .run_if(resource_exists::<LocalPlayerRole>),
            )
            .add_systems(
                OnEnter(UIContextState::LoadoutStaging),
                (
                    crate::systems::invalidate_locker_snapshot_cache,
                    crate::ui::setup_staging_ui,
                )
                    .chain()
                    .run_if(resource_exists::<LocalPlayerRole>),
            )
            .add_systems(
                OnExit(UIContextState::LoadoutStaging),
                crate::ui::cleanup_loadout_ui,
            )
            .add_systems(
                Update,
                (
                    crate::ui::handle_difficulty_sync_on_entry,
                    crate::ui::handle_auto_pack_on_entry,
                    crate::ui::handle_loadout_buttons,
                    crate::ui::handle_loadout_keyboard,
                    crate::ui::refresh_loadout_ui,
                )
                    .chain()
                    .run_if(
                        in_state(UIContextState::LoadoutStaging)
                            .and(resource_exists::<LocalPlayerRole>),
                    ),
            )
            // Multiplayer Lobby: LobbyScreen::Loadout
            .add_systems(
                OnEnter(LobbyScreen::Loadout),
                (
                    crate::systems::invalidate_locker_snapshot_cache,
                    crate::ui::setup_lobby_loadout_ui,
                )
                    .chain()
                    .run_if(resource_exists::<LocalPlayerRole>),
            )
            .add_systems(OnExit(LobbyScreen::Loadout), crate::ui::cleanup_loadout_ui)
            .add_systems(
                Update,
                (
                    crate::ui::handle_loadout_buttons,
                    crate::ui::handle_loadout_keyboard,
                    crate::ui::refresh_loadout_ui,
                )
                    .chain()
                    .run_if(
                        in_state(UIContextState::Lobby)
                            .and(in_state(LobbyScreen::Loadout))
                            .and(resource_exists::<LocalPlayerRole>),
                    ),
            );
    }
}
