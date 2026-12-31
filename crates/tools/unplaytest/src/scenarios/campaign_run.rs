use crate::client::AgentClient;
use crate::process::ManagedProcess;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use unagent_core::{AutopilotGoal, PlayerAction, PlayerPerception, UiButtonInfo};

/// Campaign mission entry in exact progression order (`assets/maps/stage*.tmx`).
#[derive(Debug, Clone, Copy)]
struct CampaignMission {
    index: usize,
    chapter: u8,
    stage_id: &'static str,
    location_name: &'static str,
    max_secs: f32,
}

const CAMPAIGN_MISSIONS: [CampaignMission; 15] = [
    CampaignMission {
        index: 1,
        chapter: 1,
        stage_id: "stage1a",
        location_name: "The Whispering Shed",
        max_secs: 300.0,
    },
    CampaignMission {
        index: 2,
        chapter: 1,
        stage_id: "stage1b",
        location_name: "Apartment 4A",
        max_secs: 300.0,
    },
    CampaignMission {
        index: 3,
        chapter: 1,
        stage_id: "stage1c",
        location_name: "Crimson Comb",
        max_secs: 300.0,
    },
    CampaignMission {
        index: 4,
        chapter: 2,
        stage_id: "stage2a",
        location_name: "The Willow Creek Cottage",
        max_secs: 360.0,
    },
    CampaignMission {
        index: 5,
        chapter: 2,
        stage_id: "stage2b",
        location_name: "The Quiet Stacks",
        max_secs: 360.0,
    },
    CampaignMission {
        index: 6,
        chapter: 2,
        stage_id: "stage2c",
        location_name: "The Peterson Residence",
        max_secs: 360.0,
    },
    CampaignMission {
        index: 7,
        chapter: 3,
        stage_id: "stage3a",
        location_name: "The Basement Unit",
        max_secs: 420.0,
    },
    CampaignMission {
        index: 8,
        chapter: 3,
        stage_id: "stage3b",
        location_name: "Albright & Associates",
        max_secs: 420.0,
    },
    CampaignMission {
        index: 9,
        chapter: 3,
        stage_id: "stage3c",
        location_name: "Old Ashton Community Hall",
        max_secs: 420.0,
    },
    CampaignMission {
        index: 10,
        chapter: 4,
        stage_id: "stage4a",
        location_name: "Ashton Falls Firehouse No. 3",
        max_secs: 480.0,
    },
    CampaignMission {
        index: 11,
        chapter: 4,
        stage_id: "stage4b",
        location_name: "Black Creek Animal Clinic",
        max_secs: 480.0,
    },
    CampaignMission {
        index: 12,
        chapter: 4,
        stage_id: "stage4c",
        location_name: "The Blackwood Rooms",
        max_secs: 480.0,
    },
    CampaignMission {
        index: 13,
        chapter: 5,
        stage_id: "stage5a",
        location_name: "The Majestic Theatre",
        max_secs: 540.0,
    },
    CampaignMission {
        index: 14,
        chapter: 5,
        stage_id: "stage5b",
        location_name: "St. Augustine's Hospital",
        max_secs: 540.0,
    },
    CampaignMission {
        index: 15,
        chapter: 5,
        stage_id: "stage5c",
        location_name: "Black Creek Farmstead",
        max_secs: 540.0,
    },
];

