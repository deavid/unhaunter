use bevy::prelude::*;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use unprofile_core::profile::RuntimeInstallationId;
use unprofile_core::store::PlayerProfileStore;
use unreplicon_core::resources::LocalPlayer;
use uuid::Uuid;

use uncommon_states_core::UIContextState;
use unprofile_core::events::DepositStakedEvent;

pub struct UnhaunterProfilePlugin {
    pub installation_id_file: Option<String>,
}

impl Plugin for UnhaunterProfilePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(unprofile_core::config::ProfileConfig {
            installation_id_file: self.installation_id_file.clone(),
        });

        let (store, recovery_notice) = crate::storage::load_player_profile_store();
        app.insert_resource(store);
        if let Some(notice) = recovery_notice {
            app.insert_resource(notice);
        }

        // Make sure any stuck deposit is properly set on startup
        app_setup(app);
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_message::<DepositStakedEvent>();

    app.add_systems(
        Startup,
        (
            initialize_installation_id,
            initialize_local_player_identity,
            recover_stuck_insurance_deposit,
            recover_stuck_escrowed_gear,
        )
            .chain(),
    )
    .add_systems(
        OnEnter(UIContextState::MainMenu),
        (recover_stuck_insurance_deposit, recover_stuck_escrowed_gear),
    )
    .add_systems(OnEnter(UIContextState::InGame), emit_deposit_stake);
}

fn emit_deposit_stake(
    player_profile: Res<PlayerProfileStore>,
    mut ev_stake: MessageWriter<DepositStakedEvent>,
) {
    let amount = player_profile.progression.insurance_deposit;
    ev_stake.write(DepositStakedEvent { amount });
    info!("Profile: Emitted deposit stake of ${}", amount);
}

fn initialize_installation_id(
    mut commands: Commands,
    mut player_profile: ResMut<PlayerProfileStore>,
    profile_config: Res<unprofile_core::config::ProfileConfig>,
) {
    #[cfg(target_arch = "wasm32")]
    let _ = profile_config;

    let mut installation_id = None;

    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path_str) = &profile_config.installation_id_file {
        let path = Path::new(path_str);
        match std::fs::read_to_string(path) {
            Ok(content) => {
                let content = content.trim();
                match Uuid::parse_str(content) {
                    Ok(uuid) => {
                        if uuid.is_nil() {
                            eprintln!(
                                "ERROR: Override UUID from {} cannot be nil (all zeros).",
                                path_str
                            );
                            std::process::exit(1);
                        }
                        info!(
                            "Using installation ID override from file {}: {}",
                            path_str, uuid
                        );
                        installation_id = Some(uuid);
                    }
                    Err(e) => {
                        eprintln!(
                            "ERROR: Failed to parse UUID from installation-id-file {}: {:?}",
                            path_str, e
                        );
                        std::process::exit(1);
                    }
                }
            }
            Err(e) => {
                eprintln!(
                    "ERROR: Failed to read installation-id-file {}: {:?}",
                    path_str, e
                );
                std::process::exit(1);
            }
        }
    }

    if installation_id.is_none() {
        if player_profile.installation_id.is_nil() {
            // TODO: WASM support for generating UUIDs might need a different approach
            // for better entropy, but as multiplayer is not yet supported on WASM,
            // this is acceptable for now.
            let new_id = Uuid::new_v4();
            player_profile.installation_id = new_id;
            if let Err(e) = player_profile.persist() {
                error!(
                    "Failed to persist PlayerProfileData with new installation_id: {:?}",
                    e
                );
            }
            installation_id = Some(new_id);
        } else {
            installation_id = Some(player_profile.installation_id);
        }
    }

    commands.insert_resource(RuntimeInstallationId(installation_id.unwrap()));
}

fn initialize_local_player_identity(
    runtime_id: Res<RuntimeInstallationId>,
    mut commands: Commands,
) {
    // TODO: Remove LocalPlayer once installation identity can be read from a lower-tier
    // resource directly. For now unprofile-plugin writes the T2 wrapper so unreplicon no
    // longer needs a dedicated bridge system just to copy RuntimeInstallationId.
    commands.insert_resource(LocalPlayer::new(runtime_id.0));
    info!("LocalPlayer identity set to UUID: {}", runtime_id.0);
}

