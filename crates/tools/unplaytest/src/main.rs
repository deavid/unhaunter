use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use unplaytest::scenarios::autopilot_run::run_autopilot_run;
use unplaytest::scenarios::campaign_run::{CampaignRunConfig, run_campaign_run};
use unplaytest::scenarios::repro_b09::run_repro_b09;
use unplaytest::scenarios::smoke_mp::run_smoke_mp;
use unplaytest::scenarios::verify_antenna_journey::{
    VerifyAntennaJourneyConfig, run_verify_antenna_journey,
};
use unplaytest::scenarios::verify_b09::run_verify_b09;
use unplaytest::scenarios::verify_b15::run_verify_b15;
use unplaytest::scenarios::verify_b17::run_verify_b17;
use unplaytest::scenarios::verify_b21::{VerifyB21Config, run_verify_b21};
use unplaytest::scenarios::verify_camera_feed::run_verify_camera_feed;
use unplaytest::scenarios::verify_door_slams::run_verify_door_slams;
use unplaytest::scenarios::verify_inventory_overhaul::{
    VerifyInventoryOverhaulConfig, run_verify_inventory_overhaul,
};
use unplaytest::scenarios::verify_location_map::{
    VerifyLocationMapConfig, run_verify_location_map,
};
use unplaytest::scenarios::verify_solo_unification::run_verify_solo_unification;
use unplaytest::scenarios::verify_soundscape::run_verify_soundscape;
use unplaytest::scenarios::verify_spec01::{VerifySpec01Config, run_verify_spec01};
use unplaytest::scenarios::verify_tension::{VerifyTensionConfig, run_verify_tension};
use unplaytest::scenarios::verify_van_phase1::run_verify_van_phase1;
use unplaytest::scenarios::verify_walkie_static::run_verify_walkie_static;
use unplaytest::scenarios::win_mission::{WinMissionConfig, run_win_mission};

