use bevy::prelude::*;
use ungear_core::types::gear::kind::GearKind;
use unmission_core::summary::SummaryData;
use unprofile_core::store::PlayerProfileStore;
use unreplicon_core::components::{LobbyInfo, LockedVanManifest};
use unreplicon_core::messages::{
    AckGearEscrow, MissionGearSettlement, MissionStartRejected, ReportInsuranceReserve,
    ReportLockerSnapshot,
};
use unreplicon_core::resources::LocalPlayer;

use crate::state::{
    LoadoutStatusBanner, apply_gear_settlement_to_profile, build_locker_snapshot,
    escrow_entries_for_player,
};

/// Tracks the last Locker snapshot and Insurance Reserve sent to the server so we only
/// send on change or re-entry.
#[derive(Resource, Debug, Default)]
pub(crate) struct LastReportedLockerSnapshot {
    pub locker: Option<Vec<(GearKind, u32)>>,
    pub insurance_reserve: Option<i64>,
}

pub(crate) fn invalidate_locker_snapshot_cache(mut cache: ResMut<LastReportedLockerSnapshot>) {
    cache.locker = None;
    cache.insurance_reserve = None;
}

pub(crate) fn report_locker_snapshot_if_changed(
    profile: Option<Res<PlayerProfileStore>>,
    q_lobby: Query<&LobbyInfo>,
    q_added_lobby: Query<(), Added<LobbyInfo>>,
    mut cache: ResMut<LastReportedLockerSnapshot>,
    mut writer: MessageWriter<ReportLockerSnapshot>,
    mut reserve_writer: MessageWriter<ReportInsuranceReserve>,
) {
    if !q_added_lobby.is_empty() {
        cache.locker = None;
        cache.insurance_reserve = None;
    }
    if q_lobby.is_empty() {
        return;
    }
    let Some(profile) = profile else {
        return;
    };
    let snap = build_locker_snapshot(&profile);
    if cache.locker.as_ref() != Some(&snap) {
        cache.locker = Some(snap.clone());
        writer.write(ReportLockerSnapshot {
            locker_counts: snap,
        });
    }
    let reserve = profile.progression.insurance_reserve.max(0);
    if cache.insurance_reserve != Some(reserve) {
        cache.insurance_reserve = Some(reserve);
        reserve_writer.write(ReportInsuranceReserve {
            insurance_reserve: reserve,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_escrow_on_locked_manifest(
    q_locked: Query<&LockedVanManifest, Added<LockedVanManifest>>,
    local_player: Option<Res<LocalPlayer>>,
    mut profile: Option<ResMut<PlayerProfileStore>>,
    mut ack_writer: MessageWriter<AckGearEscrow>,
) {
    let (Some(local_player), Some(profile)) = (local_player, profile.as_mut()) else {
        return;
    };

    for locked in q_locked.iter() {
        // Spec 25: Upfront deposit escrow is retired — only personal gear entries are escrowed.
        let should_persist = escrow_entries_for_player(profile, local_player.uuid, locked);

        if should_persist {
            if let Err(e) = profile.persist() {
                error!(
                    "Failed to persist escrowed gear for mission {}: {:?}",
                    locked.mission_id, e
                );
            } else {
                info!(
                    "Escrowed local gear for mission {} and persisted profile",
                    locked.mission_id
                );
            }
        }
        ack_writer.write(AckGearEscrow {
            mission_id: locked.mission_id,
        });
    }
}

pub(crate) fn receive_mission_gear_settlement(
    mut reader: MessageReader<MissionGearSettlement>,
    mut profile: Option<ResMut<PlayerProfileStore>>,
    mut summary: Option<ResMut<SummaryData>>,
    mut cache: ResMut<LastReportedLockerSnapshot>,
) {
    for msg in reader.read() {
        let Some(profile) = profile.as_mut() else {
            continue;
        };
        if let Some(receipt) = apply_gear_settlement_to_profile(profile, msg) {
            if let Some(summary) = summary.as_mut() {
                summary.gear_receipt = receipt;
            }
            cache.locker = None;
            cache.insurance_reserve = None;
            if let Err(e) = profile.persist() {
                error!(
                    "Failed to persist MissionGearSettlement for {}: {:?}",
                    msg.mission_id, e
                );
            } else {
                info!(
                    "Applied MissionGearSettlement for mission {} (outcome={:?}, returned={}, consumed={}, lost={})",
                    msg.mission_id,
                    msg.outcome,
                    msg.returned.len(),
                    msg.consumed.len(),
                    msg.lost.len()
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn receive_mission_start_rejected(
    mut reader: MessageReader<MissionStartRejected>,
    mut banner: ResMut<LoadoutStatusBanner>,
    mut deploy_in_flight: Option<ResMut<crate::state::DeployInFlight>>,
    ui_state: Option<Res<State<uncommon_states_core::UIContextState>>>,
    mut next_ui_state: Option<ResMut<NextState<uncommon_states_core::UIContextState>>>,
    mut auto_join: Option<ResMut<unreplicon_core::resources::MissionAutoJoinArmed>>,
) {
    for msg in reader.read() {
        warn!("MissionStartRejected: {}", msg.reason);
        banner.error_persistent(msg.reason.clone());
        if let Some(in_flight) = deploy_in_flight.as_mut() {
            in_flight.0 = false;
        }
        if ui_state.as_deref().map(State::get)
            == Some(&uncommon_states_core::UIContextState::MissionLoading)
        {
            if let Some(armed) = auto_join.as_mut() {
                armed.0 = false;
            }
            if let Some(next) = next_ui_state.as_mut() {
                next.set(uncommon_states_core::UIContextState::LoadoutStaging);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uncommon_states_core::UIContextState;
    use unprofile_core::profile::PlayerProfileData;
    use unreplicon_core::resources::MissionAutoJoinArmed;

    #[test]
    fn mission_start_rejected_preserves_banner_and_does_not_touch_reserve_or_bank() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.insert_state(UIContextState::MissionLoading);
        app.init_resource::<LoadoutStatusBanner>();
        app.init_resource::<crate::state::DeployInFlight>();
        app.world_mut()
            .resource_mut::<crate::state::DeployInFlight>()
            .0 = true;
        app.init_resource::<crate::state::LoadoutStagingContext>();
        app.init_resource::<crate::ui::AutoPackOnEntryPending>();
        app.insert_resource(MissionAutoJoinArmed(true));

        let mut profile = PlayerProfileData::default();
        profile.progression.bank = 1000;
        profile.progression.insurance_reserve = 300;
        let (store, _handle) = PlayerProfileStore::in_memory_with_handle(profile);
        app.insert_resource(store);

        app.add_message::<MissionStartRejected>();
        app.add_message::<unreplicon_core::messages::RequestSelectDifficulty>();
        app.add_systems(Update, receive_mission_start_rejected);
        app.add_systems(
            OnEnter(UIContextState::LoadoutStaging),
            crate::ui::setup_staging_ui,
        );

        app.world_mut().write_message(MissionStartRejected {
            reason: "Missing required evidence tool(s): Recorder".to_string(),
        });
        app.update();
        app.update();

        assert_eq!(
            *app.world().resource::<State<UIContextState>>().get(),
            UIContextState::LoadoutStaging
        );
        assert!(!app.world().resource::<MissionAutoJoinArmed>().0);
        assert!(!app.world().resource::<crate::state::DeployInFlight>().0);

        let store = app.world().resource::<PlayerProfileStore>();
        assert_eq!(store.progression.bank, 1000);
        assert_eq!(store.progression.insurance_reserve, 300);

        let banner = app.world().resource::<LoadoutStatusBanner>();
        assert!(banner.is_error);
        assert_eq!(
            banner.message.as_deref(),
            Some("Missing required evidence tool(s): Recorder")
        );
    }

    #[test]
    fn mp_mission_start_never_auto_escrows_bank_deposit() {
        let mut app = App::new();
        app.insert_resource(LocalPlayer::new(uuid::Uuid::new_v4()));

        let mut profile = PlayerProfileData::default();
        profile.progression.bank = 500;
        profile.progression.insurance_reserve = 120;
        app.insert_resource(PlayerProfileStore::in_memory(profile));
        app.add_message::<AckGearEscrow>();
        app.add_systems(Update, sync_escrow_on_locked_manifest);

        let mission_id = uuid::Uuid::new_v4();
        app.world_mut().spawn(LockedVanManifest {
            mission_id,
            entries: vec![],
        });
        app.update();

        let store = app.world().resource::<PlayerProfileStore>();
        assert_eq!(store.progression.bank, 500);
        assert_eq!(store.progression.insurance_reserve, 120);

        let acks = app.world().resource::<Messages<AckGearEscrow>>();
        let mut cursor = acks.get_cursor();
        let acked: Vec<uuid::Uuid> = cursor.read(acks).map(|m| m.mission_id).collect();
        assert_eq!(acked, vec![mission_id]);
    }
}
