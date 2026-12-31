use bevy::prelude::*;
use bevy_asset_loader::prelude::*;
use bevy_replicon::prelude::AppMarkerExt;
use bevy_replicon::prelude::AppRuleExt;
use uncommon_states_core::UIContextState;
use ungear_core::assets::GearAssets;
use ungear_core::components::core::{Battery, DockedInVan, InitialVanManifest};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::{HeldObject, PlayerGear};
use ungear_core::events::{
    RequestEquipGearFromVan, RequestUnequipHand, RequestUnequipInventorySlot,
};
use ungear_core::resources::spawner::{GearMarker, GearSpawnerRegistry};
use ungear_core::types::gear::kind::GearKind;
use unreplicon_core::noop::{noop_remove, noop_write};
use unreplicon_core::ownership::LocallyOwned;

use super::systems;
use crate::metrics;

pub struct UnhaunterGearCorePlugin;

impl Plugin for UnhaunterGearCorePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GearSpawnerRegistry>();
        app.init_resource::<InitialVanManifest>();
        app.init_resource::<ungear_core::resources::backpack::BackpackUiState>();
        app.init_resource::<ungear_core::resources::backpack::BeltUiFeedbackState>();

        app.add_message::<RequestEquipGearFromVan>();
        app.add_message::<RequestUnequipHand>();
        app.add_message::<RequestUnequipInventorySlot>();

        app.replicate::<PlayerGear>();
        app.replicate::<HeldObject>();
        app.replicate::<GearMarker>();
        app.replicate::<GearKind>();
        app.replicate::<DeployedGear>();
        app.replicate::<DockedInVan>();
        app.replicate::<Battery>();
        app.set_marker_fns::<LocallyOwned, HeldObject>(noop_write::<HeldObject>, noop_remove);
        app.set_marker_fns::<LocallyOwned, GearMarker>(noop_write::<GearMarker>, noop_remove);
        app.set_marker_fns::<LocallyOwned, GearKind>(noop_write::<GearKind>, noop_remove);

        crate::net_state::app_setup(app);

        metrics::register_all(app);
    }
}

pub struct UnhaunterGearPlugin;

impl Plugin for UnhaunterGearPlugin {
    fn build(&self, app: &mut App) {
        app.add_loading_state(
            LoadingState::new(UIContextState::EngineBoot).load_collection::<GearAssets>(),
        );
        systems::app_setup(app);
        crate::debug::app_setup(app);
    }
}
