use crate::app_args::AppArgs;
use bevy::ecs::schedule::ExecutorKind;
use bevy::prelude::*;
use bevy::window::WindowResolution;
use bevy::{app::ScheduleRunnerPlugin, diagnostic::FrameTimeDiagnosticsPlugin};
use bevy_seedling::firewheel::cpal::CpalConfig;
use bevy_seedling::prelude::*;
use std::time::Duration;
use uncommon_app_core::platform::plt;

// Core & Logic Plugins
use unboard_plugin::plugin::UnhaunterBoardPlugin;
use uncampaign_plugin::plugin::UnhaunterCampaignPlugin;
use undifficulty_plugin::plugin::UnhaunterDifficultyPlugin;
use unhub_plugin::plugin::{UnhaunterHubCorePlugin, UnhaunterHubPlugin};
use uninteraction_plugin::plugin::{
    UnhaunterInteractionClientPlugin, UnhaunterInteractionCorePlugin,
};
use unmapload_plugin::plugin::{UnhaunterMapLoadCorePlugin, UnhaunterMapLoadPlugin};
use unmission_plugin::plugin::UnhaunterMissionPlugin;
use unreplicon_plugin::plugin::UnrepliconPlugin;
use unsettings_plugin::plugin::UnhaunterSettingsPlugin;
use unsoundfield_plugin::plugin::UnhaunterSoundFieldPlugin;
use untmxmap_plugin::plugin::UnhaunterTmxMapPlugin;

// Domain Logic (Common for all modes)
use ungear_plugin::plugin::{UnhaunterGearCorePlugin, UnhaunterGearPlugin};
use ungearitems_plugin::plugin::{
    UnhaunterGearItemsCorePlugin, UnhaunterGearItemsPresentationPlugin,
};
use unghost_logic::plugin::UnhaunterGhostLogicPlugin;
use unghost_presentation::plugin::GhostPresentationPlugin;
use unhaunter_gearitems_logic::plugin::UnhaunterGearItemsLogicPlugin;
use uninventory_plugin::plugin::UnhaunterInventoryPlugin;
use unlight_plugin::plugin::UnhaunterLightCorePlugin;
use unlight_presentation::plugin::UnlightPresentationPlugin;
use unlocomotion_plugin::plugin::UnhaunterLocomotionPlugin;
use unnavigation_plugin::plugin::{UnhaunterNavigationClientPlugin, UnhaunterNavigationPlugin};
use unnpc_plugin::plugin::{UnhaunterNPCCorePlugin, UnhaunterNPCPlugin};
use unplayer_plugin::plugin::{UnhaunterPlayerCorePlugin, UnhaunterPlayerPlugin};
use untruck_plugin::plugin::{UnhaunterTruckCorePlugin, UnhaunterTruckPlugin};
use untruckui_plugin::plugin::UnhaunterTruckUIPlugin;
use unvitals_plugin::plugin::UnhaunterVitalsPlugin;

// Rendering & Graphics
use unfog_plugin::plugin::{UnhaunterFogCorePlugin, UnhaunterFogPlugin};
use unpicking_plugin::plugin::CustomSpritePickingPlugin;
use unrender_plugin::plugin::{UnhaunterRenderCorePlugin, UnhaunterRenderPlugin};
use unspatial_plugin::plugin::UnhaunterSpatialPlugin;
use unthermal_plugin::plugin::UnhaunterThermalPlugin;

// Audio & Spatial
use unaudiobg_plugin::plugin::UnhaunterAudioBgPlugin;
use unaudiospatial_plugin::plugin::UnhaunterSpatialAudioPlugin;
use unwalkie_logic::plugin::UnhaunterWalkieLogicPlugin;
use unwalkie_plugin::plugin::{UnhaunterWalkieCorePlugin, UnhaunterWalkiePlugin};
use unworldaudio_plugin::plugin::UnhaunterWorldAudioPlugin;

