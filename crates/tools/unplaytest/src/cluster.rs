use crate::client::AgentClient;
use crate::process::{ManagedProcess, assert_no_panics, read_log_tail, write_uuid_file};
use anyhow::{Context, Result, bail, ensure};
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use unagent_core::PlayerAction;
use uuid::Uuid;

/// A running game client process paired with its HTTP bridge client and identity UUID.
pub struct ManagedClient {
    pub name: String,
    pub process: ManagedProcess,
    pub log_path: PathBuf,
    pub client: AgentClient,
    pub uuid: Uuid,
}

/// Manages a dedicated server and multiple connected autonomous game clients.
pub struct MatchCluster {
    pub server: ManagedProcess,
    pub server_log: PathBuf,
    pub server_port: u16,
    pub clients: Vec<ManagedClient>,
    pub retired_logs: Vec<PathBuf>,
    pub artifacts_dir: PathBuf,
}

impl MatchCluster {
    /// Start a dedicated server on `server_port` and wait until its lobby entity is spawned.
    pub async fn start_dedicated(
        server_bin: &Path,
        server_port: u16,
        artifacts_dir: &Path,
    ) -> Result<Self> {
        Self::start_dedicated_with_envs(server_bin, server_port, artifacts_dir, &[]).await
    }

    /// Start a dedicated server on `server_port` with extra environment variables and wait until its lobby entity is spawned.
    pub async fn start_dedicated_with_envs(
        server_bin: &Path,
        server_port: u16,
        artifacts_dir: &Path,
        envs: &[(&str, &str)],
    ) -> Result<Self> {
        fs::create_dir_all(artifacts_dir).with_context(|| {
            format!(
                "failed to create artifacts directory {}",
                artifacts_dir.display()
            )
        })?;

        let server_log = artifacts_dir.join("server.log");
        let port_str = server_port.to_string();
        let mut server = ManagedProcess::spawn_with_options(
            "dedicated_server",
            server_bin,
            ["--host", &port_str, "--free-agency-gear", "-v"],
            &server_log,
            None,
            envs,
        )?;

        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = server.try_wait()? {
                let tail = read_log_tail(&server_log, 40);
                bail!(
                    "dedicated server exited prematurely with status {}:\n{}",
                    status,
                    tail
                );
            }

            if let Ok(bytes) = fs::read(&server_log) {
                let content = String::from_utf8_lossy(&bytes);
                if content.contains("Lobby entity spawned")
                    && content.contains("listening on UDP port")
                {
                    break;
                }
            }

            if Instant::now() >= deadline {
                let tail = read_log_tail(&server_log, 40);
                bail!(
                    "timed out waiting for dedicated server lobby spawn in {}:\n{}",
                    server_log.display(),
                    tail
                );
            }

            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        Ok(Self {
            server,
            server_log,
            server_port,
            clients: Vec::new(),
            retired_logs: Vec::new(),
            artifacts_dir: artifacts_dir.to_path_buf(),
        })
    }

    /// Spawn a game client under `xvfb-run` with a fresh random UUID, wait for `/health` and `MainMenu`, and return its index.
    pub async fn spawn_client(
        &mut self,
        game_bin: &Path,
        name: &str,
        agent_port: u16,
        audio_capture: bool,
    ) -> Result<usize> {
        self.spawn_client_on_display(game_bin, name, agent_port, audio_capture, None)
            .await
    }

    /// Spawn a game client with a fresh random UUID on an explicit `DISPLAY` (or `xvfb-run` when `None`),
    /// wait for `/health` and `MainMenu`, and return its index.
    pub async fn spawn_client_on_display(
        &mut self,
        game_bin: &Path,
        name: &str,
        agent_port: u16,
        audio_capture: bool,
        display: Option<&str>,
    ) -> Result<usize> {
        let uuid_file = self.artifacts_dir.join(format!("{}_id.txt", name));
        let uuid = write_uuid_file(&uuid_file)?;
        self.spawn_client_with_uuid_on_display(
            game_bin,
            name,
            agent_port,
            audio_capture,
            uuid,
            display,
        )
        .await
    }

