use crate::client::AgentClient;
use crate::cluster::MatchCluster;
use crate::scenarios::verify_b09::enter_truck_and_select_ghost;
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::{AudioSnapRequest, GearPerception, PlayerAction, PlayerPerception};

#[derive(Debug, Clone, Serialize)]
struct FlaskSnapshot {
    slot: String,
    kind: String,
    name: String,
    is_on: Option<bool>,
    status_text: Option<String>,
    units_left: Option<i32>,
    is_emptying: bool,
}

fn parse_flask_units(status_text: Option<&str>) -> Option<i32> {
    let text = status_text?;
    let lower = text.to_lowercase();
    if let Some(idx) = lower.find("units left") {
        let prefix = lower[..idx].trim_end();
        if let Some(num_str) = prefix.split_whitespace().last()
            && let Ok(val) = num_str.parse::<i32>()
        {
            return Some(val);
        }
    }
    if lower.contains("flask ready") {
        return Some(200);
    }
    if lower.contains("flask empty") || lower.contains("empty") {
        return Some(0);
    }
    None
}

fn to_flask_snapshot(slot: &str, gear: &GearPerception) -> FlaskSnapshot {
    let status_text = gear.status_text.clone();
    let is_emptying = status_text
        .as_deref()
        .is_some_and(|s| s.to_lowercase().contains("emptying"));
    let units_left = parse_flask_units(status_text.as_deref());
    FlaskSnapshot {
        slot: slot.to_string(),
        kind: gear.kind.clone(),
        name: gear.name.clone(),
        is_on: gear.is_on,
        status_text,
        units_left,
        is_emptying,
    }
}

fn find_repellent_flask(p: &PlayerPerception) -> Option<FlaskSnapshot> {
    let player = p.player.as_ref()?;
    let is_flask = |g: &GearPerception| {
        g.kind == "RepellentFlask" || g.kind.to_lowercase().contains("repellent")
    };
    if let Some(rh) = player.right_hand.as_ref().filter(|g| is_flask(g)) {
        return Some(to_flask_snapshot("right_hand", rh));
    }
    if let Some(lh) = player.left_hand.as_ref().filter(|g| is_flask(g)) {
        return Some(to_flask_snapshot("left_hand", lh));
    }
    for (idx, item) in player.inventory.iter().enumerate() {
        if is_flask(item) {
            return Some(to_flask_snapshot(&format!("inventory[{idx}]"), item));
        }
    }
    None
}

