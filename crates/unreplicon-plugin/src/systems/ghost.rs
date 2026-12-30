use bevy::prelude::*;
use bevy_replicon::prelude::{AppRuleExt, Channel, ServerMessageAppExt};
use uncommon_states_core::UIContextState;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use unmission_core::types::SimulationState;
use unreplicon_core::components::{
    MissionGoalEntity, RepliconGhostSpawningActive, ServerGamePhase,
};
use unreplicon_core::messages::{
    GhostSoundFieldBroadcast, ReplicatedSoundEvent, SpawnParticleNetEvent,
};
use unreplicon_core::repellent_tracker::RepellentCraftTracker;
use unreplicon_core::resources::{AuthorityRole, LocalPlayerRole, SessionOrigin, SoloEmbeddedMode};

pub(super) fn app_setup(app: &mut App) {
    // Register Phase 2 replicated components.
    // GhostGuess remains the shared replicated mission whiteboard.
    app.replicate::<MissionGoalEntity>();
    app.replicate::<RepellentCraftTracker>();

    // Register server → client messages.
    app.add_server_message::<SpawnParticleNetEvent>(Channel::Ordered);
    app.add_server_message::<GhostSoundFieldBroadcast>(Channel::Ordered);
    app.add_server_message::<ReplicatedSoundEvent>(Channel::Ordered);

    app.add_systems(
        OnEnter(SimulationState::Spawning),
        setup_goal_entity.run_if(resource_exists::<AuthorityRole>),
    );
    app.init_resource::<TeardownGraceTimer>();

    app.add_systems(
        OnEnter(SimulationState::TearingDown),
        cleanup_ghost_entities.run_if(resource_exists::<AuthorityRole>),
    );

    app.add_systems(
        OnExit(SimulationState::TearingDown),
        reset_teardown_grace_state.run_if(resource_exists::<AuthorityRole>),
    );

    // Server: mission lifecycle
    app.add_systems(
        Update,
        server_teardown_grace_period
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(SimulationState::TearingDown)),
    );

    // Client: if the server returns to Lobby (e.g. after an abort) while we are
    // still InGame or MissionLoading, transition back immediately.
    app.add_systems(
        Update,
        on_server_phase_lobby
            .run_if(resource_exists::<LocalPlayerRole>)
            .run_if(in_state(UIContextState::InGame).or(in_state(UIContextState::MissionLoading))),
    );

    // Client: mirror ServerGamePhase into SimulationState so that systems gated
    // on SimulationState::Ready stop ticking when the mission is ending.
    app.add_systems(
        Update,
        sync_sim_state_from_server_phase
            .run_if(resource_exists::<LocalPlayerRole>)
            .run_if(in_state(UIContextState::InGame)),
    );
}

fn setup_goal_entity(mut commands: Commands) {
    // Singleton entity for shared mission whiteboard replication.
    commands.spawn((
        bevy_replicon::prelude::Replicated,
        MissionGoalEntity,
        GhostGuess::default(),
    ));
    info!("setup_goal_entity: MissionGoalEntity spawned");
}

fn cleanup_ghost_entities(q_goal: Query<Entity, With<MissionGoalEntity>>, mut commands: Commands) {
    commands.remove_resource::<RepliconGhostSpawningActive>();
    for entity in q_goal.iter() {
        commands.entity(entity).despawn();
        info!("MissionGoalEntity despawned");
    }
}

#[derive(Resource, Debug, Default)]
pub(crate) struct TeardownGraceTimer(pub(crate) Option<Timer>);

fn reset_teardown_grace_state(mut commands: Commands, mut timer: ResMut<TeardownGraceTimer>) {
    timer.0 = None;
    commands.remove_resource::<MissionAbortedByLeader>();
}