// UI & Menu Systems
use unloadout_plugin::plugin::UnhaunterLoadoutPlugin;
use unlobby_plugin::plugin::UnhaunterLobbyPlugin;
use unmainmenu_plugin::plugin::UnhaunterMenuPlugin;
use unmanual_plugin::plugin::UnhaunterManualPlugin;
use unmenu_plugin::plugin::UnhaunterCoreMenuPlugin;
use unmenusettings_plugin::plugin::UnhaunterMenuSettingsPlugin;
use unpause_plugin::plugin::UnpausePlugin;
use unsquadradio_plugin::UnhaunterSquadRadioPlugin;
use unsummary_plugin::plugin::{UnhaunterSummaryCorePlugin, UnhaunterSummaryPlugin};

// Input & Interaction
use uninput_plugin::plugin::UnhaunterInputPlugin;

// Gameplay Modes
use unclassic_mode_gameplay_plugin::plugin::ClassicModeGameplayPlugin;
use unclassic_mode_orchestrator_plugin::plugin::ClassicModeOrchestratorPlugin;
use unclassic_mode_render_plugin::plugin::ClassicModeRenderPlugin;
use unclassic_mode_ui_plugin::plugin::ClassicModeUiPlugin;

// Utilities & Diagnostics
use uncareer_plugin::plugin::UnhaunterCareerPlugin;
use unfps_plugin::plugin::UnhaunterFpsPlugin;
use unmaphub_plugin::plugin::UnhaunterMapHubPlugin;
use unmetrics_plugin::plugin::UnhaunterMetricsPlugin;
use unprofile_plugin::plugin::UnhaunterProfilePlugin;

use uncommon_states_core::{BootState, UIContextState};
use unmission_core::types::SimulationState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmbeddedServerKind {
    SoloLockstep,
    #[cfg(not(target_arch = "wasm32"))]
    PeerHostThread,
}

pub fn app_build(args: AppArgs) -> App {
    app_build_inner_with_mode(args, None, None, None, false)
}

pub(crate) fn app_build_inner(
    args: AppArgs,
    embedded_kind: Option<EmbeddedServerKind>,
    pending_mem_server: Option<unreplicon_transport::resources::PendingMemoryServerSocket>,
    pending_mem_client: Option<unreplicon_transport::resources::PendingMemoryClientSocket>,
) -> App {
    app_build_inner_with_mode(
        args,
        embedded_kind,
        pending_mem_server,
        pending_mem_client,
        false,
    )
}