async fn rejoin_mission(client: &AgentClient) -> Result<()> {
    let resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Multiplayer Lobby".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        resp.ok,
        "reconnecting client failed to click Multiplayer Lobby: {}",
        resp.detail
    );

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last_join_click = Instant::now() - Duration::from_secs(5);
    loop {
        let p = client.perception().await?;
        if p.ui_context == "InGame" && p.simulation_state == "Ready" && p.player.is_some() {
            return Ok(());
        }
        if p.ui_context == "Lobby"
            && last_join_click.elapsed() >= Duration::from_secs(2)
            && let Some(join_btn) = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains("join mission"))
        {
            let _ = client
                .act(&PlayerAction::ClickButton {
                    entity_bits: Some(join_btn.entity_bits),
                    label: None,
                    hold_secs: None,
                })
                .await?;
            last_join_click = Instant::now();
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out rejoining mission: ui={} sim={} player={} buttons={:?}",
                p.ui_context,
                p.simulation_state,
                p.player.is_some(),
                p.ui_buttons
                    .iter()
                    .map(|b| (&b.label, b.disabled))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn exit_truck_if_inside(client: &AgentClient) -> Result<()> {
    let p = client.perception().await?;
    if p.in_game_ui.as_deref() != Some("Truck") {
        return Ok(());
    }
    let exit_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Exit Truck".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        exit_resp.ok,
        "client failed to click Exit Truck: {}",
        exit_resp.detail
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let p = client.perception().await?;
        if p.in_game_ui.as_deref() != Some("Truck") {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for client to exit truck");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn equip_flask_in_right_hand(client: &AgentClient) -> Result<FlaskSnapshot> {
    for _ in 0..6 {
        let p = client.perception().await?;
        let flask = find_repellent_flask(&p)
            .context("RepellentFlask missing from player hands/inventory")?;
        if flask.slot == "right_hand" {
            return Ok(flask);
        }
        if flask.slot == "left_hand" {
            let resp = client.act(&PlayerAction::SwapHands).await?;
            ensure!(resp.ok, "SwapHands failed: {}", resp.detail);
        } else {
            let resp = client
                .act(&PlayerAction::CycleInventory { prev: Some(false) })
                .await?;
            ensure!(resp.ok, "CycleInventory failed: {}", resp.detail);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let p = client.perception().await?;
    let flask = find_repellent_flask(&p)
        .context("RepellentFlask missing after cycling hands/inventory")?;
    ensure!(
        flask.slot == "right_hand",
        "failed to move RepellentFlask to right_hand (stuck in {})",
        flask.slot
    );
    Ok(flask)
}

/// Verify bug B17 end-to-end across a dedicated server and client disconnect/rejoin:
/// Case A: A freshly crafted, closed RepellentFlask must stay closed (not spontaneously start
/// emptying) after disconnect + rejoin with the same installation UUID.
/// Case B: A partially emptied RepellentFlask must preserve its reduced `qty` (not reset to
/// full 200 units) after disconnect + rejoin with the same installation UUID.
pub async fn run_verify_b17(
    artifacts_dir: &Path,
    server_port: u16,
    agent_port: u16,
    game_bin: &Path,
    server_bin: &Path,
) -> Result<()> {
    let mut cluster = MatchCluster::start_dedicated(server_bin, server_port, artifacts_dir).await?;
    let client_idx = cluster
        .spawn_client(game_bin, "client_a", agent_port, true)
        .await?;
    let uuid_a = cluster.clients[client_idx].uuid;

    cluster
        .start_single_client_mission(Some("whispering shed"))
        .await?;

    let (selected_ghost, craft_btn) =
        enter_truck_and_select_ghost(&cluster.clients[client_idx].client).await?;

    let craft_resp = cluster.clients[client_idx]
        .client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(craft_btn.entity_bits),
            label: None,
            hold_secs: Some(1.3),
        })
        .await?;
    ensure!(
        craft_resp.ok,
        "client_a failed to hold Craft Repellent: {}",
        craft_resp.detail
    );

    tokio::time::sleep(Duration::from_millis(2500)).await;

    let p_before = cluster.clients[client_idx].client.perception().await?;
    let flask_before_disconnect = find_repellent_flask(&p_before)
        .context("crafted RepellentFlask not found in Client A perception")?;
    ensure!(
        !flask_before_disconnect.is_emptying
            && flask_before_disconnect.units_left == Some(200),
        "expected freshly crafted closed full RepellentFlask before disconnect, got {:?}",
        flask_before_disconnect
    );

    let shot_before = cluster.clients[client_idx]
        .client
        .screenshot(&artifacts_dir.join("b17_before_disconnect.png"))
        .await?;

    // -------------------------------------------------------------------------
    // Case A: Closed full flask survives disconnect + rejoin without opening
    // -------------------------------------------------------------------------
    let client_idx = cluster
        .reconnect_client(
            client_idx,
            game_bin,
            "client_a_rejoin",
            agent_port,
            true,
            Duration::from_millis(2500),
        )
        .await?;
    rejoin_mission(&cluster.clients[client_idx].client).await?;

    let p_rejoin_closed = cluster.clients[client_idx].client.perception().await?;
    let flask_after_rejoin_closed = find_repellent_flask(&p_rejoin_closed);
    let shot_after_closed = cluster.clients[client_idx]
        .client
        .screenshot(&artifacts_dir.join("b17_after_rejoin_closed.png"))
        .await?;

    tokio::time::sleep(Duration::from_millis(2000)).await;
    let p_rejoin_closed_2s = cluster.clients[client_idx].client.perception().await?;
    let flask_after_rejoin_closed_2s = find_repellent_flask(&p_rejoin_closed_2s);
    let shot_after_closed_2s = cluster.clients[client_idx]
        .client
        .screenshot(&artifacts_dir.join("b17_after_rejoin_closed_2s.png"))
        .await?;

    let spontaneously_opened_on_rejoin = flask_after_rejoin_closed
        .as_ref()
        .is_none_or(|f| f.is_emptying || f.units_left.is_none_or(|u| u < 200))
        || flask_after_rejoin_closed_2s
            .as_ref()
            .is_none_or(|f| f.is_emptying || f.units_left.is_none_or(|u| u < 200));

    // -------------------------------------------------------------------------
    // Case B: Spray flask -> partial/empty -> disconnect -> rejoin -> NOT reset to full
    // -------------------------------------------------------------------------
    exit_truck_if_inside(&cluster.clients[client_idx].client).await?;
    let pre_spray_flask = equip_flask_in_right_hand(&cluster.clients[client_idx].client).await?;

    if !pre_spray_flask.is_emptying && pre_spray_flask.units_left.is_some_and(|u| u > 0) {
        let spray_resp = cluster.clients[client_idx]
            .client
            .act(&PlayerAction::UseRightHand)
            .await?;
        ensure!(
            spray_resp.ok,
            "UseRightHand failed to activate flask: {}",
            spray_resp.detail
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        let check_p = cluster.clients[client_idx].client.perception().await?;
        if let Some(f) = find_repellent_flask(&check_p)
            && !f.is_emptying
            && f.units_left.is_some_and(|u| u > 0)
        {
            let _ = cluster.clients[client_idx]
                .client
                .act(&PlayerAction::UseRightHand)
                .await?;
        }
    }

    tokio::time::sleep(Duration::from_millis(3500)).await;

    let spraying_audio_snap = cluster.clients[client_idx]
        .client
        .audio_snap(&AudioSnapRequest {
            seconds: 3.5,
            ogg_path: artifacts_dir
                .join("b17_spraying_audio.ogg")
                .to_string_lossy()
                .into_owned(),
            spectrogram_path: Some(
                artifacts_dir
                    .join("b17_spraying_audio_spec.png")
                    .to_string_lossy()
                    .into_owned(),
            ),
            wav_path: None,
        })
        .await?;

    // Give client->server component replication a brief moment to flush before disconnect.
    tokio::time::sleep(Duration::from_millis(800)).await;

    let p_before_spray_disconnect = cluster.clients[client_idx].client.perception().await?;
    let flask_before_spray_disconnect = find_repellent_flask(&p_before_spray_disconnect);
    let units_before_spray_disconnect = flask_before_spray_disconnect
        .as_ref()
        .and_then(|f| f.units_left);

    let client_idx = cluster
        .reconnect_client(
            client_idx,
            game_bin,
            "client_a_rejoin_2",
            agent_port,
            true,
            Duration::from_millis(2500),
        )
        .await?;
    rejoin_mission(&cluster.clients[client_idx].client).await?;

    let p_after_spray_rejoin = cluster.clients[client_idx].client.perception().await?;
    let flask_after_spray_rejoin = find_repellent_flask(&p_after_spray_rejoin);
    let units_after_spray_rejoin = flask_after_spray_rejoin
        .as_ref()
        .and_then(|f| f.units_left);

    let shot_after_partial = cluster.clients[client_idx]
        .client
        .screenshot(&artifacts_dir.join("b17_after_rejoin_partial.png"))
        .await?;

    let reset_to_full_on_rejoin = match (units_before_spray_disconnect, units_after_spray_rejoin) {
        (Some(before), Some(after)) => before < 195 && after >= 195,
        _ => false,
    };

    let logs_check = cluster.assert_all_logs_clean();
    let logs_clean = logs_check.is_ok();

    let summary = json!({
        "bug": "B17_verify",
        "uuid_a": uuid_a.to_string(),
        "selected_ghost": selected_ghost,
        "flask_before_disconnect": flask_before_disconnect,
        "flask_after_rejoin_closed": flask_after_rejoin_closed,
        "flask_after_rejoin_closed_2s": flask_after_rejoin_closed_2s,
        "spontaneously_opened_on_rejoin": spontaneously_opened_on_rejoin,
        "flask_before_spray_disconnect": flask_before_spray_disconnect,
        "units_before_spray_disconnect": units_before_spray_disconnect,
        "flask_after_spray_rejoin": flask_after_spray_rejoin,
        "units_after_spray_rejoin": units_after_spray_rejoin,
        "reset_to_full_on_rejoin": reset_to_full_on_rejoin,
        "logs_clean": logs_clean,
        "screenshots": {
            "before_disconnect": shot_before,
            "after_rejoin_closed": shot_after_closed,
            "after_rejoin_closed_2s": shot_after_closed_2s,
            "after_rejoin_partial": shot_after_partial,
        },
        "audio": spraying_audio_snap,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    drop(cluster);

    logs_check?;
    ensure!(
        !spontaneously_opened_on_rejoin,
        "B17 Case A failed: RepellentFlask spontaneously opened or lost units on rejoin (after_rejoin={:?}, after_2s={:?})",
        flask_after_rejoin_closed,
        flask_after_rejoin_closed_2s
    );
    ensure!(
        units_before_spray_disconnect.is_some_and(|u| u < 195),
        "B17 Case B setup failed: expected sprayed flask < 195 units before disconnect, got {:?}",
        flask_before_spray_disconnect
    );
    ensure!(
        !reset_to_full_on_rejoin,
        "B17 Case B failed: RepellentFlask reset to full on rejoin (before={:?}, after={:?})",
        units_before_spray_disconnect,
        units_after_spray_rejoin
    );

    Ok(())
}