/// Configuration for the `campaign-run` E2E campaign playtest scenario.
pub struct CampaignRunConfig {
    pub artifacts_dir: PathBuf,
    pub start_at: usize,
    pub end_at: usize,
    pub resume: bool,
    pub agent_port: u16,
    pub max_fps: u32,
    pub full_graphics: bool,
    pub game_bin: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ProfileSnapshot {
    exists: bool,
    bank: Option<String>,
    player_xp: Option<String>,
    player_level: Option<String>,
    insurance_reserve: Option<String>,
    missions_completed: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MissionReport {
    index: usize,
    chapter: u8,
    stage_id: String,
    location_name: String,
    max_secs: f32,
    status: String,
    elapsed_wall_s: f64,
    phase: Option<String>,
    visited_rooms: usize,
    confirmed_evidences: Vec<String>,
    possible_ghosts_count: Option<usize>,
    deduced_ghost: Option<String>,
    actual_ghost: Option<String>,
    repellent_crafted: bool,
    ghost_expelled: bool,
    bought_shop_indices: Vec<usize>,
    note: String,
    profile_before: ProfileSnapshot,
    profile_after: ProfileSnapshot,
    panics: Vec<String>,
}

struct CampaignLogger {
    path: PathBuf,
}

impl CampaignLogger {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn log(&self, msg: &str) {
        println!("{msg}");
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(f, "{msg}");
        }
    }
}

fn find_button<'a>(
    p: &'a PlayerPerception,
    substr: &str,
    require_enabled: bool,
) -> Option<&'a UiButtonInfo> {
    let needle = substr.to_lowercase();
    p.ui_buttons
        .iter()
        .find(|b| b.label.to_lowercase().contains(&needle) && (!require_enabled || !b.disabled))
}

/// Catalog index (in `unloadout-plugin` shop order) paired with its `player_profile.ron` key
/// and the first campaign chapter where it is no longer covered by an Agency Loaner.
const REQUIRED_SHOP_ITEMS: [(usize, &str, u8); 6] = [
    (2, "UVTorch", 4),
    (3, "Videocam", 4),
    (4, "Recorder", 3),
    (5, "GeigerCounter", 3),
    (6, "RedTorch", 4),
    (7, "SpiritBox", 4),
];

/// Parses a simple RON map block like `gear_locker: { Recorder: 1, SpiritBox: 2, }`.
fn parse_gear_map(text: &str, block_name: &str) -> std::collections::BTreeMap<String, u32> {
    let mut out = std::collections::BTreeMap::new();
    let needle = format!("{block_name}:");
    let Some(start) = text.find(&needle) else {
        return out;
    };
    let after = &text[start + needle.len()..];
    let Some(open) = after.find('{') else {
        return out;
    };
    let body = &after[open + 1..];
    let Some(close) = body.find('}') else {
        return out;
    };
    for line in body[..close].split([',', '\n']) {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once(':')
            && let Ok(count) = v.trim().parse::<u32>()
        {
            *out.entry(k.trim().to_string()).or_insert(0) += count;
        }
    }
    out
}

fn read_owned_gear_counts(xdg_dir: &Path) -> std::collections::BTreeMap<String, u32> {
    let Some(path) = find_profile_ron(xdg_dir) else {
        return std::collections::BTreeMap::new();
    };
    let Ok(text) = fs::read_to_string(path) else {
        return std::collections::BTreeMap::new();
    };
    let mut counts = parse_gear_map(&text, "gear_locker");
    for (k, v) in parse_gear_map(&text, "escrowed_gear") {
        *counts.entry(k).or_insert(0) += v;
    }
    counts
}

/// Returns `(shop_idx, gear_name)` entries required for `chapter` (beyond Agency Loaners)
/// that the player does not already own in `gear_locker` / `escrowed_gear`.
fn missing_required_shop_items(
    chapter: u8,
    owned: &std::collections::BTreeMap<String, u32>,
) -> Vec<(usize, &'static str)> {
    REQUIRED_SHOP_ITEMS
        .iter()
        .copied()
        .filter(|&(_, name, from_chapter)| {
            chapter >= from_chapter && owned.get(name).copied().unwrap_or(0) == 0
        })
        .map(|(idx, name, _)| (idx, name))
        .collect()
}

fn find_profile_ron(xdg_dir: &Path) -> Option<PathBuf> {
    let direct = xdg_dir
        .join("unhaunter-game")
        .join("config")
        .join("alpha")
        .join("player_profile.ron");
    if direct.exists() {
        return Some(direct);
    }
    let fallback = xdg_dir
        .join("unhaunter-game")
        .join("config")
        .join("player_profile.ron");
    fallback.exists().then_some(fallback)
}

fn extract_ron_field(text: &str, field: &str) -> Option<String> {
    let key = format!("{field}:");
    let pos = text.find(&key)?;
    let rest = text[pos + key.len()..].trim_start();
    let end = rest.find([',', '\n', '}']).unwrap_or(rest.len());
    let val = rest[..end].trim();
    (!val.is_empty()).then(|| val.to_string())
}

