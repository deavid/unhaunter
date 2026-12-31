use crate::client::AgentClient;
use crate::process::{ManagedProcess, assert_no_panics, read_log_tail, write_uuid_file};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Client;
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use unagent_core::{PlayerAction, PlayerPerception};
use unhub_client::protocol::{
    ChallengeRequest, ChallengeResponse, CreateRoomRequest, CreateRoomResponse, RoomState,
};
use uuid::Uuid;

pub struct VerifyB21Config {
    pub artifacts_dir: PathBuf,
    pub hub_port: u16,
    pub procman_port: u16,
    pub server_port_start: u16,
    pub server_port_end: u16,
    pub agent_base_port: u16,
    pub game_bin: PathBuf,
    pub server_bin: PathBuf,
    pub hub_bin: PathBuf,
    pub procman_bin: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
struct PublicRoomInfo {
    code: String,
    game_version: String,
    state: RoomState,
    player_count: u8,
}

struct ManagedHubClient {
    _name: String,
    _process: ManagedProcess,
    log_path: PathBuf,
    client: AgentClient,
    uuid: Uuid,
}

struct HubCluster {
    _hub: ManagedProcess,
    hub_log: PathBuf,
    _procman: ManagedProcess,
    procman_log: PathBuf,
    clients: Vec<ManagedHubClient>,
    hub_url: String,
    debug_key: String,
    http: Client,
}

impl HubCluster {
    fn assert_all_logs_clean(&self) -> Result<()> {
        assert_no_panics(&self.hub_log)?;
        assert_no_panics(&self.procman_log)?;
        for c in &self.clients {
            assert_no_panics(&c.log_path)?;
        }
        Ok(())
    }

    async fn list_rooms(&self) -> Result<Vec<PublicRoomInfo>> {
        let url = format!("{}/v1/rooms?include_private=true", self.hub_url);
        let resp = self
            .http
            .get(&url)
            .header("X-Unhub-Debug-Key", &self.debug_key)
            .send()
            .await
            .with_context(|| format!("GET {} failed", url))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("GET {} returned {}: {}", url, status, body);
        }
        resp.json::<Vec<PublicRoomInfo>>()
            .await
            .with_context(|| format!("failed to parse PublicRoomInfo list from {}", url))
    }

    async fn create_room_via_api(
        &self,
        game_version: &str,
        protocol_hash: &str,
    ) -> Result<CreateRoomResponse> {
        let player_uuid = Uuid::new_v4();
        let challenge_url = format!("{}/v1/challenge", self.hub_url);
        let challenge_resp = self
            .http
            .post(&challenge_url)
            .json(&ChallengeRequest { player_uuid })
            .send()
            .await
            .with_context(|| format!("POST {} failed", challenge_url))?;
        let challenge_status = challenge_resp.status();
        if !challenge_status.is_success() {
            let body = challenge_resp.text().await.unwrap_or_default();
            bail!(
                "POST {} returned {}: {}",
                challenge_url,
                challenge_status,
                body
            );
        }
        let challenge: ChallengeResponse = challenge_resp.json().await?;
        let solution = unhub_client::solve_pow(&challenge.nonce, challenge.difficulty);

        let create_url = format!("{}/v1/rooms/create", self.hub_url);
        let create_resp = self
            .http
            .post(&create_url)
            .json(&CreateRoomRequest {
                player_uuid,
                game_version: game_version.to_string(),
                protocol_hash: protocol_hash.to_string(),
                nonce: challenge.nonce,
                solution,
            })
            .send()
            .await
            .with_context(|| format!("POST {} failed", create_url))?;
        let create_status = create_resp.status();
        if !create_status.is_success() {
            let body = create_resp.text().await.unwrap_or_default();
            bail!("POST {} returned {}: {}", create_url, create_status, body);
        }
        create_resp
            .json::<CreateRoomResponse>()
            .await
            .context("failed to parse CreateRoomResponse")
    }
}

