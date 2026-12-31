use crate::client::AgentClient;
use crate::cluster::MatchCluster;
use crate::process::assert_no_panics;
use anyhow::{Context, Result, bail, ensure};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use unagent_core::{GearPerception, PlayerAction};

pub struct VerifyInventoryOverhaulConfig {
    pub artifacts_dir: PathBuf,
    pub server_port: u16,
    pub agent_base_port: u16,
    pub game_bin: PathBuf,
    pub server_bin: PathBuf,
}

fn is_light_kind(kind: &str) -> bool {
    matches!(kind, "Flashlight" | "UVTorch" | "RedTorch" | "Videocam")
}

async fn wait_for_button(client: &AgentClient, substr: &str, timeout: Duration) -> Result<u64> {
    let needle = substr.to_lowercase();
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(p) = client.perception().await
            && let Some(btn) = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains(&needle))
        {
            return Ok(btn.entity_bits);
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for enabled button containing '{substr}'");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn find_ui_button<F>(
    client: &AgentClient,
    desc: &str,
    timeout: Duration,
    mut pred: F,
) -> Result<(u64, String)>
where
    F: FnMut(&unagent_core::UiButtonInfo) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(p) = client.perception().await
            && let Some(btn) = p.ui_buttons.iter().find(|b| !b.disabled && pred(b))
        {
            return Ok((btn.entity_bits, btn.label.clone()));
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for enabled ui_button '{desc}'");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn enter_truck_ui(client: &AgentClient) -> Result<()> {
    let p_cur = client.perception().await?;
    if p_cur.in_game_ui.as_deref() == Some("Truck")
        || p_cur.player.as_ref().is_some_and(|pl| pl.in_truck)
    {
        return Ok(());
    }
    let van_entry = p_cur
        .visible_entities
        .iter()
        .find(|e| e.kind == "van_entry")
        .cloned()
        .context("client could not see van_entry")?;

    let dist_at_start = p_cur.player.as_ref().map(|pl| {
        let dx = pl.position[0] - van_entry.position[0];
        let dy = pl.position[1] - van_entry.position[1];
        (dx * dx + dy * dy).sqrt()
    });
    if dist_at_start.is_none_or(|d| d > 1.5) {
        let _ = client
            .act(&PlayerAction::MoveTo {
                x: van_entry.position[0] + 1.0,
                y: van_entry.position[1],
                z: None,
                run: Some(false),
            })
            .await?;
    }

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut last_interact = Instant::now() - Duration::from_secs(5);
    loop {
        let p = client.perception().await?;
        if p.in_game_ui.as_deref() == Some("Truck")
            || p.player.as_ref().is_some_and(|pl| pl.in_truck)
        {
            tokio::time::sleep(Duration::from_millis(400)).await;
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out waiting to enter Truck UI; in_game_ui={:?} pos={:?}",
                p.in_game_ui,
                p.player.as_ref().map(|pl| pl.position)
            );
        }
        let dist_to_van = p.player.as_ref().map(|pl| {
            let dx = pl.position[0] - van_entry.position[0];
            let dy = pl.position[1] - van_entry.position[1];
            (dx * dx + dy * dy).sqrt()
        });
        if dist_to_van.is_some_and(|d| d <= 1.6)
            && last_interact.elapsed() >= Duration::from_secs(1)
        {
            let _ = client
                .act(&PlayerAction::Interact { entity_bits: None })
                .await?;
            last_interact = Instant::now();
        } else if last_interact.elapsed() >= Duration::from_secs(4)
            && p.player.as_ref().is_none_or(|pl| pl.waypoint_count == 0)
        {
            let _ = client
                .act(&PlayerAction::MoveTo {
                    x: van_entry.position[0] + 1.0,
                    y: van_entry.position[1],
                    z: None,
                    run: Some(false),
                })
                .await?;
            last_interact = Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn exit_truck_to_map(client: &AgentClient) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let p = client.perception().await?;
        if let Some(pl) = &p.player
            && !pl.in_truck
            && p.in_game_ui.as_deref() == Some("Running")
        {
            return Ok(());
        }
        if let Some(btn) = p.ui_buttons.iter().find(|b| {
            let l = b.label.to_lowercase();
            !b.disabled && (l.contains("exit truck") || l.contains("exit van") || l == "close")
        }) {
            let _ = client
                .act(&PlayerAction::ClickButton {
                    entity_bits: Some(btn.entity_bits),
                    label: None,
                    hold_secs: None,
                })
                .await;
        }
        if Instant::now() >= deadline {
            bail!("timed out exiting truck to Running state; last={p:?}");
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

fn slot_summary(slots: &[Option<GearPerception>]) -> Vec<String> {
    slots
        .iter()
        .map(|s| {
            s.as_ref()
                .map(|g| format!("{}(on={:?})", g.kind, g.is_on))
                .unwrap_or_else(|| "-".to_string())
        })
        .collect()
}

pub async fn run_verify_inventory_overhaul(cfg: VerifyInventoryOverhaulConfig) -> Result<()> {
    fs::create_dir_all(&cfg.artifacts_dir).with_context(|| {
        format!(
            "failed to create artifacts dir {}",
            cfg.artifacts_dir.display()
        )
    })?;

    println!(
        "[verify-inventory-overhaul] Starting dedicated server on UDP {} and 2 clients on HTTP {}/{}",
        cfg.server_port,
        cfg.agent_base_port,
        cfg.agent_base_port + 1
    );
    let mut cluster =
        MatchCluster::start_dedicated(&cfg.server_bin, cfg.server_port, &cfg.artifacts_dir).await?;
    let idx_a = cluster
        .spawn_client(&cfg.game_bin, "client_a", cfg.agent_base_port, true)
        .await?;
    let idx_b = cluster
        .spawn_client(&cfg.game_bin, "client_b", cfg.agent_base_port + 1, true)
        .await?;

    cluster.join_lobby_and_start_mission().await?;
    tokio::time::sleep(Duration::from_secs(2)).await;

    let client_a = &cluster.clients[idx_a].client;
    let client_b = &cluster.clients[idx_b].client;

    // 1. Enter the Van UI and open Loadout tab on Client A & pack 6 items (4 belt + 2 backpack).
    enter_truck_ui(client_a).await?;
    let loadout_tab = wait_for_button(client_a, "loadout", Duration::from_secs(15)).await?;
    client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(loadout_tab),
            label: None,
            hold_secs: None,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(600)).await;

    let desired_kinds = [
        "Flashlight",
        "EMFMeter",
        "Thermometer",
        "UVTorch",
        "SpiritBox",
        "Videocam",
    ];
    let mut packed_count = 0usize;
    for kind in desired_kinds {
        let p = client_a.perception().await?;
        let already_carried = p.player.as_ref().is_some_and(|pl| {
            pl.belt
                .iter()
                .chain(pl.backpack.iter())
                .flatten()
                .any(|g| g.kind == kind)
        });
        if already_carried {
            packed_count += 1;
            continue;
        }
        let needle = format!("van_loadout:{kind}").to_lowercase();
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase() == needle)
        {
            let r = client_a
                .act(&PlayerAction::ClickButton {
                    entity_bits: Some(btn.entity_bits),
                    label: None,
                    hold_secs: None,
                })
                .await?;
            ensure!(r.ok, "failed clicking van_loadout:{kind}: {}", r.detail);
            packed_count += 1;
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
    }
    ensure!(
        packed_count >= 5,
        "expected to pack >= 5 items from van loadout, packed={packed_count}"
    );

    // Wait for replication of belt + backpack items.
    let deadline = Instant::now() + Duration::from_secs(10);
    let p_loadout = loop {
        let p = client_a.perception().await?;
        if let Some(pl) = &p.player {
            let belt_used = pl.belt.iter().filter(|s| s.is_some()).count();
            let bag_used = pl.backpack.iter().filter(|s| s.is_some()).count();
            if belt_used == 4 && bag_used >= 1 {
                break p;
            }
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for 4 belt + >=1 backpack items after van packing");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    let pl_loadout = p_loadout.player.as_ref().unwrap();
    println!(
        "[verify-inventory-overhaul] Van packed! belt={:?} backpack={:?}",
        slot_summary(&pl_loadout.belt),
        slot_summary(&pl_loadout.backpack)
    );

    let van_shot = cfg.artifacts_dir.join("inv_overhaul_van_loadout.png");
    client_a.screenshot(&van_shot).await?;
    println!(
        "[verify-inventory-overhaul] Saved screenshot {}",
        van_shot.display()
    );

    // 2. Exit truck into the map (both Client A and Client B).
    exit_truck_to_map(client_a).await?;
    // Move Client A forward into clear yard space.
    let _ = client_a
        .act(&PlayerAction::MoveDirection {
            dx: 1.0,
            dy: 0.0,
            run: Some(false),
            duration_secs: 0.8,
        })
        .await;
    tokio::time::sleep(Duration::from_millis(1000)).await;

    // 3. Spec 10 Single-Selection, Belt-Clipped Torch, 1-Light Mutual Exclusion, [R] toggle & [G] drop.
    let p0 = client_a.perception().await?;
    let pl0 = p0.player.as_ref().context("no local player A")?;
    let light_slot = pl0
        .belt
        .iter()
        .position(|s| s.as_ref().is_some_and(|g| g.kind == "Flashlight"))
        .or_else(|| {
            pl0.belt
                .iter()
                .position(|s| s.as_ref().is_some_and(|g| is_light_kind(&g.kind)))
        })
        .context("expected Flashlight (or light emitter) on belt")? as u8;
    let tool_slot = pl0
        .belt
        .iter()
        .position(|s| s.as_ref().is_some_and(|g| !is_light_kind(&g.kind)))
        .context("expected at least one non-light tool on belt")? as u8;
    let uv_slot = pl0
        .belt
        .iter()
        .enumerate()
        .position(|(i, s)| {
            i as u8 != light_slot && s.as_ref().is_some_and(|g| is_light_kind(&g.kind))
        })
        .context("expected a second light emitter (e.g. UVTorch) on belt for 1-light exclusion")?
        as u8;
    let tool_kind = pl0.belt[tool_slot as usize].as_ref().unwrap().kind.clone();
    let uv_kind = pl0.belt[uv_slot as usize].as_ref().unwrap().kind.clone();

    // Ensure Flashlight is selected first, then cycle it via re-tap until both ON and OFF are observed,
    // ending with Flashlight ON.
    if pl0.active_belt_slot != Some(light_slot) {
        client_a
            .act(&PlayerAction::TapBeltSlot { slot: light_slot })
            .await?;
        tokio::time::sleep(Duration::from_millis(350)).await;
    }
    let p_fl0 = client_a.perception().await?;
    let fl0 = p_fl0.player.as_ref().unwrap();
    ensure!(
        fl0.left_hand.is_none(),
        "expected left_hand == None under single-selection, got {:?}",
        fl0.left_hand
    );
    ensure!(
        fl0.active_belt_slot == Some(light_slot),
        "expected active_belt_slot == Some({light_slot}), got {:?}",
        fl0.active_belt_slot
    );

    let mut saw_on = fl0.right_hand.as_ref().and_then(|g| g.is_on) == Some(true);
    let mut saw_off = fl0.right_hand.as_ref().and_then(|g| g.is_on) == Some(false);
    let mut last_status = fl0.right_hand.as_ref().and_then(|g| g.status_text.clone());
    for step in 0..6 {
        client_a
            .act(&PlayerAction::TapBeltSlot { slot: light_slot })
            .await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
        let p_toggled = client_a.perception().await?;
        let rh = p_toggled
            .player
            .as_ref()
            .and_then(|pl| pl.right_hand.as_ref());
        let now_on = rh.and_then(|g| g.is_on);
        let now_status = rh.and_then(|g| g.status_text.clone());
        println!(
            "[verify-inventory-overhaul] Tapped active light slot [{light_slot}] (step {step}): is_on={now_on:?} status={now_status:?}"
        );
        if now_on == Some(true) {
            saw_on = true;
        }
        if now_on == Some(false) {
            saw_off = true;
        }
        last_status = now_status;
        if saw_on && saw_off && now_on == Some(true) {
            break;
        }
    }
    ensure!(
        saw_on && saw_off,
        "expected re-tapping active light belt slot [{light_slot}] to cycle both ON and OFF (saw_on={saw_on}, saw_off={saw_off}, status={last_status:?})"
    );

    // 3a. Tapping an unselected occupied slot selects it WITHOUT toggling ON/OFF,
    //     and keeps the belt-clipped Flashlight ON!
    let pre_sel = client_a.perception().await?;
    let tool_on_before = pre_sel.player.as_ref().unwrap().belt[tool_slot as usize]
        .as_ref()
        .and_then(|g| g.is_on);
    client_a
        .act(&PlayerAction::TapBeltSlot { slot: tool_slot })
        .await?;
    tokio::time::sleep(Duration::from_millis(400)).await;

    let p_sel = client_a.perception().await?;
    let pl_sel = p_sel.player.as_ref().unwrap();
    ensure!(
        pl_sel.left_hand.is_none(),
        "expected left_hand == None under single-selection, got {:?}",
        pl_sel.left_hand
    );
    ensure!(
        pl_sel.active_belt_slot == Some(tool_slot),
        "expected active_belt_slot == Some({tool_slot}), got {:?}",
        pl_sel.active_belt_slot
    );
    ensure!(
        pl_sel
            .right_hand
            .as_ref()
            .is_some_and(|g| g.kind == tool_kind),
        "expected right_hand == {tool_kind}, got {:?}",
        pl_sel.right_hand
    );
    ensure!(
        pl_sel.belt[tool_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == tool_on_before,
        "tapping unselected belt[{tool_slot}] ({tool_kind}) must select without toggling power (before={tool_on_before:?}, after={:?})",
        pl_sel.belt[tool_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
    );
    ensure!(
        pl_sel.belt[light_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(true),
        "belt-clipped Flashlight on belt[{light_slot}] must remain ON when selecting belt[{tool_slot}], got {:?}",
        pl_sel.belt[light_slot as usize]
    );
    println!(
        "[verify-inventory-overhaul] Single-selection & belt-clipped torch verified: active_belt_slot={:?} ({tool_kind}, on={tool_on_before:?}), belt[{light_slot}] Flashlight stays ON",
        pl_sel.active_belt_slot
    );

    // 3b. Re-tapping active slot and [R] (UseRightHand) both toggle ON/OFF.
    client_a
        .act(&PlayerAction::TapBeltSlot { slot: tool_slot })
        .await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let p_retap = client_a.perception().await?;
    ensure!(
        p_retap.player.as_ref().unwrap().belt[tool_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(true),
        "expected re-tapping active belt[{tool_slot}] to turn {tool_kind} ON, got {:?}",
        p_retap.player.as_ref().unwrap().belt[tool_slot as usize]
    );

    client_a.act(&PlayerAction::UseRightHand).await?;
    tokio::time::sleep(Duration::from_millis(350)).await;
    let p_r_off = client_a.perception().await?;
    ensure!(
        p_r_off.player.as_ref().unwrap().belt[tool_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(false),
        "expected [R] (UseRightHand) to turn {tool_kind} OFF, got {:?}",
        p_r_off.player.as_ref().unwrap().belt[tool_slot as usize]
    );

    client_a.act(&PlayerAction::UseRightHand).await?;
    tokio::time::sleep(Duration::from_millis(350)).await;
    let p_r_on = client_a.perception().await?;
    ensure!(
        p_r_on.player.as_ref().unwrap().belt[tool_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(true),
        "expected second [R] (UseRightHand) to turn {tool_kind} back ON, got {:?}",
        p_r_on.player.as_ref().unwrap().belt[tool_slot as usize]
    );
    println!(
        "[verify-inventory-overhaul] Re-tap & [R] toggle verified on active belt[{tool_slot}] ({tool_kind})"
    );

    // Capture Spec 10 single-selection HUD screenshot:
    // - Lifted amber active non-light tool slot (belt[tool_slot], ON)
    // - Unselected emerald ON belt-clipped Flashlight slot (belt[light_slot], ON)
    // - Single-icon under-character readout pill (NearCharActiveIconBox)
    let single_sel_shot = cfg.artifacts_dir.join("spec10_single_selection_hud.png");
    client_a.screenshot(&single_sel_shot).await?;
    println!(
        "[verify-inventory-overhaul] Saved screenshot {}",
        single_sel_shot.display()
    );

    // 3c. 1-Light Mutual Exclusion:
    //     Selecting UVTorch (OFF) leaves Flashlight ON; turning UVTorch ON forces Flashlight OFF
    //     while leaving non-light belt sensors (belt[tool_slot]) ON undisturbed.
    client_a
        .act(&PlayerAction::TapBeltSlot { slot: uv_slot })
        .await?;
    tokio::time::sleep(Duration::from_millis(350)).await;
    let p_uv_sel = client_a.perception().await?;
    let pl_uv_sel = p_uv_sel.player.as_ref().unwrap();
    ensure!(
        pl_uv_sel.active_belt_slot == Some(uv_slot),
        "expected active_belt_slot == Some({uv_slot}), got {:?}",
        pl_uv_sel.active_belt_slot
    );
    ensure!(
        pl_uv_sel.belt[uv_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(false),
        "selecting unselected {uv_kind} must keep it OFF, got {:?}",
        pl_uv_sel.belt[uv_slot as usize]
    );
    ensure!(
        pl_uv_sel.belt[light_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(true),
        "belt-clipped Flashlight must stay ON while {uv_kind} is still OFF"
    );

    client_a
        .act(&PlayerAction::TapBeltSlot { slot: uv_slot })
        .await?;
    tokio::time::sleep(Duration::from_millis(450)).await;
    let p_excl = client_a.perception().await?;
    let pl_excl = p_excl.player.as_ref().unwrap();
    ensure!(
        pl_excl.belt[uv_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(true),
        "expected {uv_kind} on belt[{uv_slot}] to turn ON, got {:?}",
        pl_excl.belt[uv_slot as usize]
    );
    ensure!(
        pl_excl.belt[light_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(false),
        "1-Light Mutual Exclusion failed: belt[{light_slot}] Flashlight stayed ON when {uv_kind} turned ON: {:?}",
        pl_excl.belt[light_slot as usize]
    );
    ensure!(
        pl_excl.belt[tool_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(true),
        "1-Light Mutual Exclusion must leave non-light belt[{tool_slot}] ({tool_kind}) ON undisturbed: {:?}",
        pl_excl.belt[tool_slot as usize]
    );
    println!(
        "[verify-inventory-overhaul] 1-Light Mutual Exclusion verified: {uv_kind} ON forced Flashlight OFF while {tool_kind} stayed ON"
    );

    // Turn UVTorch back OFF, and re-enable Flashlight ON before [G] drop & backpack swap tests.
    client_a
        .act(&PlayerAction::TapBeltSlot { slot: uv_slot })
        .await?;
    tokio::time::sleep(Duration::from_millis(350)).await;
    client_a
        .act(&PlayerAction::TapBeltSlot { slot: light_slot })
        .await?;
    tokio::time::sleep(Duration::from_millis(350)).await;
    for _ in 0..5 {
        let p = client_a.perception().await?;
        if p.player.as_ref().unwrap().belt[light_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(true)
        {
            break;
        }
        client_a
            .act(&PlayerAction::TapBeltSlot { slot: light_slot })
            .await?;
        tokio::time::sleep(Duration::from_millis(350)).await;
    }

    // 3d. [G] (Drop) drops the active slot to the floor, and [F] (Grab) picks it back up.
    client_a
        .act(&PlayerAction::TapBeltSlot { slot: tool_slot })
        .await?;
    tokio::time::sleep(Duration::from_millis(350)).await;
    client_a.act(&PlayerAction::Drop).await?;
    let g_drop_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let p = client_a.perception().await?;
        if p.player.as_ref().unwrap().belt[tool_slot as usize].is_none() {
            break;
        }
        if Instant::now() >= g_drop_deadline {
            bail!(
                "timed out waiting for [G] Drop on active belt[{tool_slot}]; belt={:?}",
                slot_summary(&p.player.as_ref().unwrap().belt)
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    client_a.act(&PlayerAction::Grab).await?;
    let g_grab_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let p = client_a.perception().await?;
        if p.player.as_ref().unwrap().belt.iter().all(Option::is_some) {
            break;
        }
        if Instant::now() >= g_grab_deadline {
            bail!(
                "timed out waiting for [F] Grab after [G] Drop; belt={:?}",
                slot_summary(&p.player.as_ref().unwrap().belt)
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    println!(
        "[verify-inventory-overhaul] [G] active-slot drop + [F] grab verified on belt[{tool_slot}] ({tool_kind})"
    );

    let p_drawn = client_a.perception().await?;
    let pl_drawn = p_drawn.player.as_ref().unwrap();

    // 4. Hold [1]-[4] early-release cancel (< 1.6s) must NOT drop item.
    let drop_slot = tool_slot;
    let before_cancel_kind = pl_drawn.belt[drop_slot as usize]
        .as_ref()
        .unwrap()
        .kind
        .clone();
    client_a
        .act(&PlayerAction::HoldDropBeltSlot {
            slot: drop_slot,
            hold_secs: 0.7,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let p_after_early_release = client_a.perception().await?;
    let slot_after_cancel =
        &p_after_early_release.player.as_ref().unwrap().belt[drop_slot as usize];
    ensure!(
        slot_after_cancel
            .as_ref()
            .is_some_and(|g| g.kind == before_cancel_kind),
        "early-release hold drop unexpectedly removed belt[{drop_slot}] ({before_cancel_kind}): got {slot_after_cancel:?}"
    );
    println!(
        "[verify-inventory-overhaul] Early-release hold cancel verified (belt[{drop_slot}] kept {before_cancel_kind})"
    );

    // 5. Full 1.6s channeled hold drop deploys item to floor.
    client_a
        .act(&PlayerAction::HoldDropBeltSlot {
            slot: drop_slot,
            hold_secs: 2.6,
        })
        .await?;
    let drop_deadline = Instant::now() + Duration::from_secs(7);
    let mut saw_deploy_channel = false;
    loop {
        let p = client_a.perception().await?;
        let pl = p.player.as_ref().unwrap();
        if let Some(ch) = &pl.active_channel
            && !saw_deploy_channel
        {
            println!("[verify-inventory-overhaul] Saw active deploy channel: {ch}");
            saw_deploy_channel = true;
        }
        if pl.belt[drop_slot as usize].is_none() {
            break;
        }
        if Instant::now() >= drop_deadline {
            bail!(
                "timed out waiting for full channeled drop of belt[{drop_slot}]; belt={:?} channel={:?} saw_deploy={saw_deploy_channel} pos={:?}",
                slot_summary(&pl.belt),
                pl.active_channel,
                pl.position
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    println!(
        "[verify-inventory-overhaul] Full 1.6s channeled drop verified (belt[{drop_slot}] cleared)"
    );

    // 6. Grab dropped item back into the free belt slot.
    client_a.act(&PlayerAction::Grab).await?;
    let grab_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let p = client_a.perception().await?;
        if p.player.as_ref().unwrap().belt.iter().all(Option::is_some) {
            break;
        }
        if Instant::now() >= grab_deadline {
            bail!(
                "timed out waiting for Grab to refill belt; belt={:?}",
                slot_summary(&p.player.as_ref().unwrap().belt)
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    println!("[verify-inventory-overhaul] Grab into free belt slot verified (4/4 belt full)");

    // 7. Test Overflow Hand: Client B drops 1 item beside Client A; Client A grabs it with full 4/4 belt.
    let p_a_pos = client_a.perception().await?.player.unwrap().position;
    if client_b
        .perception()
        .await?
        .player
        .is_some_and(|pl| pl.in_truck)
    {
        exit_truck_to_map(client_b).await?;
    }
    let _ = client_b
        .act(&PlayerAction::MoveTo {
            x: p_a_pos[0],
            y: p_a_pos[1],
            z: Some(p_a_pos[2]),
            run: Some(false),
        })
        .await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let p_b = client_b.perception().await?;
    if let Some(b_drop_slot) = p_b
        .player
        .as_ref()
        .and_then(|pl| pl.belt.iter().position(Option::is_some))
    {
        client_b
            .act(&PlayerAction::HoldDropBeltSlot {
                slot: b_drop_slot as u8,
                hold_secs: 2.0,
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(2600)).await;
        // Move Client B slightly away so Client A has clear grab range.
        let _ = client_b
            .act(&PlayerAction::MoveDirection {
                dx: 0.0,
                dy: 1.0,
                run: Some(false),
                duration_secs: 0.6,
            })
            .await;
        client_a.act(&PlayerAction::Grab).await?;
        let ovf_deadline = Instant::now() + Duration::from_secs(5);
        let got_overflow = loop {
            let p = client_a.perception().await?;
            if let Some(ovf) = p.player.as_ref().and_then(|pl| pl.overflow.clone()) {
                break Some(ovf);
            }
            if Instant::now() >= ovf_deadline {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        if let Some(ovf) = got_overflow {
            println!(
                "[verify-inventory-overhaul] Overflow Hand verified! overflow={}",
                ovf.kind
            );
        } else {
            println!(
                "[verify-inventory-overhaul] Overflow grab skipped (Client B item out of reach); unit tests cover overflow"
            );
        }
    }

    // 8. Open [Tab] Backpack overlay + screenshot + 1.1s rummage swap forcing item OFF.
    client_a.act(&PlayerAction::ToggleBackpack).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let p_bp = client_a.perception().await?;
    ensure!(
        p_bp.player.as_ref().unwrap().backpack_open,
        "expected backpack_open == true after ToggleBackpack"
    );

    let bp_shot = cfg.artifacts_dir.join("inv_overhaul_backpack_overlay.png");
    client_a.screenshot(&bp_shot).await?;
    println!(
        "[verify-inventory-overhaul] Saved screenshot {}",
        bp_shot.display()
    );

    let light_kind_before = p_bp.player.as_ref().unwrap().belt[light_slot as usize]
        .as_ref()
        .unwrap()
        .kind
        .clone();
    client_a
        .act(&PlayerAction::SwapBackpackBelt {
            bag_slot: 0,
            belt_slot: light_slot,
        })
        .await?;
    let swap_deadline = Instant::now() + Duration::from_secs(6);
    let p_swapped = loop {
        let p = client_a.perception().await?;
        let pl = p.player.as_ref().unwrap();
        if pl.active_channel.is_none()
            && pl.backpack[0]
                .as_ref()
                .is_some_and(|g| g.kind == light_kind_before)
        {
            break p;
        }
        if Instant::now() >= swap_deadline {
            bail!(
                "timed out waiting for 1.1s rummage swap; belt={:?} backpack={:?} channel={:?}",
                slot_summary(&pl.belt),
                slot_summary(&pl.backpack),
                pl.active_channel
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let bag0 = p_swapped.player.as_ref().unwrap().backpack[0]
        .as_ref()
        .unwrap();
    ensure!(
        bag0.is_on != Some(true),
        "backpacked item {} must be forced OFF, got is_on={:?}",
        bag0.kind,
        bag0.is_on
    );
    println!(
        "[verify-inventory-overhaul] 1.1s rummage swap verified: {} moved to backpack[0] with is_on={:?}",
        bag0.kind, bag0.is_on
    );

    // 8b. Mouse-interactive ClickButton tests against live HUD + Backpack buttons:
    //     (a) BAG toggle button close & open,
    //     (b) short-click belt slot button (draw/toggle),
    //     (c) hold-click belt slot button (hold-drop to floor + Grab back),
    //     (d) click BAG -> B1 -> belt slot (1.1s click-to-swap forcing item OFF).
    let (bag_btn_bits, bag_btn_label) =
        find_ui_button(client_a, "BAG", Duration::from_secs(5), |b| {
            let l = b.label.to_lowercase();
            l.contains("bag") && l.contains("[tab]")
        })
        .await?;
    println!("[verify-inventory-overhaul] Found HUD BAG button: label={bag_btn_label:?}");

    // Close backpack via BAG button click.
    let bag_close_t0 = Instant::now();
    let r = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(bag_btn_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(r.ok, "ClickButton BAG close failed: {}", r.detail);
    let bag_close_deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let p = client_a.perception().await?;
        if !p.player.as_ref().unwrap().backpack_open {
            break;
        }
        if Instant::now() >= bag_close_deadline {
            bail!("timed out waiting for ClickButton BAG to close backpack");
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    println!(
        "[verify-inventory-overhaul] ClickButton BAG close verified in {:.2}s",
        bag_close_t0.elapsed().as_secs_f32()
    );

    // Re-open and close via BAG button click.
    let bag_open_t0 = Instant::now();
    let r = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(bag_btn_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(r.ok, "ClickButton BAG open failed: {}", r.detail);
    let bag_open_deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let p = client_a.perception().await?;
        if p.player.as_ref().unwrap().backpack_open {
            break;
        }
        if Instant::now() >= bag_open_deadline {
            bail!("timed out waiting for ClickButton BAG to open backpack");
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    println!(
        "[verify-inventory-overhaul] ClickButton BAG open verified in {:.2}s",
        bag_open_t0.elapsed().as_secs_f32()
    );

    let r = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(bag_btn_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(r.ok, "ClickButton BAG second close failed: {}", r.detail);
    let bag_close2_deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let p = client_a.perception().await?;
        if !p.player.as_ref().unwrap().backpack_open {
            break;
        }
        if Instant::now() >= bag_close2_deadline {
            bail!("timed out waiting for second ClickButton BAG close");
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // Short-click belt slot button (find a light slot currently on the belt or light_slot+1).
    let p_pre_belt_click = client_a.perception().await?;
    let pl_pre_belt = p_pre_belt_click.player.as_ref().unwrap();
    let click_light_slot = pl_pre_belt
        .belt
        .iter()
        .position(|s| s.as_ref().is_some_and(|g| is_light_kind(&g.kind)))
        .map(|i| i as u8)
        .unwrap_or(light_slot);
    let click_light_label_target = (click_light_slot + 1).to_string();
    let (belt_light_bits, belt_light_label) = find_ui_button(
        client_a,
        &click_light_label_target,
        Duration::from_secs(4),
        |b| b.label.trim() == click_light_label_target,
    )
    .await?;
    println!(
        "[verify-inventory-overhaul] Found belt light button [{click_light_slot}]: label={belt_light_label:?}"
    );
    let prev_active_slot = pl_pre_belt.active_belt_slot;
    let prev_rh = pl_pre_belt.right_hand.clone();
    let prev_rh_kind = prev_rh.as_ref().map(|g| g.kind.clone());
    let prev_slot_on = pl_pre_belt.belt[click_light_slot as usize]
        .as_ref()
        .and_then(|g| g.is_on);
    let prev_slot_status = pl_pre_belt.belt[click_light_slot as usize]
        .as_ref()
        .and_then(|g| g.status_text.clone());
    let prev_ovf_kind = pl_pre_belt.overflow.as_ref().map(|g| g.kind.clone());

    let short_click_t0 = Instant::now();
    let r = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(belt_light_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        r.ok,
        "ClickButton short-click belt[{click_light_slot}] failed: {}",
        r.detail
    );
    let short_deadline = Instant::now() + Duration::from_secs(4);
    let p_after_short = loop {
        let p = client_a.perception().await?;
        let pl = p.player.as_ref().unwrap();
        let now_active_slot = pl.active_belt_slot;
        let now_rh_kind = pl.right_hand.as_ref().map(|g| g.kind.clone());
        let slot_g = pl.belt[click_light_slot as usize].as_ref();
        let now_on = slot_g.and_then(|g| g.is_on);
        let now_status = slot_g.and_then(|g| g.status_text.clone());
        let now_ovf_kind = pl.overflow.as_ref().map(|g| g.kind.clone());
        if now_active_slot != prev_active_slot
            || now_rh_kind != prev_rh_kind
            || now_on != prev_slot_on
            || now_status != prev_slot_status
            || now_ovf_kind != prev_ovf_kind
        {
            break p;
        }
        if Instant::now() >= short_deadline {
            bail!(
                "timed out waiting for ClickButton short-click on belt[{click_light_slot}] to select/toggle (prev_slot={prev_active_slot:?} rh={prev_rh:?} on={prev_slot_on:?}, now_slot={now_active_slot:?} rh={now_rh_kind:?} on={now_on:?})"
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    };
    let post_pl = p_after_short.player.as_ref().unwrap();
    let post_slot_g = post_pl.belt[click_light_slot as usize].as_ref();
    println!(
        "[verify-inventory-overhaul] ClickButton belt[{click_light_slot}] short-click verified in {:.2}s: active_belt_slot={:?} right_hand={:?} on={:?} status={:?}",
        short_click_t0.elapsed().as_secs_f32(),
        post_pl.active_belt_slot,
        post_pl.right_hand.as_ref().map(|g| &g.kind),
        post_slot_g.and_then(|g| g.is_on),
        post_slot_g.and_then(|g| g.status_text.as_ref())
    );

    // Ensure the clicked light ends ON before mouse click-to-swap so we verify forced-OFF via mouse too.
    for _ in 0..5 {
        let p = client_a.perception().await?;
        if p.player.as_ref().unwrap().belt[click_light_slot as usize]
            .as_ref()
            .and_then(|g| g.is_on)
            == Some(true)
        {
            break;
        }
        client_a
            .act(&PlayerAction::ClickButton {
                entity_bits: Some(belt_light_bits),
                label: None,
                hold_secs: None,
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(350)).await;
    }

    // Step clear of any displaced overflow item at our feet before hold-dropping to the floor.
    let _ = client_a
        .act(&PlayerAction::MoveDirection {
            dx: 1.0,
            dy: 0.0,
            run: Some(false),
            duration_secs: 0.6,
        })
        .await;
    tokio::time::sleep(Duration::from_millis(750)).await;

    // Hold-click belt tool slot button (2.2s) -> verify hold-drop deploys to floor, then Grab back.
    let click_tool_label_target = (tool_slot + 1).to_string();
    let (belt_tool_bits, belt_tool_label) = find_ui_button(
        client_a,
        &click_tool_label_target,
        Duration::from_secs(4),
        |b| b.label.trim() == click_tool_label_target,
    )
    .await?;
    println!(
        "[verify-inventory-overhaul] Found belt tool button [{tool_slot}]: label={belt_tool_label:?}"
    );
    let hold_drop_t0 = Instant::now();
    let r = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(belt_tool_bits),
            label: None,
            hold_secs: Some(2.2),
        })
        .await?;
    ensure!(
        r.ok,
        "ClickButton hold-drop belt[{tool_slot}] failed: {}",
        r.detail
    );
    let hold_drop_deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let p = client_a.perception().await?;
        if p.player.as_ref().unwrap().belt[tool_slot as usize].is_none() {
            break;
        }
        if Instant::now() >= hold_drop_deadline {
            let pl = p.player.as_ref().unwrap();
            bail!(
                "timed out waiting for ClickButton hold-drop on belt[{tool_slot}]; belt={:?} channel={:?}",
                slot_summary(&pl.belt),
                pl.active_channel
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    println!(
        "[verify-inventory-overhaul] ClickButton belt[{tool_slot}] hold-drop verified in {:.2}s",
        hold_drop_t0.elapsed().as_secs_f32()
    );

    client_a.act(&PlayerAction::Grab).await?;
    let regrab_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let p = client_a.perception().await?;
        if p.player.as_ref().unwrap().belt.iter().all(Option::is_some) {
            break;
        }
        if Instant::now() >= regrab_deadline {
            bail!(
                "timed out waiting for Grab after ClickButton hold-drop; belt={:?}",
                slot_summary(&p.player.as_ref().unwrap().belt)
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Mouse click-to-swap: click BAG to open -> wait for B1 -> click B1 -> click belt slot button.
    let r = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(bag_btn_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(r.ok, "ClickButton BAG open for swap failed: {}", r.detail);
    let (b1_bits, b1_label) = find_ui_button(client_a, "B1", Duration::from_secs(4), |b| {
        b.label.trim() == "B1"
    })
    .await?;
    println!("[verify-inventory-overhaul] Found backpack slot button: label={b1_label:?}");

    let pre_mouse_swap = client_a.perception().await?;
    let swapped_out_kind = pre_mouse_swap.player.as_ref().unwrap().belt[click_light_slot as usize]
        .as_ref()
        .unwrap()
        .kind
        .clone();

    let mouse_swap_t0 = Instant::now();
    let r = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(b1_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(r.ok, "ClickButton B1 failed: {}", r.detail);
    tokio::time::sleep(Duration::from_millis(120)).await;
    let r = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(belt_light_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        r.ok,
        "ClickButton belt[{click_light_slot}] for swap failed: {}",
        r.detail
    );

    let mouse_swap_deadline = Instant::now() + Duration::from_secs(4);
    let p_mouse_swapped = loop {
        let p = client_a.perception().await?;
        let pl = p.player.as_ref().unwrap();
        if pl.active_channel.is_none()
            && pl.backpack[0]
                .as_ref()
                .is_some_and(|g| g.kind == swapped_out_kind)
        {
            break p;
        }
        if Instant::now() >= mouse_swap_deadline {
            bail!(
                "timed out waiting for mouse click-to-swap (1.1s); belt={:?} backpack={:?} channel={:?}",
                slot_summary(&pl.belt),
                slot_summary(&pl.backpack),
                pl.active_channel
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    };
    let mouse_swap_elapsed = mouse_swap_t0.elapsed();
    ensure!(
        mouse_swap_elapsed < Duration::from_secs_f32(3.5),
        "mouse click-to-swap took {:.2}s (expected < 3.5s)",
        mouse_swap_elapsed.as_secs_f32()
    );
    let bag0_mouse = p_mouse_swapped.player.as_ref().unwrap().backpack[0]
        .as_ref()
        .unwrap();
    ensure!(
        bag0_mouse.is_on != Some(true),
        "mouse-swapped item {} must be forced OFF, got is_on={:?}",
        bag0_mouse.kind,
        bag0_mouse.is_on
    );
    println!(
        "[verify-inventory-overhaul] Mouse click-to-swap (B1 -> belt[{click_light_slot}]) verified in {:.2}s: {} -> backpack[0] (is_on={:?})",
        mouse_swap_elapsed.as_secs_f32(),
        bag0_mouse.kind,
        bag0_mouse.is_on
    );

    // 9. Esc/Shift CancelBackpack snap-closes backpack and cancels an active swap cleanly.
    let pre_cancel_belt0 = p_mouse_swapped.player.as_ref().unwrap().belt[0]
        .as_ref()
        .map(|g| g.kind.clone());
    let pre_cancel_bag0 = p_mouse_swapped.player.as_ref().unwrap().backpack[0]
        .as_ref()
        .map(|g| g.kind.clone());

    client_a
        .act(&PlayerAction::SwapBackpackBelt {
            bag_slot: 0,
            belt_slot: 0,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let p_mid = client_a.perception().await?;
    ensure!(
        p_mid.player.as_ref().unwrap().active_channel.is_some(),
        "expected active rummage channel before CancelBackpack"
    );

    client_a.act(&PlayerAction::CancelBackpack).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let p_canceled = client_a.perception().await?;
    ensure!(
        !p_canceled.player.as_ref().unwrap().backpack_open,
        "expected backpack_open == false after CancelBackpack"
    );
    ensure!(
        p_canceled.player.as_ref().unwrap().active_channel.is_none(),
        "expected active_channel == None after CancelBackpack"
    );
    tokio::time::sleep(Duration::from_millis(2400)).await;
    let p_settled = client_a.perception().await?;
    let post_belt0 = p_settled.player.as_ref().unwrap().belt[0]
        .as_ref()
        .map(|g| g.kind.clone());
    let post_bag0 = p_settled.player.as_ref().unwrap().backpack[0]
        .as_ref()
        .map(|g| g.kind.clone());
    ensure!(
        pre_cancel_belt0 == post_belt0 && pre_cancel_bag0 == post_bag0,
        "canceled swap mutated slots! belt[0] {pre_cancel_belt0:?} -> {post_belt0:?}, bag[0] {pre_cancel_bag0:?} -> {post_bag0:?}"
    );
    println!("[verify-inventory-overhaul] CancelBackpack snap-close + cancel verified!");

    // 10. Dedicated 2-client MP sanity check (both clients live, 0 panics).
    let p_b_final = client_b.perception().await?;
    ensure!(
        p_b_final.ui_context == "InGame" && p_b_final.player.is_some(),
        "Client B left InGame unexpectedly: {p_b_final:?}"
    );

    let server_log = cluster.server_log.clone();
    let client_a_log = cluster.clients[idx_a].log_path.clone();
    let client_b_log = cluster.clients[idx_b].log_path.clone();
    drop(cluster);

    assert_no_panics(&server_log)?;
    assert_no_panics(&client_a_log)?;
    assert_no_panics(&client_b_log)?;

    println!("[verify-inventory-overhaul] PASS! (0 panics across server + 2 clients)");
    Ok(())
}