fn recover_stuck_insurance_deposit(mut player_profile: ResMut<PlayerProfileStore>) {
    let migration = player_profile.progression.migrate_legacy_insurance();
    if migration.any_changed() {
        info!(
            "Migrating legacy insurance state (refunded_deposit={}, cleared_debt={}, cleared_risk_tier={}).",
            migration.refunded_deposit, migration.cleared_debt, migration.cleared_risk_tier,
        );

        if let Err(e) = player_profile.persist() {
            error!("Failed to persist PlayerProfileData: {:?}", e);
        }
    }
}

/// Restores any Spec 19 `escrowed_gear` left over from a crash, force-close, or
/// mid-mission disconnect back into `gear_locker` on `Startup` and `MainMenu` re-entry.
fn recover_stuck_escrowed_gear(mut player_profile: ResMut<PlayerProfileStore>) {
    if player_profile.escrowed_gear.is_empty() && player_profile.escrowed_mission_id.is_none() {
        return;
    }

    let escrowed: Vec<_> = player_profile.escrowed_gear.drain().collect();
    let total_count: u32 = escrowed.iter().map(|(_, c)| *c).sum();
    for (kind, count) in escrowed {
        if count > 0 {
            let entry = player_profile.gear_locker.entry(kind).or_insert(0);
            *entry = entry.saturating_add(count);
        }
    }
    let recovered_mid = player_profile.escrowed_mission_id.take();
    if total_count > 0
        && let Some(mid) = recovered_mid
    {
        player_profile.last_settled_mission_id = Some(mid);
    }
    info!(
        "Recovering {} escrowed gear item(s) back to Locker after incomplete session.",
        total_count
    );

    if let Err(e) = player_profile.persist() {
        error!("Failed to persist recovered escrowed gear: {:?}", e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ungear_core::types::gear::kind::GearKind;
    use unprofile_core::profile::PlayerProfileData;

    #[test]
    fn loads_legacy_beta5_profile_with_removed_gear_ack_field() {
        let ron_text =
            include_str!("../tests/fixtures/player_profiles/player_profile_v0_3_0_beta5.ron");
        let parsed: PlayerProfileData =
            ron::from_str(ron_text).expect("legacy beta5 profile should deserialize cleanly");
        assert!(parsed.progression.bank >= 0);
    }

    #[test]
    fn recover_stuck_escrowed_gear_restores_locker_and_clears_mission_id() {
        let mut data = PlayerProfileData::default();
        let mid = Uuid::new_v4();
        data.gear_locker.insert(GearKind::Thermometer, 1);
        data.escrowed_gear.insert(GearKind::Thermometer, 2);
        data.escrowed_gear.insert(GearKind::QuartzStone, 1);
        data.escrowed_mission_id = Some(mid);

        let (store, handle) = PlayerProfileStore::in_memory_with_handle(data);
        let mut app = App::new();
        app.insert_resource(store);
        app.add_systems(Startup, recover_stuck_escrowed_gear);
        app.update();

        let store = app.world().resource::<PlayerProfileStore>();
        assert!(store.escrowed_gear.is_empty());
        assert!(store.escrowed_mission_id.is_none());
        assert_eq!(store.last_settled_mission_id, Some(mid));
        assert_eq!(store.gear_locker.get(&GearKind::Thermometer), Some(&3));
        assert_eq!(store.gear_locker.get(&GearKind::QuartzStone), Some(&1));

        let saved = handle.last_saved().expect("recovery should persist");
        assert!(saved.escrowed_gear.is_empty());
        assert!(saved.escrowed_mission_id.is_none());
        assert_eq!(saved.last_settled_mission_id, Some(mid));
        assert_eq!(saved.gear_locker.get(&GearKind::Thermometer), Some(&3));
    }

    #[test]
    fn returning_to_main_menu_recovers_escrowed_gear_from_mid_mission_disconnect() {
        let mut data = PlayerProfileData {
            installation_id: Uuid::new_v4(),
            ..Default::default()
        };
        data.gear_locker.insert(GearKind::EMFMeter, 1);

        let (store, handle) = PlayerProfileStore::in_memory_with_handle(data);
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.insert_state(UIContextState::InGame);
        app.insert_resource(unprofile_core::config::ProfileConfig {
            installation_id_file: None,
        });
        app.insert_resource(store);
        app_setup(&mut app);

        // Run Startup while escrowed_gear is still empty (clean launch).
        app.update();

        // Simulate launching a mission and disconnecting mid-mission with escrowed gear and deposit.
        {
            let mut store = app.world_mut().resource_mut::<PlayerProfileStore>();
            store.progression.bank = 300;
            store.progression.insurance_deposit = 200;
            store.escrowed_gear.insert(GearKind::EMFMeter, 1);
            store.escrowed_gear.insert(GearKind::UVTorch, 2);
            store.escrowed_mission_id = Some(Uuid::new_v4());
        }

        // Returning to MainMenu after disconnect must restore escrowed_gear and deposit immediately.
        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::MainMenu);
        app.update();

        let store = app.world().resource::<PlayerProfileStore>();
        assert_eq!(store.progression.bank, 500);
        assert_eq!(store.progression.insurance_deposit, 0);
        assert!(store.escrowed_gear.is_empty());
        assert!(store.escrowed_mission_id.is_none());
        assert_eq!(store.gear_locker.get(&GearKind::EMFMeter), Some(&2));
        assert_eq!(store.gear_locker.get(&GearKind::UVTorch), Some(&2));

        let saved = handle
            .last_saved()
            .expect("MainMenu recovery should persist restored locker and deposit");
        assert_eq!(saved.progression.bank, 500);
        assert_eq!(saved.progression.insurance_deposit, 0);
        assert!(saved.escrowed_gear.is_empty());
        assert_eq!(saved.gear_locker.get(&GearKind::EMFMeter), Some(&2));
        assert_eq!(saved.gear_locker.get(&GearKind::UVTorch), Some(&2));
    }

    #[test]
    fn recovering_escrowed_gear_marks_mission_settled_and_skips_empty_escrow() {
        let mid = Uuid::new_v4();
        let mut data = PlayerProfileData::default();
        data.gear_locker.insert(GearKind::Thermometer, 1);
        data.escrowed_gear.insert(GearKind::Thermometer, 2);
        data.escrowed_mission_id = Some(mid);

        let (store, _handle) = PlayerProfileStore::in_memory_with_handle(data);
        let mut app = App::new();
        app.insert_resource(store);
        app.add_systems(Startup, recover_stuck_escrowed_gear);
        app.update();

        let store = app.world().resource::<PlayerProfileStore>();
        assert_eq!(store.last_settled_mission_id, Some(mid));
        assert_eq!(store.gear_locker.get(&GearKind::Thermometer), Some(&3));

        // Clearing an empty escrow with a stray mission_id must NOT mark it settled.
        let stray_mid = Uuid::new_v4();
        let mut empty_data = PlayerProfileData {
            escrowed_mission_id: Some(stray_mid),
            ..Default::default()
        };
        empty_data.escrowed_gear.clear();
        let (empty_store, _h) = PlayerProfileStore::in_memory_with_handle(empty_data);
        let mut app2 = App::new();
        app2.insert_resource(empty_store);
        app2.add_systems(Startup, recover_stuck_escrowed_gear);
        app2.update();

        let s2 = app2.world().resource::<PlayerProfileStore>();
        assert!(s2.escrowed_mission_id.is_none());
        assert_eq!(s2.last_settled_mission_id, None);
    }

    #[test]
    fn recover_stuck_insurance_deposit_migrates_legacy_debt_and_is_idempotent() {
        let mut data = PlayerProfileData {
            installation_id: Uuid::new_v4(),
            ..Default::default()
        };
        data.progression.bank = 200;
        data.progression.insurance_reserve = 120;
        data.progression.insurance_deposit = 350;
        data.progression.insurer_debt = 480;
        data.progression.insurer_risk_tier = 2;

        let (store, handle) = PlayerProfileStore::in_memory_with_handle(data);
        let mut app = App::new();
        app.insert_resource(store);
        app.add_systems(Update, recover_stuck_insurance_deposit);

        // First run migrates and persists.
        app.update();
        let store = app.world().resource::<PlayerProfileStore>();
        assert_eq!(store.progression.bank, 550);
        assert_eq!(store.progression.insurance_reserve, 120);
        assert_eq!(store.progression.insurance_deposit, 0);
        assert_eq!(store.progression.insurer_debt, 0);
        assert_eq!(store.progression.insurer_risk_tier, 0);
        assert_eq!(store.revision, 1);
        let saved = handle
            .last_saved()
            .expect("legacy migration should persist on change");
        assert_eq!(saved.progression.bank, 550);
        assert_eq!(saved.progression.insurer_debt, 0);

        // Second run is a strict no-op (does not bump revision or re-persist).
        app.update();
        let store_after = app.world().resource::<PlayerProfileStore>();
        assert_eq!(store_after.revision, 1);
        assert_eq!(store_after.progression.bank, 550);
    }
}