fn app_build_inner_with_mode(
    args: AppArgs,
    embedded_kind: Option<EmbeddedServerKind>,
    pending_mem_server: Option<unreplicon_transport::resources::PendingMemoryServerSocket>,
    pending_mem_client: Option<unreplicon_transport::resources::PendingMemoryClientSocket>,
    headless_test: bool,
) -> App {
    let AppArgs {
        verbose,
        mute,
        low_graphics,
        max_fps,
        include_draft_maps,
        experimental_gear,
        free_agency_gear,
        net_mode,
        installation_id_file,
        dedicated,
        embedded,
        procman_channel,
        hub_url,
        agent_port,
        agent_audio_capture,
        headless_client,
        #[cfg(not(target_arch = "wasm32"))]
        map_path,
        #[cfg(not(target_arch = "wasm32"))]
        render_preview,
        #[cfg(target_arch = "wasm32")]
            map_path: _,
        #[cfg(target_arch = "wasm32")]
            render_preview: _,
    } = args;
    #[cfg(target_arch = "wasm32")]
    let is_preview = false;
    #[cfg(not(target_arch = "wasm32"))]
    let is_preview = render_preview.is_some();
    let include_draft_maps = include_draft_maps || is_preview;
    if experimental_gear {
        ungear_core::difficulty_ext::set_experimental_gear_flag(true);
    }
    let mut app = App::new();
    if free_agency_gear {
        app.insert_resource(ungear_core::catalog::DevFreeAgencyGear);
    }

    let filter = crate::log_filter::build_log_filter(verbose);

    let asset_plugin = bevy::asset::AssetPlugin {
        file_path: uncommon_app_core::utils::find_assets::bevy_asset_file_path(),
        ..default()
    };

    if dedicated {
        if embedded {
            // Watchpoint #4: omit LogPlugin (double-init panic), disable TaskPoolPlugin
            // (don't overwrite global ComputeTaskPool with 1 thread), and omit
            // UnhaunterMetricsPlugin below (global DIAGNOSTIC_CHANNEL single consumer).
            let minimal = MinimalPlugins.build().disable::<TaskPoolPlugin>();
            let minimal = match embedded_kind {
                Some(EmbeddedServerKind::SoloLockstep) => minimal.disable::<ScheduleRunnerPlugin>(),
                _ => minimal.set(ScheduleRunnerPlugin::run_loop(Duration::from_micros(
                    1_000_000 / 60,
                ))),
            };
            app.add_plugins((
                minimal,
                asset_plugin,
                bevy::diagnostic::DiagnosticsPlugin,
                bevy::state::app::StatesPlugin,
                bevy::transform::TransformPlugin,
            ));
        } else {
            app.add_plugins((
                MinimalPlugins
                    .set(ScheduleRunnerPlugin::run_loop(Duration::from_micros(
                        1_000_000 / 60,
                        // 1_000_000 / 10,
                    )))
                    .set(TaskPoolPlugin {
                        task_pool_options: TaskPoolOptions::with_num_threads(1),
                    }),
                asset_plugin,
                bevy::diagnostic::DiagnosticsPlugin,
                bevy::state::app::StatesPlugin,
                bevy::transform::TransformPlugin,
            ));
            if !headless_test {
                app.add_plugins(bevy::log::LogPlugin {
                    level: bevy::log::Level::TRACE,
                    filter,
                    ..default()
                });
            }
            if let Some(_port) = agent_port {
                #[cfg(all(not(target_arch = "wasm32"), feature = "agent"))]
                {
                    app.add_plugins(unagent_plugin::UnhaunterDebugServerPlugin { port: _port });
                }
                #[cfg(not(all(not(target_arch = "wasm32"), feature = "agent")))]
                {
                    eprintln!("ERROR: --agent-port requires building with --features agent");
                    std::process::exit(1);
                }
            }
        }
        // Force all continuous schedules to run systems one-by-one.
        // This reduces overhead on dedicated servers where threading is restricted.
        app.edit_schedule(First, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(PreUpdate, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(Update, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(SpawnScene, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(PostUpdate, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(Last, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(FixedFirst, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(FixedPreUpdate, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(FixedUpdate, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(FixedPostUpdate, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        })
        .edit_schedule(FixedLast, |schedule| {
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        });
    } else {
        if headless_client || headless_test {
            let mut plugins = DefaultPlugins
                .build()
                .disable::<bevy::winit::WinitPlugin>()
                .set(asset_plugin)
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: format!("Unhaunter {} (headless)", plt::VERSION),
                        resolution: default_resolution(),
                        ..default()
                    }),
                    exit_condition: bevy::window::ExitCondition::DontExit,
                    ..default()
                })
                .set(bevy::render::RenderPlugin {
                    render_creation: bevy::render::settings::RenderCreation::Automatic(
                        bevy::render::settings::WgpuSettings {
                            backends: None,
                            ..default()
                        },
                    ),
                    ..default()
                });
            if headless_test {
                plugins = plugins.disable::<bevy::log::LogPlugin>();
            } else {
                plugins = plugins.set(bevy::log::LogPlugin {
                    level: bevy::log::Level::TRACE,
                    filter,
                    ..default()
                });
            }
            app.add_plugins(plugins);
            app.add_plugins(ScheduleRunnerPlugin::run_loop(Duration::from_secs_f64(
                1.0 / 60.0,
            )));
        } else {
            let window_resolution = if is_preview {
                WindowResolution::new(2560, 1440)
            } else {
                default_resolution()
            };
            let default_plugins = DefaultPlugins.set(asset_plugin).set(WindowPlugin {
                primary_window: Some(Window {
                    title: format!("Unhaunter {}", plt::VERSION),
                    resolution: window_resolution,
                    resizable: !is_preview,
                    present_mode: bevy::window::PresentMode::AutoVsync,
                    ..default()
                }),
                ..default()
            });

            app.add_plugins(default_plugins.set(bevy::log::LogPlugin {
                level: bevy::log::Level::TRACE,
                filter,
                ..default()
            }));
        }
        // For WASM we set a bigger audio buffer hint to prevent crackling
        #[cfg(target_arch = "wasm32")]
        let cpal_config = CpalConfig {
            output: bevy_seedling::firewheel::cpal::CpalOutputConfig {
                desired_block_frames: Some(4096),
                ..Default::default()
            },
            ..Default::default()
        };
        #[cfg(not(target_arch = "wasm32"))]
        let cpal_config = CpalConfig {
            output: bevy_seedling::firewheel::cpal::CpalOutputConfig {
                desired_block_frames: None,
                ..Default::default()
            },
            ..Default::default()
        };

        app.add_plugins((
            FrameTimeDiagnosticsPlugin::new(1024),
            CustomSpritePickingPlugin,
        ));

        if headless_test {
            app.add_plugins(SeedlingPlugin::<NoopAudioBackend>::new());
        } else {
            #[cfg(all(not(target_arch = "wasm32"), feature = "agent"))]
            {
                if agent_audio_capture {
                    let buf = std::sync::Arc::new(std::sync::Mutex::new(
                        unagent_plugin::AudioCaptureRingBuffer::default(),
                    ));
                    app.add_plugins(SeedlingPlugin::<unagent_plugin::CapturingAudioBackend> {
                        stream_config: unagent_plugin::CapturingAudioConfig {
                            buffer: buf.clone(),
                        },
                        ..SeedlingPlugin::<unagent_plugin::CapturingAudioBackend>::new()
                    });
                    app.insert_resource(unagent_plugin::AudioCaptureResource(buf));
                } else if headless_client || is_preview {
                    app.add_plugins(SeedlingPlugin::<NoopAudioBackend>::new());
                } else {
                    app.add_plugins(SeedlingPlugin {
                        stream_config: cpal_config,
                        ..Default::default()
                    });
                }
                if let Some(port) = agent_port {
                    app.add_plugins(unagent_plugin::UnhaunterAgentPlugin { port });
                }
            }
            #[cfg(not(all(not(target_arch = "wasm32"), feature = "agent")))]
            {
                if agent_port.is_some() || agent_audio_capture {
                    eprintln!(
                        "ERROR: --agent-port and --agent-audio-capture require building with --features agent"
                    );
                    std::process::exit(1);
                }
                if headless_client || is_preview {
                    app.add_plugins(SeedlingPlugin::<NoopAudioBackend>::new());
                } else {
                    app.add_plugins(SeedlingPlugin {
                        stream_config: cpal_config,
                        ..Default::default()
                    });
                }
            }
        }

        if mute {
            info!("Audio muted via command line flag.");
            app.add_systems(
                PostStartup,
                |mut main_bus: Single<&mut VolumeNode, With<MainBus>>| {
                    main_bus.volume = Volume::Linear(0.0);
                },
            );
        }
    }

    app.insert_resource(ClearColor(Color::srgb(0.04, 0.08, 0.14)))
        .init_state::<UIContextState>()
        .init_state::<BootState>()
        .init_state::<SimulationState>()
        .insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(
            1.0 / 15.0,
        )));

    if let Some(pending_server) = pending_mem_server {
        app.insert_resource(pending_server);
    }
    if let Some(pending_client) = pending_mem_client {
        app.insert_resource(pending_client);
    }

    // Two-World topology:
    // - Dedicated / embedded server runs AuthorityRole only.
    // - Every non-dedicated app runs LocalPlayerRole only, connecting over MemorySocket
    //   (Solo lockstep EmbeddedServer or native PeerHost thread) or UDP/WT/WS (Join / Hub).
    let (transport_config, session_origin, client_conn_mode) = if dedicated {
        let tc = match net_mode.clone() {
            crate::app_args::CliNetMode::Solo => {
                unreplicon_transport::resources::TransportConfig::MemoryServer
            }
            crate::app_args::CliNetMode::PeerHost {
                port,
                bind_addresses,
            } => unreplicon_transport::resources::TransportConfig::PeerHost {
                port,
                bind_addresses,
            },
            crate::app_args::CliNetMode::Join {
                address, ticket, ..
            } => unreplicon_transport::resources::TransportConfig::Join {
                address,
                ticket,
                cert_hash: None,
            },
        };
        (
            tc,
            unreplicon_transport::resources::SessionOrigin::MultiplayerLobby,
            unreplicon_transport::resources::ClientConnectionMode::PeerHost,
        )
    } else {
        let (tc, origin, conn_mode) = match net_mode.clone() {
            crate::app_args::CliNetMode::Solo => (
                unreplicon_transport::resources::TransportConfig::SoloMemory,
                unreplicon_transport::resources::SessionOrigin::Campaign,
                unreplicon_transport::resources::ClientConnectionMode::Solo,
            ),
            crate::app_args::CliNetMode::PeerHost {
                port,
                bind_addresses,
            } => {
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = (port, bind_addresses);
                    panic!("PeerHost is not supported on WASM");
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let (server_sock, client_sock) =
                        crate::embedded_server::create_memory_socket_pair();
                    let guard = crate::embedded_server::spawn_peer_host_server(
                        include_draft_maps,
                        free_agency_gear,
                        port,
                        bind_addresses,
                        procman_channel.clone(),
                        server_sock,
                    );
                    app.insert_resource(guard);
                    app.insert_resource(
                        unreplicon_transport::resources::PendingMemoryClientSocket::new(
                            client_sock,
                        ),
                    );
                    (
                        unreplicon_transport::resources::TransportConfig::MemoryClient {
                            socket_id: 2,
                        },
                        unreplicon_transport::resources::SessionOrigin::MultiplayerLobby,
                        unreplicon_transport::resources::ClientConnectionMode::PeerHost,
                    )
                }
            }
            crate::app_args::CliNetMode::Join { address, ticket } => (
                unreplicon_transport::resources::TransportConfig::Join {
                    address,
                    ticket,
                    cert_hash: None,
                },
                unreplicon_transport::resources::SessionOrigin::MultiplayerLobby,
                unreplicon_transport::resources::ClientConnectionMode::RemoteJoin,
            ),
        };
        (tc, origin, conn_mode)
    };

    app.insert_resource(session_origin);
    app.insert_resource(client_conn_mode);

    // == CORE & FOUNDATION ==
    app.add_plugins((
        UnhaunterSettingsPlugin,
        UnhaunterDifficultyPlugin,
        UnhaunterBoardPlugin,
        UnrepliconPlugin {
            role_config: unreplicon_plugin::systems::roles::RoleConfig { dedicated },
            transport_config,
            procman_config: unreplicon_transport::resources::ProcManConfig {
                procman_channel: if dedicated {
                    procman_channel.clone()
                } else {
                    None
                },
                port: if dedicated {
                    match &net_mode {
                        crate::app_args::CliNetMode::PeerHost { port, .. } => *port,
                        _ => 0,
                    }
                } else {
                    0
                },
            },
        },
        UnhaunterLobbyPlugin,
        UnhaunterLoadoutPlugin,
        UnhaunterTmxMapPlugin { include_draft_maps },
        UnhaunterMapLoadCorePlugin,
        UnhaunterMissionPlugin,
        UnhaunterHubCorePlugin,
        UnhaunterSoundFieldPlugin,
        UnhaunterSummaryCorePlugin,
    ));

    if low_graphics {
        info!("Low graphics preset enabled via --low-graphics (in-memory only).");
        let mut video_settings = app
            .world_mut()
            .resource_mut::<bevy_persistent::Persistent<unsettings_core::video::VideoSettings>>();
        video_settings.apply_low_graphics();
    }

    if let Some(fps) = max_fps {
        if fps == 0.0 {
            info!("Frame-rate cap disabled via --max-fps 0 (uncapped).");
            app.insert_resource(unfps_plugin::resources::FpsLimit(0.0));
        } else if fps.is_finite()
            && fps > 0.0
            && std::time::Duration::try_from_secs_f32(1.0 / fps).is_ok()
        {
            info!("Frame-rate cap set to {fps} via --max-fps (0 = uncapped).");
            app.insert_resource(unfps_plugin::resources::FpsLimit(fps));
        } else {
            warn!("Ignoring invalid --max-fps value {fps}; keeping default cap.");
        }
    }

    if !embedded {
        app.add_plugins(UnhaunterMetricsPlugin);
    }

    if !dedicated {
        app.insert_resource(crate::embedded_server::EmbeddedServerConfig {
            include_draft_maps,
            free_agency_gear,
        });
        app.add_plugins(crate::embedded_server::EmbeddedServerPlugin);
        if matches!(net_mode, crate::app_args::CliNetMode::Solo) {
            let (server_sock, client_sock) = crate::embedded_server::create_memory_socket_pair();
            let server_app = crate::embedded_server::build_embedded_solo_server(
                include_draft_maps,
                free_agency_gear,
                server_sock,
            );
            app.insert_non_send_resource(crate::embedded_server::EmbeddedServer(server_app));
            app.insert_resource(
                unreplicon_transport::resources::PendingMemoryClientSocket::new(client_sock),
            );
        }
    }

    // == DOMAIN LOGIC (Part 1: Player & Movement) ==
    app.add_plugins((
        UnhaunterPlayerCorePlugin,
        UnhaunterLocomotionPlugin,
        UnhaunterNavigationPlugin,
        UnhaunterVitalsPlugin,
        UnhaunterInventoryPlugin,
        UnhaunterGearCorePlugin,
        UnhaunterGearItemsCorePlugin { dedicated },
        UnhaunterGearItemsLogicPlugin,
        UnhaunterGhostLogicPlugin,
        UnhaunterNPCCorePlugin,
        UnhaunterTruckCorePlugin,
        UnhaunterLightCorePlugin,
        UnhaunterInteractionCorePlugin,
    ));

    // == CAREER & ECONOMY ==
    app.add_plugins(UnhaunterCareerPlugin);

    // == WALKIE NET (all peers: registers message channels + server-side systems) ==
    app.add_plugins(UnhaunterWalkieLogicPlugin);

    // == DOMAIN LOGIC (Part 2: Gameplay Modes) ==
    app.add_plugins((ClassicModeOrchestratorPlugin, ClassicModeGameplayPlugin));
    app.add_plugins(UnhaunterSpatialAudioPlugin { enable: !dedicated });
    app.add_plugins(UnhaunterSquadRadioPlugin {
        enable_ui: !dedicated,
    });
    // == CLIENT-ONLY PLUGINS ==
    if !dedicated {
        // Input & Foundation
        app.add_plugins((
            UnhaunterInputPlugin,
            UnhaunterInteractionClientPlugin,
            UnhaunterNavigationClientPlugin,
            UnpausePlugin,
            UnhaunterPlayerPlugin,
            UnhaunterMenuPlugin,
            UnhaunterCoreMenuPlugin,
            UnhaunterMenuSettingsPlugin,
            UnhaunterManualPlugin,
            UnhaunterSummaryPlugin,
            UnhaunterTruckPlugin,
            UnhaunterTruckUIPlugin,
            UnhaunterHubPlugin {
                hub_url: hub_url.clone(),
            },
            UnhaunterNPCPlugin,
            UnhaunterWalkiePlugin,
        ));

        // Graphics & Rendering
        app.add_plugins((
            GhostPresentationPlugin,
            UnhaunterThermalPlugin,
            UnlightPresentationPlugin,
            UnhaunterFogPlugin,
            UnhaunterFogCorePlugin,
            UnhaunterSpatialPlugin,
            UnhaunterRenderCorePlugin,
            UnhaunterRenderPlugin,
            UnhaunterGearPlugin,
            UnhaunterGearItemsPresentationPlugin,
        ));

        // Audio
        app.add_plugins((
            UnhaunterAudioBgPlugin,
            UnhaunterWorldAudioPlugin,
            UnhaunterWalkieCorePlugin,
        ));

        // Map & Campaign
        app.add_plugins((
            UnhaunterMapHubPlugin,
            UnhaunterCampaignPlugin,
            UnhaunterMapLoadPlugin,
        ));

        // UI for Gameplay Modes
        app.add_plugins((ClassicModeRenderPlugin, ClassicModeUiPlugin));

        // Diagnostics
        app.add_plugins((
            UnhaunterFpsPlugin,
            UnhaunterProfilePlugin {
                installation_id_file: installation_id_file.clone(),
            },
        ));

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(output_path) = render_preview {
            app.add_plugins(crate::preview_render::PreviewRenderPlugin {
                output_path,
                map_path,
            });
        }
    }

    app
}

pub fn app_run(args: AppArgs) {
    let mut app = app_build(args);
    app.run();
}

fn default_resolution() -> WindowResolution {
    let height = 800.0 * plt::UI_SCALE;
    let width = height * plt::ASPECT_RATIO;
    WindowResolution::new(width as u32, height as u32)
}

#[derive(Debug)]
struct NoopAudioError;

impl core::fmt::Display for NoopAudioError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("NoopAudioError")
    }
}