fn read_profile_snapshot(xdg_dir: &Path) -> ProfileSnapshot {
    let Some(path) = find_profile_ron(xdg_dir) else {
        return ProfileSnapshot::default();
    };
    let Ok(text) = fs::read_to_string(path) else {
        return ProfileSnapshot::default();
    };
    ProfileSnapshot {
        exists: true,
        bank: extract_ron_field(&text, "bank"),
        player_xp: extract_ron_field(&text, "player_xp"),
        player_level: extract_ron_field(&text, "player_level"),
        insurance_reserve: extract_ron_field(&text, "insurance_reserve"),
        missions_completed: extract_ron_field(&text, "total_missions_completed")
            .or_else(|| extract_ron_field(&text, "missions_completed")),
    }
}

fn collect_panics_since(log_path: &Path, start_offset: u64) -> Vec<String> {
    let Ok(bytes) = fs::read(log_path) else {
        return Vec::new();
    };
    let slice = if (start_offset as usize) < bytes.len() {
        &bytes[start_offset as usize..]
    } else {
        &[]
    };
    let text = String::from_utf8_lossy(slice);
    text.lines()
        .filter(|l| l.contains("panicked at") || l.contains("PANIC"))
        .map(|l| l.chars().take(240).collect())
        .collect()
}

async fn click_btn(client: &AgentClient, btn: &UiButtonInfo) -> Result<()> {
    let resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    if !resp.ok {
        bail!("click_button({:?}) failed: {}", btn.label, resp.detail);
    }
    Ok(())
}

