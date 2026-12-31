use crate::systems;
use bevy::prelude::*;
use unboard_core::resources::board_topology::{
    BoardCollisionField, BoardEntityField, BoardTopology,
};
use unboard_core::resources::roomdb::{RoomStateMap, RoomTopology};
use unboard_core::resources::weather_exposure::TileWeatherExposure;
use unnoise_core::weather::{
    VanMonitorPowerDemand, VanPowerState, WeatherEventSignal, WeatherState, WeatherThunderArrival,
};
pub struct UnhaunterBoardPlugin;

impl Plugin for UnhaunterBoardPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<unboard_core::events::board_topology_rebuild::BoardTopologyToRebuild>()
            .add_message::<WeatherThunderArrival>()
            .add_message::<WeatherEventSignal>();
        systems::app_setup(app);
        app.init_resource::<RoomTopology>()
            .init_resource::<RoomStateMap>()
            .init_resource::<BoardTopology>()
            .init_resource::<BoardEntityField>()
            .init_resource::<BoardCollisionField>()
            .init_resource::<TileWeatherExposure>()
            .init_resource::<WeatherState>()
            .init_resource::<VanPowerState>()
            .init_resource::<VanMonitorPowerDemand>();
    }
}