impl std::error::Error for NoopAudioError {}

struct NoopAudioBackend {
    processor: Option<bevy_seedling::firewheel::processor::FirewheelProcessor<Self>>,
    start_time: std::time::Instant,
}

impl bevy_seedling::firewheel::backend::AudioBackend for NoopAudioBackend {
    type Enumerator = ();
    type Config = ();
    type Instant = std::time::Instant;
    type StartStreamError = NoopAudioError;
    type StreamError = NoopAudioError;

    fn enumerator() -> Self::Enumerator {}

    fn input_devices_simple(&mut self) -> Vec<bevy_seedling::firewheel::backend::DeviceInfoSimple> {
        vec![]
    }

    fn output_devices_simple(
        &mut self,
    ) -> Vec<bevy_seedling::firewheel::backend::DeviceInfoSimple> {
        vec![bevy_seedling::firewheel::backend::DeviceInfoSimple {
            id: "noop-test-output".into(),
            name: "Noop Test Output".into(),
        }]
    }

    fn convert_simple_config(
        &mut self,
        _config: &bevy_seedling::firewheel::backend::SimpleStreamConfig,
    ) -> Self::Config {
    }

    fn delay_from_last_process(&self, process_timestamp: Self::Instant) -> Option<Duration> {
        Some(std::time::Instant::now().saturating_duration_since(process_timestamp))
    }

