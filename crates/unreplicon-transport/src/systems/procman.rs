use bevy::prelude::*;
#[cfg(not(target_arch = "wasm32"))]
use std::io::{BufRead, Write};
use unhub_client::protocol::{DedicatedToProcMan, ProcManToDedicated};

use crate::resources::{ProcManChannel, ProcManConfig, RoomAuth};

pub(super) fn app_setup(app: &mut App) {
    app.init_resource::<RoomAuth>();
    app.add_systems(Startup, setup_procman_system);
    app.add_systems(
        Update,
        (
            update_procman_system,
            idle_timeout_system,
            send_ready_when_transport_up,
        ),
    );
}

fn send_ready_when_transport_up(
    procman: Option<Res<ProcManChannel>>,
    cert_hash: Option<Res<crate::resources::ServerCertHashString>>,
    config: Option<Res<ProcManConfig>>,
    mut sent: Local<bool>,
) {
    if *sent {
        return;
    }
    let (Some(pm), Some(ch), Some(cfg)) = (procman, cert_hash, config) else {
        return;
    };
    let _ = pm.tx.send(DedicatedToProcMan::Ready {
        port: cfg.port,
        cert_hash: Some(ch.0.clone()),
    });
    *sent = true;
}

#[cfg(not(target_arch = "wasm32"))]
fn setup_procman_system(mut commands: Commands, procman_config: Res<ProcManConfig>) {
    if procman_config.procman_channel.as_deref() != Some("stdin") {
        return;
    }

    let (tx_to_procman, rx_from_bevy) = crossbeam_channel::unbounded::<DedicatedToProcMan>();
    let (tx_to_bevy, rx_from_procman) = crossbeam_channel::unbounded::<ProcManToDedicated>();

    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if let Ok(msg) = serde_json::from_str::<ProcManToDedicated>(&line) {
                let _ = tx_to_bevy.send(msg);
            }
        }
    });

    std::thread::spawn(move || {
        let stdout = std::io::stdout();
        while let Ok(msg) = rx_from_bevy.recv() {
            if let Ok(line) = serde_json::to_string(&msg) {
                let mut lock = stdout.lock();
                let _ = writeln!(lock, "{}", line);
                let _ = lock.flush();
            }
        }
    });

    // We don't send Ready here anymore. We wait until the transport is fully up.
    // Let's add a system to do it.

    commands.insert_resource(ProcManChannel {
        tx: tx_to_procman,
        rx: rx_from_procman,
    });
}

#[cfg(target_arch = "wasm32")]
fn setup_procman_system() {}

fn update_procman_system(
    procman: Option<Res<ProcManChannel>>,
    mut room_auth: ResMut<RoomAuth>,
    mut exit: MessageWriter<bevy::app::AppExit>,
) {
    let Some(procman) = procman.as_ref() else {
        return;
    };

    while let Ok(msg) = procman.rx.try_recv() {
        match msg {
            ProcManToDedicated::AssignRoom {
                room_code,
                secret: _,
                ticket_hmac_secret,
            } => {
                info!(
                    "ProcMan: Assigned room '{}'; ticket authentication active.",
                    room_code
                );
                room_auth.room_code = Some(room_code);
                room_auth.ticket_hmac_secret = Some(ticket_hmac_secret);
            }
            ProcManToDedicated::RenameRoom {
                new_code,
                new_secret: _,
            } => {
                info!("ProcMan: Room renamed to '{}'.", new_code);
                room_auth.room_code = Some(new_code);
            }
            ProcManToDedicated::WipeRoom { reason } => {
                info!("ProcMan: Room wiped: {}; exiting cleanly", reason);
                room_auth.room_code = None;
                room_auth.ticket_hmac_secret = None;
                exit.write(bevy::app::AppExit::Success);
            }
            ProcManToDedicated::Shutdown { reason } => {
                info!("ProcMan: Shutdown requested: {}", reason);
                exit.write(bevy::app::AppExit::Success);
            }
        }
    }
}

/// Automatically shut down the dedicated server if it's empty and was created via unhub.
fn idle_timeout_system(
    time: Res<Time>,
    procman: Option<Res<ProcManChannel>>,
    room_auth: Res<RoomAuth>,
    server: Option<Res<bevy_renet2::prelude::RenetServer>>,
    mut idle_timer: Local<f32>,
    mut has_had_clients: Local<bool>,
    mut exit_sent: Local<bool>,
    mut exit: MessageWriter<bevy::app::AppExit>,
) {
    // Only apply to unhub-managed servers (those with a procman channel and an assigned room).
    if procman.is_none() || room_auth.room_code.is_none() {
        *idle_timer = 0.0;
        *has_had_clients = false;
        return;
    }

    let Some(server) = server else {
        *idle_timer = 0.0;
        return;
    };

    let client_count = server.clients_id().len();

    if client_count > 0 {
        *has_had_clients = true;
        *idle_timer = 0.0;
    } else {
        *idle_timer += time.delta_secs();
        let timeout_secs = if *has_had_clients { 300.0 } else { 15.0 };
        if *idle_timer >= timeout_secs && !*exit_sent {
            info!(
                "Dedicated server is empty and idle for {:.0}s; shutting down.",
                timeout_secs
            );
            exit.write(bevy::app::AppExit::Success);
            *exit_sent = true;
        }
    }
}