fn create_symlink(target: &Path, link: &Path) -> Result<()> {
    if link.exists() || fs::symlink_metadata(link).is_ok() {
        fs::remove_file(link).or_else(|_| fs::remove_dir_all(link))?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).with_context(|| {
            format!(
                "failed to create symlink {} -> {}",
                link.display(),
                target.display()
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        bail!("verify-b21 symlink bundle creation requires unix");
    }
    Ok(())
}

fn create_library_bundle(
    library_dir: &Path,
    version: &str,
    protocol_hash: &str,
    server_bin: &Path,
    assets_dir: &Path,
) -> Result<()> {
    let bundle_dir = library_dir.join(version);
    fs::create_dir_all(&bundle_dir)
        .with_context(|| format!("failed to create bundle dir {}", bundle_dir.display()))?;
    fs::write(bundle_dir.join("VERSION"), format!("{}\n", version))?;
    fs::write(
        bundle_dir.join("PROTOCOL_HASH"),
        format!("{}\n", protocol_hash),
    )?;
    create_symlink(server_bin, &bundle_dir.join("unhaunter_dedicated"))?;
    create_symlink(assets_dir, &bundle_dir.join("assets"))?;
    Ok(())
}

fn query_protocol_hash(server_bin: &Path) -> Result<String> {
    let output = std::process::Command::new(server_bin)
        .arg("--print-protocol-hash")
        .output()
        .with_context(|| {
            format!(
                "failed to run {} --print-protocol-hash",
                server_bin.display()
            )
        })?;
    ensure!(
        output.status.success(),
        "{} --print-protocol-hash exited with {}: {}",
        server_bin.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let hash = String::from_utf8_lossy(&output.stdout).trim().to_string();
    ensure!(
        !hash.is_empty(),
        "empty protocol hash returned by server_bin"
    );
    Ok(hash)
}

async fn spawn_hub_client(
    artifacts_dir: &Path,
    game_bin: &Path,
    hub_url: &str,
    name: &str,
    agent_port: u16,
) -> Result<ManagedHubClient> {
    let uuid_file = artifacts_dir.join(format!("{}_id.txt", name));
    let uuid = write_uuid_file(&uuid_file)?;
    let log_path = artifacts_dir.join(format!("{}.log", name));

    let agent_port_str = agent_port.to_string();
    let game_bin_str = game_bin.to_string_lossy().into_owned();
    let uuid_file_str = uuid_file.to_string_lossy().into_owned();

    let args = vec![
        "-a".to_string(),
        "-s".to_string(),
        "-screen 0 1280x800x24".to_string(),
        game_bin_str,
        "--hub-url".to_string(),
        hub_url.to_string(),
        "--installation-id-file".to_string(),
        uuid_file_str,
        "--agent-port".to_string(),
        agent_port_str,
        "--agent-audio-capture".to_string(),
    ];

    let mut process = ManagedProcess::spawn(name, "xvfb-run", &args, &log_path)?;
    let client = AgentClient::new(agent_port);

    let health_deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = process.try_wait()? {
            let tail = read_log_tail(&log_path, 40);
            bail!(
                "client '{}' exited before /health became ready (status {}):\n{}",
                name,
                status,
                tail
            );
        }
        if client.probe_health().await {
            break;
        }
        if Instant::now() >= health_deadline {
            let tail = read_log_tail(&log_path, 40);
            bail!(
                "timed out waiting for client '{}' /health on port {}:\n{}",
                name,
                agent_port,
                tail
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    client.wait_health(Duration::from_secs(5)).await?;

    let menu_deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = process.try_wait()? {
            let tail = read_log_tail(&log_path, 40);
            bail!(
                "client '{}' exited while waiting for MainMenu (status {}):\n{}",
                name,
                status,
                tail
            );
        }
        let last_ctx = match client.perception().await {
            Ok(p) if p.ui_context == "MainMenu" => break,
            Ok(p) => format!("{} (boot={})", p.ui_context, p.boot_state),
            Err(err) => format!("<err: {}>", err),
        };
        if Instant::now() >= menu_deadline {
            let tail = read_log_tail(&log_path, 40);
            bail!(
                "timed out waiting for client '{}' MainMenu (last={}):\n{}",
                name,
                last_ctx,
                tail
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    Ok(ManagedHubClient {
        _name: name.to_string(),
        _process: process,
        log_path,
        client,
        uuid,
    })
}

fn char_to_key_name(c: char) -> Result<&'static str> {
    match c.to_ascii_uppercase() {
        'C' => Ok("KeyC"),
        'D' => Ok("KeyD"),
        'F' => Ok("KeyF"),
        'G' => Ok("KeyG"),
        'H' => Ok("KeyH"),
        'J' => Ok("KeyJ"),
        'K' => Ok("KeyK"),
        'L' => Ok("KeyL"),
        'M' => Ok("KeyM"),
        'P' => Ok("KeyP"),
        'R' => Ok("KeyR"),
        'S' => Ok("KeyS"),
        'T' => Ok("KeyT"),
        'V' => Ok("KeyV"),
        'W' => Ok("KeyW"),
        'X' => Ok("KeyX"),
        '2' => Ok("Digit2"),
        '4' => Ok("Digit4"),
        '7' => Ok("Digit7"),
        '9' => Ok("Digit9"),
        other => bail!("unsupported room code character '{}'", other),
    }
}

async fn enter_hub_ui(client: &AgentClient, label: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let p = client.perception().await?;
        if p.ui_context == "Hub" {
            return Ok(());
        }
        if p.ui_context == "MainMenu" {
            let _ = client
                .act(&PlayerAction::ClickButton {
                    entity_bits: None,
                    label: Some("Play Online".to_string()),
                    hold_secs: None,
                })
                .await?;
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out waiting for {} to enter Hub UI (last ui_context={}, buttons={:?})",
                label,
                p.ui_context,
                p.ui_buttons
                    .iter()
                    .map(|b| (&b.label, b.disabled))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

async fn type_room_code_and_click_join(client: &AgentClient, code: &str) -> Result<()> {
    for ch in code.chars() {
        let key = char_to_key_name(ch)?;
        let resp = client
            .act(&PlayerAction::PressKey {
                key: key.to_string(),
            })
            .await?;
        ensure!(resp.ok, "PressKey '{}' failed: {}", key, resp.detail);
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;

    let join_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Join Room".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        join_resp.ok,
        "failed to click Join Room: {}",
        join_resp.detail
    );
    Ok(())
}

async fn select_whispering_shed_and_start(client: &AgentClient) -> Result<()> {
    let select_map_deadline = Instant::now() + Duration::from_secs(15);
    let select_map_btn = loop {
        let p = client.perception().await?;
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase().contains("select map"))
        {
            break btn.clone();
        }
        if Instant::now() >= select_map_deadline {
            bail!(
                "timed out waiting for 'Select Map' button; buttons={:?}",
                p.ui_buttons
                    .iter()
                    .map(|b| (&b.label, b.disabled))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    let open_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(select_map_btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        open_resp.ok,
        "failed to click Select Map: {}",
        open_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(350)).await;

    let map_deadline = Instant::now() + Duration::from_secs(10);
    let chosen_map = loop {
        let p = client.perception().await?;
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase().contains("whispering shed"))
        {
            break btn.clone();
        }
        if Instant::now() >= map_deadline {
            bail!(
                "timed out waiting for 'The Whispering Shed' map item; buttons={:?}",
                p.ui_buttons
                    .iter()
                    .map(|b| (&b.label, &b.kind, b.disabled))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    let pick_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(chosen_map.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        pick_resp.ok,
        "failed to select map '{}': {}",
        chosen_map.label,
        pick_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(350)).await;

    let start_deadline = Instant::now() + Duration::from_secs(20);
    let start_btn = loop {
        let p = client.perception().await?;
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase().contains("start mission"))
        {
            break btn.clone();
        }
        if Instant::now() >= start_deadline {
            bail!(
                "timed out waiting for 'Start Mission' button; buttons={:?}",
                p.ui_buttons
                    .iter()
                    .map(|b| (&b.label, b.disabled))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    let start_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(start_btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        start_resp.ok,
        "failed to click Start Mission: {}",
        start_resp.detail
    );
    Ok(())
}

async fn wait_in_game_ui_pause(client: &AgentClient, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let p = client.perception().await?;
        if p.in_game_ui.as_deref() == Some("Pause") {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out waiting for in_game_ui=Pause (last in_game_ui={:?}, ui_context={})",
                p.in_game_ui,
                p.ui_context
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn wait_button_enabled(
    client: &AgentClient,
    needle: &str,
    timeout: Duration,
) -> Result<PlayerPerception> {
    let needle_lower = needle.to_lowercase();
    let deadline = Instant::now() + timeout;
    loop {
        let p = client.perception().await?;
        if p.ui_buttons
            .iter()
            .any(|b| !b.disabled && b.label.to_lowercase().contains(&needle_lower))
        {
            return Ok(p);
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out waiting for enabled button '{}'; ui_context={} buttons={:?}",
                needle,
                p.ui_context,
                p.ui_buttons
                    .iter()
                    .map(|b| (&b.label, b.disabled))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Disconnect cleanly from an active InGame session:
/// `Escape` (Pause) -> `KeyQ` (Quit to Lobby) -> `Exit Lobby` -> `Disconnect from Server`.
async fn disconnect_from_ingame(client: &AgentClient) -> Result<()> {
    let esc_resp = client
        .act(&PlayerAction::PressKey {
            key: "Escape".to_string(),
        })
        .await?;
    ensure!(esc_resp.ok, "PressKey Escape failed: {}", esc_resp.detail);
    wait_in_game_ui_pause(client, Duration::from_secs(5)).await?;

    let q_resp = client
        .act(&PlayerAction::PressKey {
            key: "KeyQ".to_string(),
        })
        .await?;
    ensure!(q_resp.ok, "PressKey KeyQ failed: {}", q_resp.detail);
    client
        .wait_ui_context("Lobby", Duration::from_secs(15))
        .await?;
    // Respect Lobby's 0.1s state-entry click guard.
    tokio::time::sleep(Duration::from_millis(250)).await;

    let exit_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Exit Lobby".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        exit_resp.ok,
        "failed to click Exit Lobby: {}",
        exit_resp.detail
    );
    client
        .wait_ui_context("MainMenu", Duration::from_secs(10))
        .await?;

    wait_button_enabled(client, "Disconnect from Server", Duration::from_secs(5)).await?;
    let dc_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Disconnect from Server".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        dc_resp.ok,
        "failed to click Disconnect from Server: {}",
        dc_resp.detail
    );
    Ok(())
}

async fn finish_rejoin_to_ingame(client: &AgentClient, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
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
                "timed out finishing rejoin to InGame+Ready: ui={} sim={} player={} buttons={:?}",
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

/// Verify B21 end-to-end:
/// 1. Room creation, KeyboardInput room-code join, and ProcMan heartbeat game_version preservation (`0.4.0-beta.1` != `0.4.0-dev`).
/// 2. Mission start, clean leader disconnect -> immediate leadership transfer, and fast same-room rejoin.
/// 3. Invalid room code (`XXXXX`) surfaces human-readable `HubError.message` in the Hub UI.
pub async fn run_verify_b21(cfg: VerifyB21Config) -> Result<()> {
    fs::create_dir_all(&cfg.artifacts_dir).with_context(|| {
        format!(
            "failed to create artifacts directory {}",
            cfg.artifacts_dir.display()
        )
    })?;
    let artifacts_dir = fs::canonicalize(&cfg.artifacts_dir)?;
    let game_bin = fs::canonicalize(&cfg.game_bin)
        .with_context(|| format!("missing game_bin {}", cfg.game_bin.display()))?;
    let server_bin = fs::canonicalize(&cfg.server_bin)
        .with_context(|| format!("missing server_bin {}", cfg.server_bin.display()))?;
    let hub_bin = fs::canonicalize(&cfg.hub_bin)
        .with_context(|| format!("missing hub_bin {}", cfg.hub_bin.display()))?;
    let procman_bin = fs::canonicalize(&cfg.procman_bin)
        .with_context(|| format!("missing procman_bin {}", cfg.procman_bin.display()))?;
    let assets_dir = fs::canonicalize("assets").context("missing ./assets directory")?;

    let protocol_hash = query_protocol_hash(&server_bin)?;

    let hub_run_dir = artifacts_dir.join("hub_run");
    let procman_run_dir = artifacts_dir.join("procman_run");
    let library_dir = artifacts_dir.join("library");
    for d in [&hub_run_dir, &procman_run_dir, &library_dir] {
        if d.exists() {
            fs::remove_dir_all(d)?;
        }
        fs::create_dir_all(d)?;
    }

    create_library_bundle(
        &library_dir,
        "0.4.0-dev",
        &protocol_hash,
        &server_bin,
        &assets_dir,
    )?;
    create_library_bundle(
        &library_dir,
        "0.4.0-beta.1",
        &protocol_hash,
        &server_bin,
        &assets_dir,
    )?;

    let procman_uuid = Uuid::new_v4();
    let hmac_secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());

    let hub_config_ron = format!(
        "(\n\
            \x20   version: 1,\n\
            \x20   api_bind: \"127.0.0.1:{}\",\n\
            \x20   procman_bind: \"127.0.0.1:{}\",\n\
            \x20   official_server_keys: {{}},\n\
            \x20   banned_uuids: [],\n\
            \x20   allowed_procman_uuids: [\"{}\"],\n\
            \x20   max_rooms_per_ip: 5,\n\
            \x20   trust_proxy_headers: false,\n\
            \x20   pow_difficulty: 4,\n\
            \x20   stats_log_path: None,\n\
        )\n",
        cfg.hub_port, cfg.procman_port, procman_uuid
    );
    fs::write(hub_run_dir.join("hub_config.ron"), hub_config_ron)?;

    let procman_config_ron = format!(
        "(\n\
            \x20   hub_addr: \"127.0.0.1:{}\",\n\
            \x20   public_addr: \"127.0.0.1\",\n\
            \x20   installation_id: \"{}\",\n\
            \x20   port_range: ({}, {}),\n\
            \x20   library_dir: \"{}\",\n\
            \x20   max_total_instances: 4,\n\
            \x20   debug_children: false,\n\
            \x20   ticket_hmac_secret: \"{}\",\n\
        )\n",
        cfg.procman_port,
        procman_uuid,
        cfg.server_port_start,
        cfg.server_port_end,
        library_dir.display(),
        hmac_secret
    );
    fs::write(
        procman_run_dir.join("procman_config.ron"),
        procman_config_ron,
    )?;

    let hub_log = artifacts_dir.join("unhub.log");
    let mut hub_proc = ManagedProcess::spawn_with_options(
        "unhub",
        &hub_bin,
        std::iter::empty::<&str>(),
        &hub_log,
        Some(&hub_run_dir),
        &[("UNHUB_EXPOSE_ROOMS", "1"), ("NO_COLOR", "1")],
    )?;

    let hub_url = format!("http://127.0.0.1:{}", cfg.hub_port);
    let http = Client::builder().timeout(Duration::from_secs(10)).build()?;

    let hub_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = hub_proc.try_wait()? {
            bail!(
                "unhub exited prematurely ({}):\n{}",
                status,
                read_log_tail(&hub_log, 40)
            );
        }
        if matches!(
            http.get(format!("{}/health", hub_url)).send().await,
            Ok(r) if r.status().is_success()
        ) {
            break;
        }
        if Instant::now() >= hub_deadline {
            bail!(
                "timed out waiting for unhub /health:\n{}",
                read_log_tail(&hub_log, 40)
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    let procman_log = artifacts_dir.join("unprocman.log");
    let mut procman_proc = ManagedProcess::spawn_with_options(
        "unprocman",
        &procman_bin,
        std::iter::empty::<&str>(),
        &procman_log,
        Some(&procman_run_dir),
        &[("UNPROCMAN_HEARTBEAT_SECS", "2"), ("NO_COLOR", "1")],
    )?;

    let pm_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = procman_proc.try_wait()? {
            bail!(
                "unprocman exited prematurely ({}):\n{}",
                status,
                read_log_tail(&procman_log, 40)
            );
        }
        if let Ok(text) = fs::read_to_string(&procman_log)
            && text.contains("Connected to Hub")
            && text.contains("2 valid bundles")
        {
            break;
        }
        if Instant::now() >= pm_deadline {
            bail!(
                "timed out waiting for unprocman to connect to hub:\n{}",
                read_log_tail(&procman_log, 40)
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    let debug_key = {
        let key_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = fs::read_to_string(&hub_log)
                && let Some(line) = text.lines().find(|l| l.starts_with("UNHUB_DEBUG_KEY="))
            {
                break line
                    .trim_start_matches("UNHUB_DEBUG_KEY=")
                    .trim()
                    .to_string();
            }
            if Instant::now() >= key_deadline {
                bail!(
                    "timed out waiting for UNHUB_DEBUG_KEY in {}:\n{}",
                    hub_log.display(),
                    read_log_tail(&hub_log, 40)
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };

    let mut cluster = HubCluster {
        _hub: hub_proc,
        hub_log,
        _procman: procman_proc,
        procman_log,
        clients: Vec::new(),
        hub_url: hub_url.clone(),
        debug_key,
        http,
    };

    let client_a = spawn_hub_client(
        &artifacts_dir,
        &game_bin,
        &hub_url,
        "client_a",
        cfg.agent_base_port,
    )
    .await?;
    let client_b = spawn_hub_client(
        &artifacts_dir,
        &game_bin,
        &hub_url,
        "client_b",
        cfg.agent_base_port + 1,
    )
    .await?;
    cluster.clients.push(client_a);
    cluster.clients.push(client_b);

    // -------------------------------------------------------------------------
    // Check 1a: Heartbeat Version Preservation (0.4.0-beta.1 != 0.4.0-dev)
    // -------------------------------------------------------------------------
    // Run this before the UI room so only one dedicated server runs at a time
    // (each dedicated server binds UDP port, port+1 WT, port+2 WS).
    let beta_created = cluster
        .create_room_via_api("0.4.0-beta.1", &protocol_hash)
        .await?;
    let beta_code = beta_created.code.clone();
    let rooms_beta_initial = cluster.list_rooms().await?;
    let beta_initial = rooms_beta_initial
        .iter()
        .find(|r| r.code == beta_code)
        .context("beta room missing from GET /v1/rooms right after creation")?
        .clone();
    ensure!(
        beta_initial.game_version == "0.4.0-beta.1",
        "expected initial beta room game_version '0.4.0-beta.1', got '{}'",
        beta_initial.game_version
    );

    tokio::time::sleep(Duration::from_secs(3)).await;
    let rooms_after_hb = cluster.list_rooms().await?;
    let beta_after_hb = rooms_after_hb
        .iter()
        .find(|r| r.code == beta_code)
        .context("beta room missing from GET /v1/rooms after 3s heartbeat window")?
        .clone();
    ensure!(
        beta_after_hb.game_version == "0.4.0-beta.1",
        "heartbeat clobbered beta room game_version to '{}'!",
        beta_after_hb.game_version
    );

    // Wait for unprocman's 5s unused-room reclaim + WipeRoom so port 15225 is free.
    let reclaim_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let rooms = cluster.list_rooms().await?;
        let pm_log = fs::read_to_string(&cluster.procman_log).unwrap_or_default();
        if rooms.is_empty() && pm_log.contains("Room wiped: Unused room reclaimed") {
            tokio::time::sleep(Duration::from_millis(500)).await;
            break;
        }
        if Instant::now() >= reclaim_deadline {
            bail!(
                "timed out waiting for unprocman to reclaim beta room {}; rooms={:?}",
                beta_code,
                rooms
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    // -------------------------------------------------------------------------
    // Check 1b: Real UI Room Create, KeyboardInput Join, & Heartbeat Check
    // -------------------------------------------------------------------------
    enter_hub_ui(&cluster.clients[0].client, "client_a").await?;
    let create_resp = cluster.clients[0]
        .client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Create Room".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        create_resp.ok,
        "client_a failed to click Create Room: {}",
        create_resp.detail
    );
    cluster.clients[0]
        .client
        .wait_ui_context("Lobby", Duration::from_secs(30))
        .await?;

    let rooms_after_create = cluster.list_rooms().await?;
    let ui_room = rooms_after_create
        .iter()
        .find(|r| r.game_version == "0.4.0-dev")
        .context("expected UI-created room in GET /v1/rooms")?
        .clone();
    ensure!(
        ui_room.code.len() == 5,
        "expected 5-char room code, got '{}'",
        ui_room.code
    );
    ensure!(
        ui_room.state == RoomState::Lobby,
        "expected initial UI room state Lobby, got {:?}",
        ui_room.state
    );
    let room_code = ui_room.code.clone();

    enter_hub_ui(&cluster.clients[1].client, "client_b").await?;
    type_room_code_and_click_join(&cluster.clients[1].client, &room_code).await?;
    cluster.clients[1]
        .client
        .wait_ui_context("Lobby", Duration::from_secs(30))
        .await?;

    let count_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let rooms = cluster.list_rooms().await?;
        if let Some(r) = rooms.iter().find(|r| r.code == room_code)
            && r.player_count == 2
        {
            break;
        }
        if Instant::now() >= count_deadline {
            bail!(
                "timed out waiting for room {} player_count == 2; rooms={:?}",
                room_code,
                rooms
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    tokio::time::sleep(Duration::from_secs(3)).await;
    let rooms_after_dev_hb = cluster.list_rooms().await?;
    let dev_after_hb = rooms_after_dev_hb
        .iter()
        .find(|r| r.code == room_code)
        .context("UI dev room missing after 3s heartbeat window")?
        .clone();
    ensure!(
        dev_after_hb.game_version == "0.4.0-dev",
        "expected dev room game_version '0.4.0-dev', got '{}'",
        dev_after_hb.game_version
    );

    // -------------------------------------------------------------------------
    // Check 2: Mission Start, Leader Disconnect -> Immediate Transfer, & Fast Rejoin
    // -------------------------------------------------------------------------
    select_whispering_shed_and_start(&cluster.clients[0].client).await?;
    let mission_timeout = Duration::from_secs(60);
    tokio::try_join!(
        cluster.clients[0]
            .client
            .wait_in_game_ready(mission_timeout),
        cluster.clients[1]
            .client
            .wait_in_game_ready(mission_timeout),
    )?;

    let shot_before_dc = cluster.clients[0]
        .client
        .screenshot(&artifacts_dir.join("verify_b21_ingame_before_dc.png"))
        .await?;

    let uuid_a = cluster.clients[0].uuid;
    let uuid_b = cluster.clients[1].uuid;
    disconnect_from_ingame(&cluster.clients[0].client).await?;

    tokio::time::sleep(Duration::from_millis(1500)).await;
    let p_after_dc = cluster.clients[0].client.perception().await?;
    ensure!(
        p_after_dc.ui_context == "MainMenu",
        "expected client_a to stay on MainMenu after disconnect, got {}",
        p_after_dc.ui_context
    );
    ensure!(
        p_after_dc
            .ui_buttons
            .iter()
            .any(|b| !b.disabled && b.label.to_lowercase().contains("play online")),
        "expected 'Play Online' enabled on client_a after disconnect (no rogue auto-reconnect); buttons={:?}",
        p_after_dc
            .ui_buttons
            .iter()
            .map(|b| (&b.label, b.disabled))
            .collect::<Vec<_>>()
    );

    let rooms_after_dc = cluster.list_rooms().await?;
    let room_after_dc = rooms_after_dc
        .iter()
        .find(|r| r.code == room_code)
        .context("UI room missing after client_a disconnect")?;
    ensure!(
        room_after_dc.player_count == 1,
        "expected player_count == 1 after client_a disconnect, got {}",
        room_after_dc.player_count
    );
    let hub_room_state_after_dc = format!("{:?}", room_after_dc.state);

    let procman_text = fs::read_to_string(&cluster.procman_log)?;
    let expected_transfer_log = format!("Leader disconnected; new leader_uuid=Some({})", uuid_b);
    ensure!(
        procman_text.contains(&expected_transfer_log),
        "expected '{}' in unprocman.log; tail:\n{}",
        expected_transfer_log,
        read_log_tail(&cluster.procman_log, 40)
    );
    let expected_dc_log = format!("Player {} soft-disconnected", uuid_a);
    ensure!(
        procman_text.contains(&expected_dc_log),
        "expected '{}' in unprocman.log",
        expected_dc_log
    );

    // Immediate rejoin (<2s after disconnect verification)
    let rejoin_start = Instant::now();
    enter_hub_ui(&cluster.clients[0].client, "client_a_rejoin").await?;
    type_room_code_and_click_join(&cluster.clients[0].client, &room_code).await?;
    finish_rejoin_to_ingame(&cluster.clients[0].client, Duration::from_secs(45)).await?;
    let rejoin_elapsed_secs = rejoin_start.elapsed().as_secs_f32();

    let shot_rejoined = cluster.clients[0]
        .client
        .screenshot(&artifacts_dir.join("verify_b21_rejoined.png"))
        .await?;

    let client_a_log_rejoin = fs::read_to_string(&cluster.clients[0].log_path)?;
    ensure!(
        !client_a_log_rejoin.contains("already_in_room")
            && !client_a_log_rejoin.contains("NetcodeError::Expired"),
        "unexpected rejoin error in client_a.log"
    );

    // -------------------------------------------------------------------------
    // Check 3: Invalid Room Code Surfaces Human-Readable HubError.message
    // -------------------------------------------------------------------------
    disconnect_from_ingame(&cluster.clients[0].client).await?;
    enter_hub_ui(&cluster.clients[0].client, "client_a_invalid_code").await?;
    type_room_code_and_click_join(&cluster.clients[0].client, "XXXXX").await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let shot_invalid = cluster.clients[0]
        .client
        .screenshot(&artifacts_dir.join("verify_b21_invalid_code.png"))
        .await?;

    let client_a_log_final = fs::read_to_string(&cluster.clients[0].log_path)?;
    ensure!(
        client_a_log_final.contains("Room XXXXX not found."),
        "expected parsed HubError.message 'Room XXXXX not found.' in client_a.log; tail:\n{}",
        read_log_tail(&cluster.clients[0].log_path, 40)
    );
    ensure!(
        !client_a_log_final.contains("Status 404") && !client_a_log_final.contains("Status: 404"),
        "raw HTTP 404 status leaked into client_a.log instead of HubError.message"
    );

    cluster.assert_all_logs_clean()?;

    let summary = json!({
        "scenario": "verify_b21",
        "hub_port": cfg.hub_port,
        "procman_port": cfg.procman_port,
        "room_code": room_code,
        "beta_room_code": beta_code,
        "check_1_version_preservation": {
            "beta_initial_version": beta_initial.game_version,
            "beta_after_heartbeat_version": beta_after_hb.game_version,
            "dev_after_heartbeat_version": dev_after_hb.game_version,
            "passed": true
        },
        "check_2_disconnect_leader_transfer_and_rejoin": {
            "client_a_uuid": uuid_a.to_string(),
            "client_b_uuid": uuid_b.to_string(),
            "hub_room_state_after_dc": hub_room_state_after_dc,
            "leader_transferred_to_b": true,
            "stayed_on_main_menu": true,
            "rejoin_elapsed_secs": rejoin_elapsed_secs,
            "ingame_before_dc_screenshot": shot_before_dc.path,
            "rejoined_screenshot": shot_rejoined.path,
            "passed": true
        },
        "check_3_invalid_room_code_error": {
            "invalid_code": "XXXXX",
            "expected_message": "Room XXXXX not found.",
            "invalid_code_screenshot": shot_invalid.path,
            "passed": true
        },
        "logs_clean": true
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    Ok(())
}