    /// Spawn a game client under `xvfb-run` with a fresh random UUID and extra env vars.
    pub async fn spawn_client_with_env(
        &mut self,
        game_bin: &Path,
        name: &str,
        agent_port: u16,
        audio_capture: bool,
        envs: &[(&str, &str)],
    ) -> Result<usize> {
        let uuid_file = self.artifacts_dir.join(format!("{}_id.txt", name));
        let uuid = write_uuid_file(&uuid_file)?;
        self.spawn_client_with_uuid_on_display_and_env(
            game_bin,
            name,
            agent_port,
            audio_capture,
            uuid,
            None,
            envs,
        )
        .await
    }

    /// Spawn a game client under `xvfb-run` using an explicit installation `uuid`, wait for `/health` and `MainMenu`, and return its index.
    pub async fn spawn_client_with_uuid(
        &mut self,
        game_bin: &Path,
        name: &str,
        agent_port: u16,
        audio_capture: bool,
        uuid: Uuid,
    ) -> Result<usize> {
        self.spawn_client_with_uuid_on_display_and_env(
            game_bin,
            name,
            agent_port,
            audio_capture,
            uuid,
            None,
            &[],
        )
        .await
    }

    /// Spawn a game client using an explicit installation `uuid` and optional `DISPLAY` (falling back to `xvfb-run`),
    /// wait for `/health` and `MainMenu`, and return its index.
    pub async fn spawn_client_with_uuid_on_display(
        &mut self,
        game_bin: &Path,
        name: &str,
        agent_port: u16,
        audio_capture: bool,
        uuid: Uuid,
        display: Option<&str>,
    ) -> Result<usize> {
        self.spawn_client_with_uuid_on_display_and_env(
            game_bin,
            name,
            agent_port,
            audio_capture,
            uuid,
            display,
            &[],
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_client_with_uuid_on_display_and_env(
        &mut self,
        game_bin: &Path,
        name: &str,
        agent_port: u16,
        audio_capture: bool,
        uuid: Uuid,
        display: Option<&str>,
        envs: &[(&str, &str)],
    ) -> Result<usize> {
        let uuid_file = self.artifacts_dir.join(format!("{}_id.txt", name));
        if let Some(parent) = uuid_file.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory {}", parent.display()))?;
        }
        fs::write(&uuid_file, uuid.to_string())
            .with_context(|| format!("failed to write UUID file {}", uuid_file.display()))?;
        let log_path = self.artifacts_dir.join(format!("{}.log", name));

        let join_addr = format!("127.0.0.1:{}", self.server_port);
        let agent_port_str = agent_port.to_string();
        let game_bin_str = game_bin.to_string_lossy().into_owned();
        let uuid_file_str = uuid_file.to_string_lossy().into_owned();

        let mut client_args = vec![
            "--join".to_string(),
            join_addr,
            "--installation-id-file".to_string(),
            uuid_file_str,
            "--agent-port".to_string(),
            agent_port_str,
        ];
        if std::env::var_os("UNPLAYTEST_FULL_GRAPHICS").is_none() {
            client_args.push("--low-graphics".to_string());
        }
        if audio_capture {
            client_args.push("--agent-audio-capture".to_string());
        }

        let mut process = if let Some(disp) = display {
            let mut merged_envs: Vec<(&str, &str)> = Vec::with_capacity(envs.len() + 1);
            merged_envs.push(("DISPLAY", disp));
            merged_envs.extend_from_slice(envs);
            ManagedProcess::spawn_with_options(
                name,
                game_bin,
                &client_args,
                &log_path,
                None,
                &merged_envs,
            )?
        } else {
            let mut xvfb_args = vec![
                "-a".to_string(),
                "-s".to_string(),
                "-screen 0 1280x800x24".to_string(),
                game_bin_str,
            ];
            xvfb_args.extend(client_args);
            ManagedProcess::spawn_with_options(name, "xvfb-run", &xvfb_args, &log_path, None, envs)?
        };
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

        let idx = self.clients.len();
        self.clients.push(ManagedClient {
            name: name.to_string(),
            process,
            log_path,
            client,
            uuid,
        });
        Ok(idx)
    }

    /// Drop the client at `idx`, wait `disconnect_wait` for server soft-disconnect, and respawn with the same `Uuid`.
    pub async fn reconnect_client(
        &mut self,
        idx: usize,
        game_bin: &Path,
        new_name: &str,
        agent_port: u16,
        audio_capture: bool,
        disconnect_wait: Duration,
    ) -> Result<usize> {
        ensure!(
            idx < self.clients.len(),
            "reconnect_client index {} out of bounds (len={})",
            idx,
            self.clients.len()
        );
        let old = self.clients.remove(idx);
        let uuid = old.uuid;
        self.retired_logs.push(old.log_path.clone());
        drop(old);

        tokio::time::sleep(disconnect_wait).await;

        self.spawn_client_with_uuid(game_bin, new_name, agent_port, audio_capture, uuid)
            .await
    }

    /// Select a map (matching `map_filter` if provided, else `"whispering shed"`) on `client_a`
    /// and click `Start Mission`.
    pub async fn select_map_and_start_mission(&self, map_filter: Option<&str>) -> Result<()> {
        ensure!(
            !self.clients.is_empty(),
            "select_map_and_start_mission requires at least 1 client"
        );
        let client_a = &self.clients[0];
        let filter_lower = map_filter.unwrap_or("whispering shed").to_lowercase();

        let select_map_deadline = Instant::now() + Duration::from_secs(15);
        let select_map_btn = loop {
            let p = client_a.client.perception().await?;
            if let Some(btn) = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains("select map"))
            {
                break btn.clone();
            }
            if Instant::now() >= select_map_deadline {
                let btns: Vec<String> = p
                    .ui_buttons
                    .iter()
                    .map(|b| format!("{} (disabled={})", b.label, b.disabled))
                    .collect();
                bail!(
                    "timed out waiting for 'Select Map' button on client_a; buttons={:?}",
                    btns
                );
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        };

        tokio::time::sleep(Duration::from_millis(300)).await;
        let map_open_resp = client_a
            .client
            .act(&PlayerAction::ClickButton {
                entity_bits: Some(select_map_btn.entity_bits),
                label: None,
                hold_secs: None,
            })
            .await?;
        ensure!(
            map_open_resp.ok,
            "client_a failed to click Select Map: {}",
            map_open_resp.detail
        );
        tokio::time::sleep(Duration::from_millis(400)).await;

        let map_item_deadline = Instant::now() + Duration::from_secs(10);
        let chosen_map = loop {
            let p = client_a.client.perception().await?;
            let preferred = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains(&filter_lower));
            let fallback = p.ui_buttons.iter().find(|b| {
                let l = b.label.to_lowercase();
                !b.disabled
                    && b.kind == "menu_item"
                    && !l.contains("back")
                    && !l.contains("cancel")
                    && !l.contains("select map")
            });
            if let Some(btn) = preferred.or(fallback) {
                break btn.clone();
            }
            if Instant::now() >= map_item_deadline {
                let btns: Vec<String> = p
                    .ui_buttons
                    .iter()
                    .map(|b| format!("{} ({}, disabled={})", b.label, b.kind, b.disabled))
                    .collect();
                bail!(
                    "timed out waiting for map choice '{}' on client_a; buttons={:?}",
                    filter_lower,
                    btns
                );
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        };

        let pick_resp = client_a
            .client
            .act(&PlayerAction::ClickButton {
                entity_bits: Some(chosen_map.entity_bits),
                label: None,
                hold_secs: None,
            })
            .await?;
        ensure!(
            pick_resp.ok,
            "client_a failed to select map '{}': {}",
            chosen_map.label,
            pick_resp.detail
        );
        tokio::time::sleep(Duration::from_millis(400)).await;

        let start_deadline = Instant::now() + Duration::from_secs(20);
        let start_btn = loop {
            let p = client_a.client.perception().await?;
            if let Some(btn) = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains("start mission"))
            {
                break btn.clone();
            }
            let last_buttons_summary = p
                .ui_buttons
                .iter()
                .map(|b| {
                    format!(
                        "{:?}(kind={}, disabled={}, bits={})",
                        b.label, b.kind, b.disabled, b.entity_bits
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");

            if Instant::now() >= start_deadline {
                bail!(
                    "timed out waiting for enabled 'Start Mission' button on client_a in Lobby; visible buttons: [{}]",
                    last_buttons_summary
                );
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        };

        tokio::time::sleep(Duration::from_millis(300)).await;
        let start_resp = client_a
            .client
            .act(&PlayerAction::ClickButton {
                entity_bits: Some(start_btn.entity_bits),
                label: None,
                hold_secs: None,
            })
            .await?;
        ensure!(
            start_resp.ok,
            "client_a failed to click Start Mission ({}): {}",
            start_btn.label,
            start_resp.detail
        );

        Ok(())
    }

    /// Navigate `client_a` into the lobby, select a map, start a 1-client mission,
    /// and wait until `InGame` + `Ready`.
    pub async fn start_single_client_mission(&self, map_filter: Option<&str>) -> Result<()> {
        ensure!(
            !self.clients.is_empty(),
            "start_single_client_mission requires at least 1 client"
        );
        let client_a = &self.clients[0];

        let click_lobby = PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Multiplayer Lobby".to_string()),
            hold_secs: None,
        };
        let resp_a = client_a.client.act(&click_lobby).await?;
        ensure!(
            resp_a.ok,
            "client_a failed to click Multiplayer Lobby: {}",
            resp_a.detail
        );
        client_a
            .client
            .wait_ui_context("Lobby", Duration::from_secs(30))
            .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;

        self.select_map_and_start_mission(map_filter).await?;
        client_a
            .client
            .wait_in_game_ready(Duration::from_secs(60))
            .await?;
        Ok(())
    }

    /// Navigate both Client A and Client B into the lobby, have Client A start the mission,
    /// and wait for both clients to reach `InGame` + `Ready`.
    pub async fn join_lobby_and_start_mission(&self) -> Result<()> {
        ensure!(
            self.clients.len() >= 2,
            "join_lobby_and_start_mission requires at least 2 clients (got {})",
            self.clients.len()
        );

        let client_a = &self.clients[0];
        let client_b = &self.clients[1];

        let click_lobby = PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Multiplayer Lobby".to_string()),
            hold_secs: None,
        };

        let resp_a = client_a.client.act(&click_lobby).await?;
        ensure!(
            resp_a.ok,
            "client_a failed to click Multiplayer Lobby: {}",
            resp_a.detail
        );
        client_a
            .client
            .wait_ui_context("Lobby", Duration::from_secs(30))
            .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;

        let resp_b = client_b.client.act(&click_lobby).await?;
        ensure!(
            resp_b.ok,
            "client_b failed to click Multiplayer Lobby: {}",
            resp_b.detail
        );
        client_b
            .client
            .wait_ui_context("Lobby", Duration::from_secs(30))
            .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;

        self.select_map_and_start_mission(Some("whispering shed"))
            .await?;

        let timeout = Duration::from_secs(60);
        tokio::try_join!(
            client_a.client.wait_in_game_ready(timeout),
            client_b.client.wait_in_game_ready(timeout),
        )?;

        Ok(())
    }

    /// Assert that neither the dedicated server log nor any client log contains panics or fatal errors.
    pub fn assert_all_logs_clean(&self) -> Result<()> {
        assert_no_panics(&self.server_log)?;
        for log in &self.retired_logs {
            assert_no_panics(log)?;
        }
        for c in &self.clients {
            assert_no_panics(&c.log_path)?;
        }
        Ok(())
    }
}
