use anyhow::{Context, Result, bail};
use reqwest::Client;
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::{
    ActionResponse, AudioSnapRequest, AudioSnapResponse, AutopilotGoal, AutopilotStatus,
    PlayerAction, PlayerPerception, ScreenshotRequest, ScreenshotResponse, TimeControlRequest,
    TimeControlResponse, TimelineResponse,
};

/// HTTP client for a single `unagent-plugin` game instance.
#[derive(Clone)]
pub struct AgentClient {
    http: Client,
    base_url: String,
}

impl AgentClient {
    /// Construct an `AgentClient` targeting `http://127.0.0.1:<port>`.
    pub fn new(port: u16) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .expect("failed to build reqwest client");
        Self {
            http,
            base_url: format!("http://127.0.0.1:{}", port),
        }
    }

    /// Perform a single non-blocking health probe returning `Ok(true)` when healthy.
    pub async fn probe_health(&self) -> bool {
        let url = format!("{}/health", self.base_url);
        matches!(
            self.http.get(&url).timeout(Duration::from_secs(2)).send().await,
            Ok(resp) if resp.status().is_success()
        )
    }

    /// Poll `/health` until it responds with HTTP 200 or `timeout` elapses.
    pub async fn wait_health(&self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let url = format!("{}/health", self.base_url);
            let last_err = match self
                .http
                .get(&url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => return Ok(()),
                Ok(resp) => format!("HTTP {}", resp.status()),
                Err(err) => err.to_string(),
            };
            if Instant::now() >= deadline {
                bail!(
                    "timed out waiting for {} /health after {:?}: {}",
                    self.base_url,
                    timeout,
                    last_err
                );
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Fetch a perception snapshot via `GET /perception`.
    pub async fn perception(&self) -> Result<PlayerPerception> {
        let url = format!("{}/perception", self.base_url);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {} failed", url))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("GET {} returned {}: {}", url, status, body);
        }
        resp.json::<PlayerPerception>()
            .await
            .with_context(|| format!("failed to parse PlayerPerception from {}", url))
    }

    /// Dispatch a `PlayerAction` via `POST /act`.
    pub async fn act(&self, action: &PlayerAction) -> Result<ActionResponse> {
        let url = format!("{}/act", self.base_url);
        let resp = self
            .http
            .post(&url)
            .json(action)
            .send()
            .await
            .with_context(|| format!("POST {} failed", url))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("POST {} returned {}: {}", url, status, body);
        }
        resp.json::<ActionResponse>()
            .await
            .with_context(|| format!("failed to parse ActionResponse from {}", url))
    }

    /// Capture a PNG screenshot via `POST /screenshot`.
    pub async fn screenshot(&self, path: &Path) -> Result<ScreenshotResponse> {
        let url = format!("{}/screenshot", self.base_url);
        let req = ScreenshotRequest {
            path: path.to_string_lossy().into_owned(),
        };
        let resp = self
            .http
            .post(&url)
            .json(&req)
            .send()
            .await
            .with_context(|| format!("POST {} failed", url))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("POST {} returned {}: {}", url, status, body);
        }
        resp.json::<ScreenshotResponse>()
            .await
            .with_context(|| format!("failed to parse ScreenshotResponse from {}", url))
    }

    /// Export recent rendered audio via `POST /audio/snap`.
    pub async fn audio_snap(&self, req: &AudioSnapRequest) -> Result<AudioSnapResponse> {
        let url = format!("{}/audio/snap", self.base_url);
        let resp = self
            .http
            .post(&url)
            .json(req)
            .send()
            .await
            .with_context(|| format!("POST {} failed", url))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("POST {} returned {}: {}", url, status, body);
        }
        resp.json::<AudioSnapResponse>()
            .await
            .with_context(|| format!("failed to parse AudioSnapResponse from {}", url))
    }

    /// Control simulation clock via `POST /time`.
    pub async fn time_control(&self, req: &TimeControlRequest) -> Result<TimeControlResponse> {
        let url = format!("{}/time", self.base_url);
        let resp = self
            .http
            .post(&url)
            .json(req)
            .send()
            .await
            .with_context(|| format!("POST {} failed", url))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("POST {} returned {}: {}", url, status, body);
        }
        resp.json::<TimeControlResponse>()
            .await
            .with_context(|| format!("failed to parse TimeControlResponse from {}", url))
    }

    /// Fetch current 60Hz autopilot state via `GET /autopilot`.
    pub async fn get_autopilot(&self) -> Result<AutopilotStatus> {
        let url = format!("{}/autopilot", self.base_url);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {} failed", url))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("GET {} returned {}: {}", url, status, body);
        }
        resp.json::<AutopilotStatus>()
            .await
            .with_context(|| format!("failed to parse AutopilotStatus from {}", url))
    }

    /// Set the 60Hz autopilot goal via `POST /autopilot`.
    pub async fn set_autopilot(&self, goal: &AutopilotGoal) -> Result<AutopilotStatus> {
        let url = format!("{}/autopilot", self.base_url);
        let resp = self
            .http
            .post(&url)
            .json(goal)
            .send()
            .await
            .with_context(|| format!("POST {} failed", url))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("POST {} returned {}: {}", url, status, body);
        }
        resp.json::<AutopilotStatus>()
            .await
            .with_context(|| format!("failed to parse AutopilotStatus from {}", url))
    }

    /// Fetch flight-recorder timeline entries via `GET /timeline`.
    pub async fn timeline(&self, since_seq: Option<u64>) -> Result<TimelineResponse> {
        let url = match since_seq {
            Some(seq) => format!("{}/timeline?since_seq={}", self.base_url, seq),
            None => format!("{}/timeline", self.base_url),
        };
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {} failed", url))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("GET {} returned {}: {}", url, status, body);
        }
        resp.json::<TimelineResponse>()
            .await
            .with_context(|| format!("failed to parse TimelineResponse from {}", url))
    }

    /// Poll perception until `ui_context == target` or `timeout` expires.
    pub async fn wait_ui_context(
        &self,
        target: &str,
        timeout: Duration,
    ) -> Result<PlayerPerception> {
        let deadline = Instant::now() + timeout;
        loop {
            let last_ctx = match self.perception().await {
                Ok(p) => {
                    if p.ui_context == target {
                        return Ok(p);
                    }
                    format!("{} (sim={})", p.ui_context, p.simulation_state)
                }
                Err(err) => format!("<err: {}>", err),
            };
            if Instant::now() >= deadline {
                bail!(
                    "timed out waiting for {} ui_context='{}' after {:?}; last='{}'",
                    self.base_url,
                    target,
                    timeout,
                    last_ctx
                );
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Poll perception until `ui_context == "InGame"`, `simulation_state == "Ready"`, and `player.is_some()`.
    ///
    /// If solo mission selection routes through `LoadoutStaging` (Spec 19), automatically clicks
    /// `"Deploy Mission"` (with a 1.5s cooldown) so existing playtest scenarios proceed cleanly.
    pub async fn wait_in_game_ready(&self, timeout: Duration) -> Result<PlayerPerception> {
        let deadline = Instant::now() + timeout;
        let mut last_deploy_click: Option<Instant> = None;
        loop {
            let last_state = match self.perception().await {
                Ok(p) => {
                    if p.ui_context == "InGame"
                        && p.simulation_state == "Ready"
                        && p.player.is_some()
                    {
                        return Ok(p);
                    }
                    if p.ui_context == "LoadoutStaging"
                        && last_deploy_click
                            .is_none_or(|t| t.elapsed() >= Duration::from_millis(1500))
                        && let Some(btn) = p
                            .ui_buttons
                            .iter()
                            .find(|b| b.label.contains("Deploy Mission") && !b.disabled)
                    {
                        let _ = self
                            .act(&PlayerAction::ClickButton {
                                entity_bits: Some(btn.entity_bits),
                                label: Some(btn.label.clone()),
                                hold_secs: None,
                            })
                            .await;
                        last_deploy_click = Some(Instant::now());
                    }
                    format!(
                        "ui={} sim={} player={}",
                        p.ui_context,
                        p.simulation_state,
                        p.player.is_some()
                    )
                }
                Err(err) => format!("<err: {}>", err),
            };
            if Instant::now() >= deadline {
                bail!(
                    "timed out waiting for {} InGame+Ready after {:?}; last='{}'",
                    self.base_url,
                    timeout,
                    last_state
                );
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}
