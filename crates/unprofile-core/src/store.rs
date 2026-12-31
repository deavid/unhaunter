use bevy::prelude::Resource;
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex};

use crate::profile::{CURRENT_PROFILE_SCHEMA_VERSION, PlayerProfileData};

/// Storage port for persisting `PlayerProfileData` without coupling Tier-1 core crates
/// to filesystem or browser `LocalStorage` I/O.
pub trait ProfileStorageBackend: Send + Sync + fmt::Debug {
    fn persist(&self, data: &PlayerProfileData) -> Result<(), String>;
}

/// In-memory backend for unit tests (zero temp files, zero `bevy-persistent`).
#[derive(Debug, Clone, Default)]
pub struct InMemoryProfileBackend {
    last_saved: Arc<Mutex<Option<PlayerProfileData>>>,
}

impl InMemoryProfileBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn last_saved(&self) -> Option<PlayerProfileData> {
        self.last_saved.lock().ok().and_then(|g| g.clone())
    }
}

impl ProfileStorageBackend for InMemoryProfileBackend {
    fn persist(&self, data: &PlayerProfileData) -> Result<(), String> {
        if let Ok(mut guard) = self.last_saved.lock() {
            *guard = Some(data.clone());
        }
        Ok(())
    }
}

/// Hexagonal Bevy resource wrapping `PlayerProfileData` with an ergonomic
/// `Deref`/`DerefMut`/`.get()`/`.persist()` API.
#[derive(Resource, Debug)]
pub struct PlayerProfileStore {
    data: PlayerProfileData,
    backend: Box<dyn ProfileStorageBackend>,
}

impl PlayerProfileStore {
    pub fn new(data: PlayerProfileData, backend: Box<dyn ProfileStorageBackend>) -> Self {
        Self { data, backend }
    }

    /// Creates an in-memory store for deterministic unit/ECS tests.
    pub fn in_memory(data: PlayerProfileData) -> Self {
        Self::new(data, Box::new(InMemoryProfileBackend::new()))
    }

    /// Creates an in-memory store while returning a handle to inspect persisted snapshots.
    pub fn in_memory_with_handle(data: PlayerProfileData) -> (Self, InMemoryProfileBackend) {
        let backend = InMemoryProfileBackend::new();
        let store = Self::new(data, Box::new(backend.clone()));
        (store, backend)
    }

    pub fn get(&self) -> &PlayerProfileData {
        &self.data
    }

    /// Stamps `schema_version`, `last_saved_by_version`, `revision`, and `last_saved_unix_secs`,
    /// then delegates to the backend.
    pub fn persist(&mut self) -> Result<(), String> {
        self.data.schema_version = CURRENT_PROFILE_SCHEMA_VERSION;
        self.data.last_saved_by_version = env!("CARGO_PKG_VERSION").to_string();
        self.data.revision = self.data.revision.saturating_add(1);
        self.data.last_saved_unix_secs = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.backend.persist(&self.data)
    }

    /// Persists an adopted cross-channel save without bumping `revision` or
    /// `last_saved_unix_secs`, keeping `career_watermark()` equal to the peer
    /// so equal-SemVer channels do not ping-pong across subsequent boots.
    pub fn persist_adopted(&mut self, version_str: &str) -> Result<(), String> {
        self.data.schema_version = CURRENT_PROFILE_SCHEMA_VERSION;
        self.data.last_saved_by_version = version_str.to_string();
        self.backend.persist(&self.data)
    }
}

impl Deref for PlayerProfileStore {
    type Target = PlayerProfileData;

    fn deref(&self) -> &Self::Target {
        &self.data
    }
}

impl DerefMut for PlayerProfileStore {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.data
    }
}

/// Non-blocking startup notice displayed on `MainMenu` when an unreadable save was quarantined.
#[derive(Resource, Debug, Clone, PartialEq, Eq)]
pub enum ProfileRecoveryNotice {
    RestoredFromBackup {
        backup_location: String,
        quarantine_location: String,
    },
    ResetAfterCorruption {
        quarantine_location: String,
        reason: String,
    },
}