fn server_teardown_grace_period(
    mut commands: Commands,
    mut timer: ResMut<TeardownGraceTimer>,
    time: Res<Time>,
    mut next_app_state: ResMut<NextState<UIContextState>>,
    mut next_sim_state: ResMut<NextState<SimulationState>>,
    mut q_server_phase: Query<&mut ServerGamePhase, With<unreplicon_core::components::LobbyInfo>>,
    q_gamesprites: Query<
        Entity,
        (
            With<unboard_core::entity::GameSprite>,
            Without<bevy_replicon::prelude::Remote>,
        ),
    >,
    ui_state: Res<State<UIContextState>>,
    solo_mode: Option<Res<SoloEmbeddedMode>>,
    aborted_by_leader: Option<Res<MissionAbortedByLeader>>,
) {
    if timer.0.is_none() {
        let grace_secs = if solo_mode.is_some() && aborted_by_leader.is_some() {
            0.0
        } else {
            5.0
        };
        let gs_count = q_gamesprites.iter().count();
        warn!(
            "TEARDOWN_GRACE_START: ui_state={:?} local_gamesprites={} grace={}s — server beginning grace period before returning to Lobby",
            ui_state.get(),
            gs_count,
            grace_secs
        );
        timer.0 = Some(Timer::from_seconds(grace_secs, TimerMode::Once));
    }

    let Some(grace_timer) = timer.0.as_mut() else {
        return;
    };
    grace_timer.tick(time.delta());
    if !grace_timer.is_finished() {
        return;
    }

    let gs_count = q_gamesprites.iter().count();
    warn!(
        "TEARDOWN_GRACE_END: ui_state={:?} local_gamesprites={} — server returning to Lobby. If gamesprites > 0, they will survive into mission 2.",
        ui_state.get(),
        gs_count
    );

    for mut phase in q_server_phase.iter_mut() {
        *phase = ServerGamePhase::Lobby;
    }
    commands.remove_resource::<MissionAbortedByLeader>();
    next_sim_state.set(SimulationState::Unloaded);
    next_app_state.set(UIContextState::Lobby);
    timer.0 = None;
}

/// Marker inserted on authority when a mission ends via `MissionEndReason::LeaderAborted`
/// (`Esc -> Q`), allowing Solo `EmbeddedServer` to skip the teardown grace period.
#[derive(Resource, Debug, Default)]
pub(crate) struct MissionAbortedByLeader;

fn on_server_phase_lobby(
    q_phase: Query<
        &ServerGamePhase,
        (
            Changed<ServerGamePhase>,
            With<unreplicon_core::components::LobbyInfo>,
        ),
    >,
    mut next_app_state: ResMut<NextState<UIContextState>>,
    mut next_sim_state: ResMut<NextState<SimulationState>>,
    session_origin: Option<Res<SessionOrigin>>,
) {
    for phase in q_phase.iter() {
        if *phase == ServerGamePhase::Lobby {
            let target = match session_origin.as_deref() {
                Some(SessionOrigin::MultiplayerLobby) => UIContextState::Lobby,
                _ => UIContextState::MissionSelect,
            };
            info!(
                "ServerGamePhase::Lobby observed while InGame — returning to {:?}",
                target
            );
            next_sim_state.set(SimulationState::Unloaded);
            next_app_state.set(target);
        }
    }
}

/// Client-only: mirrors the replicated `ServerGamePhase` into the local
/// `SimulationState` so that systems gated on `SimulationState::Ready` stop
/// ticking when the mission ends on the server.
fn sync_sim_state_from_server_phase(
    q_phase: Query<
        &ServerGamePhase,
        (
            Changed<ServerGamePhase>,
            With<unreplicon_core::components::LobbyInfo>,
        ),
    >,
    mut next_sim_state: ResMut<NextState<SimulationState>>,
) {
    for phase in q_phase.iter() {
        match phase {
            ServerGamePhase::InProgress => {
                next_sim_state.set(SimulationState::Ready);
            }
            ServerGamePhase::Concluding | ServerGamePhase::Ended => {
                next_sim_state.set(SimulationState::TearingDown);
            }
            ServerGamePhase::Lobby => {
                next_sim_state.set(SimulationState::Unloaded);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_teardown_grace_state_clears_timer_and_abort_marker() {
        let mut app = App::new();
        app.insert_resource(TeardownGraceTimer(Some(Timer::from_seconds(
            5.0,
            TimerMode::Once,
        ))));
        app.insert_resource(MissionAbortedByLeader);
        app.add_systems(Update, reset_teardown_grace_state);

        app.update();

        assert!(app.world().resource::<TeardownGraceTimer>().0.is_none());
        assert!(
            app.world()
                .get_resource::<MissionAbortedByLeader>()
                .is_none()
        );
    }
}