#[derive(Parser)]
#[command(name = "unplaytest", about = "Unhaunter autonomous playtest runner")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run Spec 11 Lane 2 Mission Truck Camera Feed & ActiveViewpoint 2-client verification.
    VerifyCameraFeed {
        #[arg(long, default_value = "./playtest_artifacts/camera_feed")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15450)]
        server_port: u16,
        #[arg(long, default_value_t = 13034)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Run Spec 02 Mission Van Phase 1 2-client verification (live Sensors + Activity).
    VerifyVanPhase1 {
        #[arg(long, default_value = "./playtest_artifacts/van_phase1")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15420)]
        server_port: u16,
        #[arg(long, default_value_t = 13026)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Run Spec 03 Part 1 server-authoritative miasma velocity door slams verification.
    VerifyDoorSlams {
        #[arg(long, default_value = "./playtest_artifacts/door_slams")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15430)]
        server_port: u16,
        #[arg(long, default_value_t = 13026)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Run Spec 03 Part 2 walkie-talkie hunt static (audio ducking, static bursts, & subtitle redaction).
    VerifyWalkieStatic {
        #[arg(long, default_value = "./playtest_artifacts/walkie_static")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15312)]
        server_port: u16,
        #[arg(long, default_value_t = 13087)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Run Spec 05 mundane house soundscape & surface-aware footsteps verification.
    VerifySoundscape {
        #[arg(long, default_value = "./playtest_artifacts/soundscape")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 13026)]
        agent_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
    },
    /// Run Track 1 Two-World Solo EmbeddedServer (MemorySocket) unification verification.
    VerifySoloUnification {
        #[arg(long, default_value = "./playtest_artifacts/solo_unification")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 13026)]
        agent_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
    },
    /// Run Proof Gate 2 multiplayer smoke test (1 dedicated server + 2 autonomous clients).
    SmokeMp {
        #[arg(long, default_value = "./playtest_artifacts/pg2")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15100)]
        server_port: u16,
        #[arg(long, default_value_t = 13060)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Run Proof Gate 3 autonomous house exploration & return-to-truck playtest.
    AutopilotRun {
        #[arg(long, default_value = "Willow Creek")]
        map: String,
        #[arg(long, default_value_t = 2)]
        target_rooms: usize,
        #[arg(long, default_value_t = 105.0)]
        max_secs: f32,
        #[arg(long, default_value = "./playtest_artifacts/pg3")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15110)]
        server_port: u16,
        #[arg(long, default_value_t = 13065)]
        agent_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Run Phase 4 end-to-end B09 reproduction (Craft Repellent ding missing on other clients).
    ReproB09 {
        #[arg(long, default_value = "./playtest_artifacts/pg4_b09")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15120)]
        server_port: u16,
        #[arg(long, default_value_t = 13070)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Verify B09 fix end-to-end (shared truck ding with muffling + spatialized held gear toggle clicks).
    VerifyB09 {
        #[arg(long, default_value = "./playtest_artifacts/verify_b09")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15130)]
        server_port: u16,
        #[arg(long, default_value_t = 13075)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Verify B15 fix end-to-end (walkie-lady feedback not dropped or cancelled in multiplayer).
    VerifyB15 {
        #[arg(long, default_value = "./playtest_artifacts/verify_b15")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15310)]
        server_port: u16,
        #[arg(long, default_value_t = 13085)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Verify B17 (crafted RepellentFlask stays closed & preserves partial/empty qty across disconnect+rejoin).
    VerifyB17 {
        #[arg(long, default_value = "./playtest_artifacts/b17")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15200)]
        server_port: u16,
        #[arg(long, default_value_t = 13040)]
        agent_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Verify B21 (unhub/unprocman room version preservation, leader transfer, fast rejoin, & error display).
    VerifyB21 {
        #[arg(long, default_value = "./playtest_artifacts/b21")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15220)]
        hub_port: u16,
        #[arg(long, default_value_t = 15221)]
        procman_port: u16,
        #[arg(long, default_value_t = 15225)]
        server_port_start: u16,
        #[arg(long, default_value_t = 15235)]
        server_port_end: u16,
        #[arg(long, default_value_t = 13045)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhub")]
        hub_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unprocman")]
        procman_bin: PathBuf,
    },
    /// Verify environmental tension v2 (miasma hazard orbs, visibility, server cap, & damage replication).
    VerifyTension {
        #[arg(
            long,
            default_value = "/home/deavid/.gemini/antigravity/brain/e6d8b9e5-8b52-41c7-b6d0-3c443e884682/scratch/tension_verify"
        )]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15230)]
        server_port: u16,
        #[arg(long, default_value_t = 13050)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Verify Spec 07 Roof Antenna p90 EMF activity & 4-step journey live.
    VerifyAntennaJourney {
        #[arg(long, default_value = "./playtest_artifacts/antenna_journey")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15435)]
        server_port: u16,
        #[arg(long, default_value_t = 13030)]
        agent_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Verify Inventory & Controls Overhaul ([1]-[4] belt, overflow, 2x4 backpack, rummage cancel, 2-client MP).
    VerifyInventoryOverhaul {
        #[arg(long, default_value = "./playtest_artifacts/inventory_overhaul")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15440)]
        server_port: u16,
        #[arg(long, default_value_t = 13026)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Verify Spec 11 Part A Location Map (static blueprint, floor switcher, deployed Videocam pin & 1/1 CAM 01 sync).
    VerifyLocationMap {
        #[arg(long, default_value = "./playtest_artifacts/location_map")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15437)]
        server_port: u16,
        #[arg(long, default_value_t = 13037)]
        agent_base_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Verify Spec 01 (near-char readout, EMF calibration, thermometer toggle, & Journal Formula Certainty bar).
    VerifySpec01 {
        #[arg(
            long,
            default_value = "/home/deavid/.gemini/antigravity/brain/e6d8b9e5-8b52-41c7-b6d0-3c443e884682/scratch/spec01_verify"
        )]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 15232)]
        server_port: u16,
        #[arg(long, default_value_t = 13052)]
        agent_port: u16,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
    },
    /// Run Investigator v2 full mission winner (pack kit -> deduce ghost -> craft repellent -> expel -> win).
    WinMission {
        #[arg(long, default_value = "./playtest_artifacts/win_mission")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = false)]
        dedicated: bool,
        #[arg(long, default_value = "The Whispering Shed")]
        map: String,
        #[arg(long)]
        difficulty: Option<String>,
        #[arg(long, default_value_t = 15320)]
        server_port: u16,
        #[arg(long, default_value_t = 13090)]
        agent_port: u16,
        #[arg(long, default_value_t = 300.0)]
        max_secs: f32,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
        #[arg(long, default_value = "./target/debug/unhaunter_dedicated")]
        server_bin: PathBuf,
        #[arg(long, default_value_t = false)]
        full_graphics: bool,
    },
    /// Run full (or ranged) 15-mission campaign playtest in order via Theo from a fresh isolated profile.
    CampaignRun {
        #[arg(long, default_value = "./playtest_artifacts/campaign")]
        artifacts_dir: PathBuf,
        #[arg(long, default_value_t = 1)]
        start_at: usize,
        #[arg(long, default_value_t = 15)]
        end_at: usize,
        #[arg(long, default_value_t = false)]
        resume: bool,
        #[arg(long, default_value_t = 13095)]
        agent_port: u16,
        #[arg(long, default_value_t = 30)]
        max_fps: u32,
        #[arg(long, default_value_t = false)]
        full_graphics: bool,
        #[arg(long, default_value = "./target/debug/unhaunter_game")]
        game_bin: PathBuf,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::VerifyCameraFeed {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_verify_camera_feed(
                    &artifacts_dir,
                    server_port,
                    agent_base_port,
                    &game_bin,
                    &server_bin,
                ) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::SmokeMp {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_smoke_mp(&artifacts_dir, server_port, agent_base_port, &game_bin, &server_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::AutopilotRun {
            map,
            target_rooms,
            max_secs,
            artifacts_dir,
            server_port,
            agent_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_autopilot_run(
                    &map,
                    target_rooms,
                    max_secs,
                    &artifacts_dir,
                    server_port,
                    agent_port,
                    &game_bin,
                    &server_bin,
                ) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::ReproB09 {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_repro_b09(&artifacts_dir, server_port, agent_base_port, &game_bin, &server_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyB09 {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_verify_b09(&artifacts_dir, server_port, agent_base_port, &game_bin, &server_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyB15 {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_verify_b15(&artifacts_dir, server_port, agent_base_port, &game_bin, &server_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyB17 {
            artifacts_dir,
            server_port,
            agent_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_verify_b17(&artifacts_dir, server_port, agent_port, &game_bin, &server_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyVanPhase1 {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_verify_van_phase1(&artifacts_dir, server_port, agent_base_port, &game_bin, &server_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyDoorSlams {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_verify_door_slams(&artifacts_dir, server_port, agent_base_port, &game_bin, &server_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyWalkieStatic {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            tokio::select! {
                res = run_verify_walkie_static(&artifacts_dir, server_port, agent_base_port, &game_bin, &server_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifySoundscape {
            artifacts_dir,
            agent_port,
            game_bin,
        } => {
            tokio::select! {
                res = run_verify_soundscape(&artifacts_dir, agent_port, &game_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; process cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifySoloUnification {
            artifacts_dir,
            agent_port,
            game_bin,
        } => {
            tokio::select! {
                res = run_verify_solo_unification(&artifacts_dir, agent_port, &game_bin) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; process cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyB21 {
            artifacts_dir,
            hub_port,
            procman_port,
            server_port_start,
            server_port_end,
            agent_base_port,
            game_bin,
            server_bin,
            hub_bin,
            procman_bin,
        } => {
            let cfg = VerifyB21Config {
                artifacts_dir,
                hub_port,
                procman_port,
                server_port_start,
                server_port_end,
                agent_base_port,
                game_bin,
                server_bin,
                hub_bin,
                procman_bin,
            };
            tokio::select! {
                res = run_verify_b21(cfg) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyTension {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            let cfg = VerifyTensionConfig {
                artifacts_dir,
                server_port,
                agent_base_port,
                game_bin,
                server_bin,
            };
            tokio::select! {
                res = run_verify_tension(cfg) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyAntennaJourney {
            artifacts_dir,
            server_port,
            agent_port,
            game_bin,
            server_bin,
        } => {
            let cfg = VerifyAntennaJourneyConfig {
                artifacts_dir,
                server_port,
                agent_port,
                game_bin,
                server_bin,
            };
            tokio::select! {
                res = run_verify_antenna_journey(cfg) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyInventoryOverhaul {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            let cfg = VerifyInventoryOverhaulConfig {
                artifacts_dir,
                server_port,
                agent_base_port,
                game_bin,
                server_bin,
            };
            tokio::select! {
                res = run_verify_inventory_overhaul(cfg) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifyLocationMap {
            artifacts_dir,
            server_port,
            agent_base_port,
            game_bin,
            server_bin,
        } => {
            let cfg = VerifyLocationMapConfig {
                artifacts_dir,
                server_port,
                agent_port: agent_base_port,
                game_bin,
                server_bin,
            };
            tokio::select! {
                res = run_verify_location_map(cfg) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::VerifySpec01 {
            artifacts_dir,
            server_port,
            agent_port,
            game_bin,
            server_bin,
        } => {
            let cfg = VerifySpec01Config {
                artifacts_dir,
                server_port,
                agent_port,
                game_bin,
                server_bin,
            };
            tokio::select! {
                res = run_verify_spec01(cfg) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::WinMission {
            artifacts_dir,
            dedicated,
            map,
            difficulty,
            server_port,
            agent_port,
            max_secs,
            game_bin,
            server_bin,
            full_graphics,
        } => {
            let cfg = WinMissionConfig {
                artifacts_dir,
                dedicated,
                map,
                difficulty,
                server_port,
                agent_port,
                max_secs,
                game_bin,
                server_bin,
                full_graphics,
            };
            tokio::select! {
                res = run_win_mission(cfg) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; cluster cleaned up");
                    Ok(())
                }
            }
        }
        Commands::CampaignRun {
            artifacts_dir,
            start_at,
            end_at,
            resume,
            agent_port,
            max_fps,
            full_graphics,
            game_bin,
        } => {
            let cfg = CampaignRunConfig {
                artifacts_dir,
                start_at,
                end_at,
                resume,
                agent_port,
                max_fps,
                full_graphics,
                game_bin,
            };
            tokio::select! {
                res = run_campaign_run(cfg) => res,
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("unplaytest interrupted by Ctrl+C; process cleaned up");
                    Ok(())
                }
            }
        }
    }
}