async fn wait_and_click(
    client: &AgentClient,
    substr: &str,
    timeout: Duration,
) -> Result<UiButtonInfo> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(p) = client.perception().await
            && let Some(btn) = find_button(&p, substr, true).cloned()
        {
            click_btn(client, &btn).await?;
            return Ok(btn);
        }
        if Instant::now() >= deadline {
            let btns: Vec<String> = client
                .perception()
                .await
                .map(|p| p.ui_buttons.into_iter().map(|b| b.label).collect())
                .unwrap_or_default();
            bail!("timed out waiting for enabled button containing '{substr}'; visible={btns:?}");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn spawn_game_session(
    cfg: &CampaignRunConfig,
    xdg_dir: &Path,
    log_path: &Path,
) -> Result<(ManagedProcess, AgentClient)> {
    let repo_root = std::env::current_dir().context("failed to determine cwd")?;
    let asset_root = repo_root.to_string_lossy().into_owned();
    let xdg_str = xdg_dir.to_string_lossy().into_owned();
    let agent_port_str = cfg.agent_port.to_string();
    let max_fps_str = cfg.max_fps.to_string();
    let game_bin_str = cfg.game_bin.to_string_lossy().into_owned();

    let mut args = vec![
        "-a",
        "-s",
        "-screen 0 1500x800x24",
        &game_bin_str,
        "--mute",
        "--max-fps",
        &max_fps_str,
        "--agent-port",
        &agent_port_str,
        "--agent-audio-capture",
    ];
    if !cfg.full_graphics {
        args.push("--low-graphics");
    }

    let envs = [
        ("RUST_LOG", "info"),
        ("BEVY_ASSET_ROOT", asset_root.as_str()),
        ("XDG_CONFIG_HOME", xdg_str.as_str()),
        ("LP_NUM_THREADS", "3"),
    ];

    let process = ManagedProcess::spawn_with_options(
        "campaign-run",
        "xvfb-run",
        args,
        log_path,
        Some(&repo_root),
        &envs,
    )?;

    let client = AgentClient::new(cfg.agent_port);
    client.wait_health(Duration::from_secs(60)).await?;
    client
        .wait_ui_context("MainMenu", Duration::from_secs(60))
        .await?;
    Ok((process, client))
}

async fn handle_pre_mission_loadout(
    client: &AgentClient,
    mission: CampaignMission,
    xdg_dir: &Path,
    shots_dir: &Path,
    logger: &CampaignLogger,
) -> Result<(bool, Vec<usize>, String)> {
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut shot_taken = false;
    let mut auto_packed = false;
    let mut funded = false;
    let mut bought_indices: BTreeSet<usize> = BTreeSet::new();
    let mut deploy_attempts = 0u32;

    while Instant::now() < deadline {
        let Ok(p) = client.perception().await else {
            tokio::time::sleep(Duration::from_millis(400)).await;
            continue;
        };

        if p.ui_context == "InGame" {
            if p.player.is_some() {
                return Ok((
                    true,
                    bought_indices.into_iter().collect(),
                    "entered_in_game".to_string(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }

        if p.ui_context != "LoadoutStaging" {
            tokio::time::sleep(Duration::from_millis(400)).await;
            continue;
        }

        if !shot_taken {
            let _ = client
                .screenshot(&shots_dir.join(format!("m{:02}_loadout.png", mission.index)))
                .await;
            shot_taken = true;
        }

        if !auto_packed && let Some(ap) = find_button(&p, "Auto-Pack", true).cloned() {
            logger.log(&format!("  clicking {:?}", ap.label));
            let _ = click_btn(client, &ap).await;
            auto_packed = true;
            tokio::time::sleep(Duration::from_millis(700)).await;
            continue;
        }

        if deploy_attempts >= 2
            && !funded
            && let Some(fb) = find_button(&p, "Fund Required", true).cloned()
        {
            logger.log(&format!("  clicking {:?}", fb.label));
            let _ = click_btn(client, &fb).await;
            funded = true;
            deploy_attempts = 0;
            tokio::time::sleep(Duration::from_millis(700)).await;
            continue;
        }

        // If Deploy still refuses to advance, buy only unowned required shop items for this
        // chapter (checked against `player_profile.ron` so we never buy duplicates), then
        // auto-pack and retry Deploy.
        if deploy_attempts >= 2 {
            let buy_buttons: Vec<UiButtonInfo> = p
                .ui_buttons
                .iter()
                .filter(|b| b.label.starts_with("Buy $"))
                .cloned()
                .collect();
            let owned = read_owned_gear_counts(xdg_dir);
            let mut bought_any = false;
            for (shop_idx, gear_name) in missing_required_shop_items(mission.chapter, &owned) {
                if bought_indices.contains(&shop_idx) {
                    continue;
                }
                if let Some(btn) = buy_buttons.get(shop_idx)
                    && !btn.disabled
                {
                    logger.log(&format!(
                        "  buying missing required gear {gear_name} (index={shop_idx}, label={:?})",
                        btn.label
                    ));
                    if click_btn(client, btn).await.is_ok() {
                        bought_indices.insert(shop_idx);
                        bought_any = true;
                        tokio::time::sleep(Duration::from_millis(600)).await;
                    }
                }
            }
            if bought_any {
                let _ = client
                    .screenshot(
                        &shots_dir.join(format!("m{:02}_loadout_after_buy.png", mission.index)),
                    )
                    .await;
                if let Ok(p2) = client.perception().await
                    && let Some(ap) = find_button(&p2, "Auto-Pack", true).cloned()
                {
                    logger.log(&format!("  re-clicking {:?}", ap.label));
                    let _ = click_btn(client, &ap).await;
                    tokio::time::sleep(Duration::from_millis(600)).await;
                }
                funded = false;
                deploy_attempts = 0;
                continue;
            }
            return Ok((
                false,
                bought_indices.into_iter().collect(),
                "deploy_blocked_after_autopack_fund_and_buy".to_string(),
            ));
        }

        if let Some(dep) = find_button(&p, "Deploy Mission", true)
            .or_else(|| find_button(&p, "Deploy", true))
            .cloned()
        {
            deploy_attempts += 1;
            logger.log(&format!(
                "  clicking {:?} (attempt {})",
                dep.label, deploy_attempts
            ));
            let _ = click_btn(client, &dep).await;
            tokio::time::sleep(Duration::from_millis(1400)).await;
            continue;
        }

        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    Ok((
        false,
        bought_indices.into_iter().collect(),
        "timeout_waiting_in_game".to_string(),
    ))
}

async fn return_to_mission_select(
    client: &AgentClient,
    mission: CampaignMission,
    shots_dir: &Path,
    logger: &CampaignLogger,
) -> (bool, Option<String>) {
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut shot_taken = false;
    let mut actual_ghost = None;

    while Instant::now() < deadline {
        let Ok(p) = client.perception().await else {
            tokio::time::sleep(Duration::from_millis(400)).await;
            continue;
        };

        if p.ui_context == "MissionSelect" {
            return (true, actual_ghost);
        }

        if actual_ghost.is_none()
            && let Some(ref sum) = p.summary
            && let Some(ref g) = sum.ghost_list
            && !g.is_empty()
        {
            actual_ghost = Some(g.clone());
        }

        if !shot_taken && !p.ui_context.is_empty() && p.ui_context != "InGame" {
            let _ = client
                .screenshot(&shots_dir.join(format!("m{:02}_summary.png", mission.index)))
                .await;
            shot_taken = true;
        }

        for label in ["Continue", "Return", "Mission Select", "Campaign", "Back"] {
            if let Some(btn) = find_button(&p, label, true).cloned() {
                logger.log(&format!("  clicking post-mission {:?}", btn.label));
                let _ = click_btn(client, &btn).await;
                tokio::time::sleep(Duration::from_millis(900)).await;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
    }

    (false, actual_ghost)
}

async fn run_single_mission(
    client: &AgentClient,
    mission: CampaignMission,
    cfg: &CampaignRunConfig,
    xdg_dir: &Path,
    shots_dir: &Path,
    log_path: &Path,
    logger: &CampaignLogger,
) -> (MissionReport, bool) {
    logger.log(&format!(
        "=== Mission {:02}/15 [Ch{} {}] {} (budget={:.0}s) ===",
        mission.index, mission.chapter, mission.stage_id, mission.location_name, mission.max_secs
    ));
    let start_offset = fs::metadata(log_path).map(|m| m.len()).unwrap_or(0);
    let t_start = Instant::now();
    let profile_before = read_profile_snapshot(xdg_dir);

    let mut report = MissionReport {
        index: mission.index,
        chapter: mission.chapter,
        stage_id: mission.stage_id.to_string(),
        location_name: mission.location_name.to_string(),
        max_secs: mission.max_secs,
        status: "unknown".to_string(),
        elapsed_wall_s: 0.0,
        phase: None,
        visited_rooms: 0,
        confirmed_evidences: Vec::new(),
        possible_ghosts_count: None,
        deduced_ghost: None,
        actual_ghost: None,
        repellent_crafted: false,
        ghost_expelled: false,
        bought_shop_indices: Vec::new(),
        note: String::new(),
        profile_before,
        profile_after: ProfileSnapshot::default(),
        panics: Vec::new(),
    };

    // Ensure we are at MissionSelect.
    match client.perception().await {
        Ok(p) if p.ui_context == "MainMenu" => {
            if let Err(e) = wait_and_click(client, "Campaign", Duration::from_secs(15)).await {
                report.status = "failed_nav_to_select".to_string();
                report.note = e.to_string();
                return (report, true);
            }
            if let Err(e) = client
                .wait_ui_context("MissionSelect", Duration::from_secs(20))
                .await
            {
                report.status = "failed_nav_to_select".to_string();
                report.note = e.to_string();
                return (report, true);
            }
        }
        Ok(p) if p.ui_context == "MissionSelect" => {}
        _ => {
            if let Err(e) = client
                .wait_ui_context("MissionSelect", Duration::from_secs(20))
                .await
            {
                report.status = "failed_nav_to_select".to_string();
                report.note = e.to_string();
                return (report, true);
            }
        }
    }

    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = client
        .screenshot(&shots_dir.join(format!("m{:02}_select.png", mission.index)))
        .await;

    let select_p = match client.perception().await {
        Ok(p) => p,
        Err(e) => {
            report.status = "failed_perception".to_string();
            report.note = e.to_string();
            return (report, true);
        }
    };

    let Some(m_btn) = find_button(&select_p, mission.location_name, false).cloned() else {
        report.status = "mission_button_missing".to_string();
        return (report, false);
    };
    if m_btn.disabled {
        report.status = "mission_locked".to_string();
        report.note = format!("Button {:?} is disabled", m_btn.label);
        return (report, false);
    }

    logger.log(&format!("  clicking mission {:?}", m_btn.label));
    if let Err(e) = click_btn(client, &m_btn).await {
        report.status = "failed_click_mission".to_string();
        report.note = e.to_string();
        return (report, true);
    }

    let (entered, bought, enter_note) =
        match handle_pre_mission_loadout(client, mission, xdg_dir, shots_dir, logger).await {
            Ok(v) => v,
            Err(e) => {
                report.status = "failed_loadout".to_string();
                report.note = e.to_string();
                return (report, true);
            }
        };
    report.bought_shop_indices = bought;
    if !entered {
        report.status = "failed_enter_game".to_string();
        report.note = enter_note;
        return (report, true);
    }

    tokio::time::sleep(Duration::from_millis(1000)).await;
    let _ = client
        .screenshot(&shots_dir.join(format!("m{:02}_start.png", mission.index)))
        .await;

    if let Err(e) = client
        .set_autopilot(&AutopilotGoal::WinMission {
            max_duration_secs: mission.max_secs,
        })
        .await
    {
        report.status = "failed_start_autopilot".to_string();
        report.note = e.to_string();
        return (report, true);
    }

    let csv_path = cfg.artifacts_dir.join(format!(
        "m{:02}_{}_telemetry.csv",
        mission.index, mission.stage_id
    ));
    let mut csv_file = fs::File::create(&csv_path).ok();
    if let Some(ref mut f) = csv_file {
        let _ = writeln!(
            f,
            "t_s,phase,ui,x,y,z,room,sanity,health,stamina,in_truck,rooms_visited,ev_count,rem_ghosts,deduced,crafted,expelled"
        );
    }

    let deadline = Instant::now() + Duration::from_secs_f32(mission.max_secs + 60.0);
    let mut deduced_shot = false;
    let mut expelled_shot = false;
    let mut last_log = Instant::now() - Duration::from_secs(20);

    loop {
        if Instant::now() >= deadline {
            report.status = "runner_timeout".to_string();
            report.note = "exceeded wall deadline".to_string();
            break;
        }
        let elapsed = t_start.elapsed().as_secs_f64();
        let (Ok(st), Ok(p)) = (client.get_autopilot().await, client.perception().await) else {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };

        let (pos, room, in_truck, san, hp, stam) = match p.player.as_ref() {
            Some(pl) => {
                let (hp, san, stam) = pl
                    .vitals
                    .as_ref()
                    .map(|v| (v.health, v.sanity, v.stamina))
                    .unwrap_or((100.0, 100.0, 0.0));
                (
                    pl.position,
                    pl.room.as_deref().unwrap_or(""),
                    pl.in_truck,
                    san,
                    hp,
                    stam,
                )
            }
            None => ([0.0, 0.0, 0.0], "", false, 100.0, 100.0, 0.0),
        };

        if let Some(ref mut f) = csv_file {
            let _ = writeln!(
                f,
                "{elapsed:.1},{},{},{:.2},{:.2},{:.2},{},{san:.1},{hp:.1},{stam:.1},{in_truck},{},{},{},{},{},{}",
                st.phase,
                p.ui_context,
                pos[0],
                pos[1],
                pos[2],
                room,
                st.memory.visited_rooms.len(),
                st.memory.confirmed_evidences.len(),
                st.memory.possible_ghosts_count,
                st.memory.deduced_ghost.as_deref().unwrap_or(""),
                st.memory.repellent_crafted,
                st.memory.ghost_expelled,
            );
        }

        report.phase = Some(st.phase.clone());
        report.visited_rooms = st.memory.visited_rooms.len();
        report.confirmed_evidences = st.memory.confirmed_evidences.clone();
        report.possible_ghosts_count = Some(st.memory.possible_ghosts_count);
        report.deduced_ghost = st.memory.deduced_ghost.clone();
        report.repellent_crafted = st.memory.repellent_crafted;
        report.ghost_expelled = st.memory.ghost_expelled;

        if report.deduced_ghost.is_some() && !deduced_shot {
            let _ = client
                .screenshot(&shots_dir.join(format!("m{:02}_deduced.png", mission.index)))
                .await;
            deduced_shot = true;
            logger.log(&format!(
                "  DEDUCED ghost={:?} ev={:?}",
                report.deduced_ghost, report.confirmed_evidences
            ));
        }

        if report.ghost_expelled && !expelled_shot {
            let _ = client
                .screenshot(&shots_dir.join(format!("m{:02}_expelled.png", mission.index)))
                .await;
            expelled_shot = true;
            logger.log(&format!("  EXPELLED! elapsed={elapsed:.1}s"));
        }

        if last_log.elapsed() >= Duration::from_secs(15) {
            logger.log(&format!(
                "  t={elapsed:5.1}s phase={} ui={} rooms={} ev={:?} rem={} deduced={:?} crafted={} expelled={} san={san:.0} hp={hp:.0}",
                st.phase,
                p.ui_context,
                report.visited_rooms,
                report.confirmed_evidences,
                st.memory.possible_ghosts_count,
                report.deduced_ghost,
                report.repellent_crafted,
                report.ghost_expelled,
            ));
            last_log = Instant::now();
        }

        let low = st.phase.to_lowercase();
        if !p.ui_context.is_empty() && p.ui_context != "InGame" {
            report.status = if report.ghost_expelled {
                "completed_won".to_string()
            } else {
                format!("ended_ui_{}", p.ui_context)
            };
            break;
        }
        if low.contains("complete") || low.contains("won") || low.contains("success") {
            report.status = if report.ghost_expelled {
                "completed_won".to_string()
            } else {
                format!("phase_{}", st.phase)
            };
            tokio::time::sleep(Duration::from_secs(2)).await;
            break;
        }
        if low.contains("fail")
            || low.contains("abort")
            || low.contains("dead")
            || low.contains("timeout")
        {
            report.status = format!("failed_{}", st.phase);
            break;
        }
        if p.player
            .as_ref()
            .and_then(|pl| pl.vitals.as_ref())
            .is_some()
            && hp <= 0.0
        {
            report.status = "player_died".to_string();
            break;
        }

        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    if let Ok(tl) = client.timeline(None).await
        && let Ok(json) = serde_json::to_string_pretty(&tl)
    {
        let _ = fs::write(
            cfg.artifacts_dir.join(format!(
                "m{:02}_{}_timeline.json",
                mission.index, mission.stage_id
            )),
            json,
        );
    }

    let _ = client
        .screenshot(&shots_dir.join(format!("m{:02}_end.png", mission.index)))
        .await;
    let _ = client.set_autopilot(&AutopilotGoal::Idle).await;

    let (back_ok, actual_ghost) =
        return_to_mission_select(client, mission, shots_dir, logger).await;
    report.actual_ghost = actual_ghost;
    tokio::time::sleep(Duration::from_millis(800)).await;

    report.elapsed_wall_s = (t_start.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    report.profile_after = read_profile_snapshot(xdg_dir);
    report.panics = collect_panics_since(log_path, start_offset);

    logger.log(&format!(
        "  RESULT m{:02} ({}): status={} elapsed={:.1}s deduced={:?} actual={:?} crafted={} expelled={} bank={:?} lvl={:?} xp={:?} panics={}",
        mission.index,
        mission.stage_id,
        report.status,
        report.elapsed_wall_s,
        report.deduced_ghost,
        report.actual_ghost,
        report.repellent_crafted,
        report.ghost_expelled,
        report.profile_after.bank,
        report.profile_after.player_level,
        report.profile_after.player_xp,
        report.panics.len(),
    ));

    (report, !back_ok)
}

/// Runs the full (or ranged) 15-mission Unhaunter campaign in order via Theo.
pub async fn run_campaign_run(cfg: CampaignRunConfig) -> Result<()> {
    if !cfg.resume && cfg.artifacts_dir.exists() {
        let _ = fs::remove_dir_all(cfg.artifacts_dir.join("xdg_config"));
    }
    let xdg_dir = cfg.artifacts_dir.join("xdg_config");
    let shots_dir = cfg.artifacts_dir.join("screenshots");
    fs::create_dir_all(&xdg_dir)?;
    fs::create_dir_all(&shots_dir)?;

    let log_path = cfg.artifacts_dir.join("game.log");
    let report_path = cfg.artifacts_dir.join("campaign_report.json");
    let logger = CampaignLogger::new(cfg.artifacts_dir.join("progress.log"));

    let mut reports: Vec<MissionReport> = if cfg.resume && report_path.exists() {
        fs::read_to_string(&report_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let selected: Vec<CampaignMission> = CAMPAIGN_MISSIONS
        .iter()
        .copied()
        .filter(|m| m.index >= cfg.start_at && m.index <= cfg.end_at)
        .collect();

    if selected.is_empty() {
        bail!(
            "no campaign missions match range {}..={}",
            cfg.start_at,
            cfg.end_at
        );
    }

    logger.log(&format!(
        "Starting campaign-run (missions {}..={}, resume={}, port={}, xdg={})",
        cfg.start_at,
        cfg.end_at,
        cfg.resume,
        cfg.agent_port,
        xdg_dir.display()
    ));

    let (mut proc_handle, mut client) = spawn_game_session(&cfg, &xdg_dir, &log_path).await?;
    let _ = client.screenshot(&shots_dir.join("00_main_menu.png")).await;
    logger.log(&format!(
        "Booted to MainMenu. Initial profile={:?}",
        read_profile_snapshot(&xdg_dir)
    ));

    for mission in selected {
        if proc_handle.try_wait()?.is_some() {
            logger.log("Game exited early; restarting with preserved profile.");
            let (new_proc, new_client) = spawn_game_session(&cfg, &xdg_dir, &log_path).await?;
            proc_handle = new_proc;
            client = new_client;
        }

        let (report, needs_restart) = run_single_mission(
            &client, mission, &cfg, &xdg_dir, &shots_dir, &log_path, &logger,
        )
        .await;
        let stop_status =
            report.status == "mission_locked" || report.status == "mission_button_missing";
        reports.retain(|r| r.index != report.index);
        reports.push(report);
        reports.sort_by_key(|r| r.index);
        fs::write(&report_path, serde_json::to_string_pretty(&reports)?)?;

        if stop_status {
            logger.log(&format!(
                "Stopping: mission {:02} ({}) unavailable.",
                mission.index, mission.stage_id
            ));
            break;
        }
        if needs_restart {
            logger.log("Could not return cleanly to MissionSelect; restarting game with preserved profile.");
            drop(proc_handle);
            tokio::time::sleep(Duration::from_secs(1)).await;
            let (new_proc, new_client) = spawn_game_session(&cfg, &xdg_dir, &log_path).await?;
            proc_handle = new_proc;
            client = new_client;
        }
    }

    drop(proc_handle);
    logger.log(&format!(
        "Finished campaign-run. Reports written: {} -> {}",
        reports.len(),
        report_path.display()
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_required_shop_items_respects_chapter_and_owned_locker() {
        let ron = r#"
            gear_locker: {
                GeigerCounter: 1,
                Recorder: 1,
            },
            escrowed_gear: {},
        "#;
        let owned = parse_gear_map(ron, "gear_locker");
        assert_eq!(owned.get("GeigerCounter"), Some(&1));
        assert_eq!(owned.get("Recorder"), Some(&1));

        assert!(missing_required_shop_items(1, &owned).is_empty());
        assert!(missing_required_shop_items(2, &owned).is_empty());
        assert!(missing_required_shop_items(3, &owned).is_empty());
        assert_eq!(
            missing_required_shop_items(4, &owned),
            vec![
                (2, "UVTorch"),
                (3, "Videocam"),
                (6, "RedTorch"),
                (7, "SpiritBox"),
            ]
        );
    }

    #[test]
    fn extract_ron_field_parses_progression_values() {
        let sample = "bank: 853,\nplayer_xp: 9390,\nplayer_level: 11,\n";
        assert_eq!(extract_ron_field(sample, "bank").as_deref(), Some("853"));
        assert_eq!(
            extract_ron_field(sample, "player_xp").as_deref(),
            Some("9390")
        );
        assert_eq!(
            extract_ron_field(sample, "player_level").as_deref(),
            Some("11")
        );
        assert_eq!(extract_ron_field(sample, "missing"), None);
    }
}