    fn start_stream(
        _config: Self::Config,
    ) -> Result<(Self, bevy_seedling::firewheel::StreamInfo), Self::StartStreamError> {
        let sample_rate = std::num::NonZeroU32::new(48_000).unwrap();
        Ok((
            Self {
                processor: None,
                start_time: std::time::Instant::now(),
            },
            bevy_seedling::firewheel::StreamInfo {
                prev_sample_rate: sample_rate,
                sample_rate,
                sample_rate_recip: 1.0 / sample_rate.get() as f64,
                max_block_frames: std::num::NonZeroU32::new(128).unwrap(),
                num_stream_in_channels: 0,
                num_stream_out_channels: 2,
                declick_frames: std::num::NonZeroU32::new(16).unwrap(),
                input_device_id: None,
                output_device_id: "noop-test-output".into(),
                input_to_output_latency_seconds: 0.0,
            },
        ))
    }

    fn set_processor(
        &mut self,
        processor: bevy_seedling::firewheel::processor::FirewheelProcessor<Self>,
    ) {
        self.processor = Some(processor);
    }

    fn poll_status(&mut self) -> Result<(), Self::StreamError> {
        // Keep Firewheel's processor alive and drain pending control/graph messages
        // each update without spawning a dedicated audio thread.
        if let Some(processor) = &mut self.processor {
            const BLOCK_FRAMES: usize = 128;
            const OUT_CHANNELS: usize = 2;
            let now = std::time::Instant::now();
            let mut output = [0.0f32; BLOCK_FRAMES * OUT_CHANNELS];
            processor.process_interleaved(
                &[],
                &mut output,
                bevy_seedling::firewheel::backend::BackendProcessInfo {
                    num_in_channels: 0,
                    num_out_channels: OUT_CHANNELS,
                    frames: BLOCK_FRAMES,
                    process_timestamp: now,
                    duration_since_stream_start: now.saturating_duration_since(self.start_time),
                    input_stream_status: bevy_seedling::firewheel::node::StreamStatus::empty(),
                    output_stream_status: bevy_seedling::firewheel::node::StreamStatus::empty(),
                    dropped_frames: 0,
                },
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_args::CliNetMode;

    mod schedule_init {
        use super::*;
        use bevy::ecs::schedule::InternedScheduleLabel;

        fn assert_all_schedules_initialize(app: &mut App) {
            app.finish();
            app.cleanup();

            let labels: Vec<InternedScheduleLabel> = app
                .world()
                .resource::<Schedules>()
                .iter()
                .map(|(_, schedule)| schedule.label())
                .collect();

            for label in labels {
                let Some(mut schedule) = app.world_mut().resource_mut::<Schedules>().remove(label)
                else {
                    continue;
                };
                let result = schedule.initialize(app.world_mut());
                app.world_mut().resource_mut::<Schedules>().insert(schedule);
                if let Err(err) = result {
                    panic!("Schedule {label:?} failed to initialize: {err}");
                }
            }
        }

        #[test]
        fn client_app_schedules_initialize_without_cycles() {
            let mut app = app_build_inner_with_mode(
                AppArgs {
                    verbose: 0,
                    mute: true,
                    low_graphics: false,
                    max_fps: None,
                    include_draft_maps: false,
                    experimental_gear: false,
                    free_agency_gear: false,
                    net_mode: CliNetMode::Solo,
                    installation_id_file: None,
                    dedicated: false,
                    embedded: false,
                    procman_channel: None,
                    hub_url: None,
                    agent_port: None,
                    agent_audio_capture: false,
                    headless_client: false,
                    map_path: None,
                    render_preview: None,
                },
                None,
                None,
                None,
                true,
            );
            assert_all_schedules_initialize(&mut app);
        }

        #[test]
        fn headless_client_app_schedules_initialize_without_cycles() {
            let mut app = app_build_inner_with_mode(
                AppArgs {
                    verbose: 0,
                    mute: true,
                    low_graphics: false,
                    max_fps: None,
                    include_draft_maps: false,
                    experimental_gear: false,
                    free_agency_gear: false,
                    net_mode: CliNetMode::Solo,
                    installation_id_file: None,
                    dedicated: false,
                    embedded: false,
                    procman_channel: None,
                    hub_url: None,
                    agent_port: None,
                    agent_audio_capture: false,
                    headless_client: true,
                    map_path: None,
                    render_preview: None,
                },
                None,
                None,
                None,
                true,
            );
            assert_all_schedules_initialize(&mut app);
        }

        #[test]
        fn server_app_schedules_initialize_without_cycles() {
            let mut app = app_build_inner_with_mode(
                AppArgs {
                    verbose: 0,
                    mute: true,
                    low_graphics: false,
                    max_fps: None,
                    include_draft_maps: false,
                    experimental_gear: false,
                    free_agency_gear: false,
                    net_mode: CliNetMode::Solo,
                    installation_id_file: None,
                    dedicated: true,
                    embedded: false,
                    procman_channel: None,
                    hub_url: None,
                    agent_port: None,
                    agent_audio_capture: false,
                    headless_client: false,
                    map_path: None,
                    render_preview: None,
                },
                None,
                None,
                None,
                true,
            );
            assert_all_schedules_initialize(&mut app);
        }
    }
}
