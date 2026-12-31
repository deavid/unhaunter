use bevy::prelude::*;
use unaudiospatial_core::events::LocalSoundEvent;
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::types::gear::kind::GearKind;
use uninput_core::states::InGameUiState;
use uninteraction_core::interaction::Toggleable;
use unplayer_core::components::{
    MainPlayer, PlayerDisconnected, PlayerLeftMission, PlayerSpectating, PlayerSprite,
};
use unreplicon_core::identity::generate_deterministic_name;
use unspatial_core::position::Position;
use unspatial_core::viewpoint::RemoteFeedKind;
use untruck_core::components::in_truck::InTruck;
use untruck_core::types::tab::TabContents;

use crate::assets::TruckUiAssets;
use crate::colors;

/// One-shot programmatic request to switch the active Truck UI tab (e.g. from `Location Map`'s
/// `[ Watch Feed -> ]` button or double-clicking a camera/teammate pin).
#[derive(Resource, Debug, Default)]
pub(crate) struct PendingTruckTabSwitch(pub(crate) Option<TabContents>);

/// Shared hover cross-highlight seam between the left `Sensors` panel and `Location Map` pins.
#[derive(Resource, Debug, Default)]
pub(crate) struct MapSensorHoverHighlight {
    #[allow(dead_code)]
    pub(crate) hovered_entity: Option<Entity>,
}

/// Canonical entry in the Truck's `1..=N` feed switcher (`Location Map` & `Camera Feed`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CameraFeedEntry {
    pub(crate) entity: Entity,
    pub(crate) kind: RemoteFeedKind,
    /// Full display label (e.g. `"CAM 01 — Kitchen (F0)"` or `"BODYCAM — Alice"`).
    pub(crate) label: String,
    /// Compact label for map pins/badges (e.g. `"CAM 01"` or `"Alice"`).
    pub(crate) short_name: String,
    pub(crate) position: Position,
    pub(crate) floor_z: i64,
    pub(crate) tmx_floor: i32,
    pub(crate) room_name: String,
    /// For `Videocam`, whether IR night vision (`Toggleable.is_on`) is currently ON.
    pub(crate) is_nv_on: bool,
    /// True if a teammate bodycam is currently inside the Truck (sorted to the end of the list).
    pub(crate) in_truck: bool,
    /// Deterministic tie-breaker (`network_id` or `entity.to_bits()`).
    pub(crate) sort_id: u64,
}

/// Entity-sticky shared feed selection synchronized across `Location Map` and `Camera Feed`.
#[derive(Resource, Debug, Default)]
pub(crate) struct SelectedCameraFeed {
    pub(crate) selected_entity: Option<Entity>,
    pub(crate) sources: Vec<CameraFeedEntry>,
}

impl SelectedCameraFeed {
    /// Returns `(1-based index, total count, entry)` for the currently selected source.
    pub(crate) fn current(&self) -> Option<(usize, usize, &CameraFeedEntry)> {
        let total = self.sources.len();
        if total == 0 {
            return None;
        }
        let idx = self
            .selected_entity
            .and_then(|sel| self.sources.iter().position(|e| e.entity == sel))
            .unwrap_or(0);
        Some((idx + 1, total, &self.sources[idx]))
    }

    /// Keeps `selected_entity` locked to the same entity if still present; otherwise selects the
    /// first available source (or clears to `None` when empty).
    pub(crate) fn reconcile(&mut self) {
        if self.sources.is_empty() {
            self.selected_entity = None;
            return;
        }
        if let Some(sel) = self.selected_entity
            && self.sources.iter().any(|e| e.entity == sel)
        {
            return;
        }
        self.selected_entity = Some(self.sources[0].entity);
    }

    #[allow(dead_code)]
    pub(crate) fn select_entity(&mut self, entity: Entity) -> bool {
        if self.sources.iter().any(|e| e.entity == entity) {
            let changed = self.selected_entity != Some(entity);
            self.selected_entity = Some(entity);
            changed
        } else {
            false
        }
    }

    pub(crate) fn step_prev(&mut self) -> bool {
        let total = self.sources.len();
        if total == 0 {
            return false;
        }
        let cur = self
            .selected_entity
            .and_then(|sel| self.sources.iter().position(|e| e.entity == sel))
            .unwrap_or(0);
        let next = if cur == 0 { total - 1 } else { cur - 1 };
        let target = self.sources[next].entity;
        let changed = self.selected_entity != Some(target);
        self.selected_entity = Some(target);
        changed
    }

    pub(crate) fn step_next(&mut self) -> bool {
        let total = self.sources.len();
        if total == 0 {
            return false;
        }
        let cur = self
            .selected_entity
            .and_then(|sel| self.sources.iter().position(|e| e.entity == sel))
            .unwrap_or(0);
        let next = (cur + 1) % total;
        let target = self.sources[next].entity;
        let changed = self.selected_entity != Some(target);
        self.selected_entity = Some(target);
        changed
    }

    /// Formats the canonical compact switcher caption (`"2/5 · CAM 01 — Kitchen (F0)"` or
    /// `"0/0 · No cameras deployed"`).
    pub(crate) fn formatted_caption(&self) -> String {
        match self.current() {
            Some((idx, total, entry)) => format!("{idx}/{total} · {}", entry.label),
            None => "0/0 · No cameras deployed".to_string(),
        }
    }
}

/// Shared button marker for `[ <- ]` and `[ -> ]` feed-switcher controls in both `Location Map`
/// and `Camera Feed`.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FeedSwitcherButton {
    Prev,
    Next,
    WatchFeed,
}

/// Marker for the shared `k/N · <Label>` text node inside a feed-switcher bar.
#[derive(Component, Debug)]
pub(crate) struct FeedSwitcherCaptionText;

/// Deterministically sorts raw feed entries per Spec 11 §0:
/// 1. Deployed `Videocam`s first: `(tmx_floor DESC, room_name ASC, sort_id ASC)` -> assigned `CAM 01..`.
/// 2. Living field teammates next (`in_truck == false` before `in_truck == true`), sorted by `sort_id ASC`.
pub(crate) fn sort_and_label_feed_entries(entries: &mut [CameraFeedEntry]) {
    entries.sort_by(|a, b| {
        let group_a = match a.kind {
            RemoteFeedKind::Videocam => 0u8,
            RemoteFeedKind::Bodycam => {
                if a.in_truck {
                    2u8
                } else {
                    1u8
                }
            }
        };
        let group_b = match b.kind {
            RemoteFeedKind::Videocam => 0u8,
            RemoteFeedKind::Bodycam => {
                if b.in_truck {
                    2u8
                } else {
                    1u8
                }
            }
        };
        group_a.cmp(&group_b).then_with(|| match a.kind {
            RemoteFeedKind::Videocam => b
                .tmx_floor
                .cmp(&a.tmx_floor)
                .then_with(|| a.room_name.cmp(&b.room_name))
                .then_with(|| a.sort_id.cmp(&b.sort_id)),
            RemoteFeedKind::Bodycam => a.sort_id.cmp(&b.sort_id),
        })
    });

    let mut cam_num = 0usize;
    for entry in entries.iter_mut() {
        match entry.kind {
            RemoteFeedKind::Videocam => {
                cam_num += 1;
                entry.short_name = format!("CAM {cam_num:02}");
                let floor_tag = format_tmx_floor_short(entry.tmx_floor);
                entry.label = format!("CAM {cam_num:02} — {} ({floor_tag})", entry.room_name);
            }
            RemoteFeedKind::Bodycam => {
                if entry.in_truck {
                    entry.label = format!("BODYCAM — {} (IN VAN)", entry.short_name);
                } else {
                    let floor_tag = format_tmx_floor_short(entry.tmx_floor);
                    entry.label = format!("BODYCAM — {} ({floor_tag})", entry.short_name);
                }
            }
        }
    }
}

/// Formats a canonical TMX floor number as `F2`, `F1`, `F0`, `B1`, `B2`...
pub fn format_tmx_floor_short(tmx_floor: i32) -> String {
    if tmx_floor < 0 {
        format!("B{}", tmx_floor.abs())
    } else {
        format!("F{tmx_floor}")
    }
}

/// Spawns the shared compact switcher bar (`[ <- ]  k/N · <Label>  [ -> ]` plus optional
/// `[ Watch Feed -> ]` button) inside either `Location Map` or `Camera Feed`.
pub(crate) fn spawn_feed_switcher_controls(
    parent: &mut ChildSpawnerCommands,
    assets: &TruckUiAssets,
    include_watch_button: bool,
) {
    let spawn_btn = |p: &mut ChildSpawnerCommands, kind: FeedSwitcherButton, text: &str| {
        p.spawn((
            Button,
            kind,
            Interaction::None,
            Node {
                padding: UiRect::axes(Val::Px(10.0 * UI_SCALE), Val::Px(4.0 * UI_SCALE)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(3.0 * UI_SCALE)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(Color::srgba(0.11, 0.16, 0.21, 0.95)),
            BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.75)),
        ))
        .with_children(|b| {
            b.spawn((
                Text::new(text),
                TextFont {
                    font: assets.font_titillium_semibold.clone(),
                    font_size: 15.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(colors::TRUCKUI_ACCENT3_COLOR),
            ));
        });
    };

    spawn_btn(parent, FeedSwitcherButton::Prev, "<-");

    parent.spawn((
        FeedSwitcherCaptionText,
        Text::new("0/0 · No cameras deployed"),
        TextFont {
            font: assets.font_titillium_semibold.clone(),
            font_size: 15.0 * FONT_SCALE,
            ..default()
        },
        TextColor(colors::TRUCKUI_TEXT_COLOR),
        Node {
            flex_grow: 1.0,
            margin: UiRect::axes(Val::Px(8.0 * UI_SCALE), Val::ZERO),
            ..default()
        },
    ));

    spawn_btn(parent, FeedSwitcherButton::Next, "->");

    if include_watch_button {
        spawn_btn(parent, FeedSwitcherButton::WatchFeed, "Watch Feed ->");
    }
}

fn short_player_display_name(full_name: &str) -> String {
    full_name
        .split_whitespace()
        .last()
        .unwrap_or(full_name)
        .to_string()
}

/// Refreshes [`SelectedCameraFeed`] with all deployed `Videocam`s (even when `is_on == false`)
/// and all living teammates.
#[allow(clippy::type_complexity)]
pub(crate) fn refresh_camera_feed_sources(
    mut feed: ResMut<SelectedCameraFeed>,
    room_topology: Option<Res<RoomTopology>>,
    board_topology: Option<Res<BoardTopology>>,
    q_cams: Query<(Entity, &GearKind, &Position, Option<&Toggleable>), With<DeployedGear>>,
    q_players: Query<
        (
            Entity,
            &PlayerSprite,
            &Position,
            Has<MainPlayer>,
            Has<InTruck>,
        ),
        (
            Without<PlayerSpectating>,
            Without<PlayerDisconnected>,
            Without<PlayerLeftMission>,
        ),
    >,
) {
    let mut entries = Vec::new();

    for (entity, kind, pos, tog) in &q_cams {
        if *kind != GearKind::Videocam {
            continue;
        }
        let bpos = pos.to_board_position();
        let tmx_floor = board_topology
            .as_deref()
            .map(|bt| crate::activity::tmx_floor_for_z(&bt.floor_z_map, bpos.z))
            .unwrap_or(bpos.z as i32);
        let room_name = room_topology
            .as_deref()
            .and_then(|rt| rt.room_tiles.get(&bpos).cloned())
            .unwrap_or_else(|| "Exterior".to_string());
        entries.push(CameraFeedEntry {
            entity,
            kind: RemoteFeedKind::Videocam,
            label: String::new(),
            short_name: String::new(),
            position: *pos,
            floor_z: bpos.z,
            tmx_floor,
            room_name,
            is_nv_on: tog.is_some_and(|t| t.is_on),
            in_truck: false,
            sort_id: entity.to_bits(),
        });
    }

    for (entity, ps, pos, is_main, is_in_truck) in &q_players {
        if is_main {
            continue;
        }
        let bpos = pos.to_board_position();
        let tmx_floor = board_topology
            .as_deref()
            .map(|bt| crate::activity::tmx_floor_for_z(&bt.floor_z_map, bpos.z))
            .unwrap_or(bpos.z as i32);
        let room_name = room_topology
            .as_deref()
            .and_then(|rt| rt.room_tiles.get(&bpos).cloned())
            .unwrap_or_else(|| {
                if is_in_truck {
                    "Van".to_string()
                } else {
                    "Exterior".to_string()
                }
            });
        let full_name = generate_deterministic_name(ps.id);
        entries.push(CameraFeedEntry {
            entity,
            kind: RemoteFeedKind::Bodycam,
            label: String::new(),
            short_name: short_player_display_name(&full_name),
            position: *pos,
            floor_z: bpos.z,
            tmx_floor,
            room_name,
            is_nv_on: false,
            in_truck: is_in_truck,
            sort_id: ps.network_id.0,
        });
    }

    sort_and_label_feed_entries(&mut entries);
    feed.sources = entries;
    feed.reconcile();
}

fn handle_feed_switcher_interactions(
    mut feed: ResMut<SelectedCameraFeed>,
    mut tab_switch: ResMut<PendingTruckTabSwitch>,
    mut local_audio: MessageWriter<LocalSoundEvent>,
    mut q_btns: Query<
        (
            &Interaction,
            &FeedSwitcherButton,
            &mut BackgroundColor,
            &mut BorderColor,
        ),
        Changed<Interaction>,
    >,
) {
    let has_sources = !feed.sources.is_empty();
    for (interaction, kind, mut bg, mut border) in &mut q_btns {
        match *interaction {
            Interaction::Pressed if has_sources => {
                *bg = BackgroundColor(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.45));
                *border = BorderColor::all(colors::TRUCKUI_ACCENT3_COLOR);
                let clicked = match kind {
                    FeedSwitcherButton::Prev => {
                        feed.step_prev();
                        true
                    }
                    FeedSwitcherButton::Next => {
                        feed.step_next();
                        true
                    }
                    FeedSwitcherButton::WatchFeed => {
                        tab_switch.0 = Some(TabContents::CameraFeed);
                        true
                    }
                };
                if clicked {
                    local_audio.write(LocalSoundEvent {
                        sound_file: "sounds/effects-chirp-click.ogg".to_string(),
                        volume: 0.4,
                        position: None,
                    });
                }
            }
            Interaction::Hovered if has_sources => {
                *bg = BackgroundColor(Color::srgba(0.16, 0.25, 0.32, 0.98));
                *border = BorderColor::all(colors::TRUCKUI_ACCENT3_COLOR);
            }
            _ => {
                *bg = BackgroundColor(Color::srgba(0.11, 0.16, 0.21, 0.95));
                *border = BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.75));
            }
        }
    }
}

fn sync_feed_switcher_captions(
    feed: Res<SelectedCameraFeed>,
    mut q_captions: Query<&mut Text, With<FeedSwitcherCaptionText>>,
) {
    let caption = feed.formatted_caption();
    for mut text in &mut q_captions {
        if text.0 != caption {
            text.0.clone_from(&caption);
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<SelectedCameraFeed>()
        .init_resource::<PendingTruckTabSwitch>()
        .init_resource::<MapSensorHoverHighlight>()
        .add_systems(
            Update,
            (
                refresh_camera_feed_sources,
                handle_feed_switcher_interactions,
                sync_feed_switcher_captions,
            )
                .chain()
                .run_if(in_state(InGameUiState::Truck)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_cam(bits: u64, tmx_floor: i32, room: &str, nv_on: bool) -> CameraFeedEntry {
        CameraFeedEntry {
            entity: Entity::from_bits(bits),
            kind: RemoteFeedKind::Videocam,
            label: String::new(),
            short_name: String::new(),
            position: Position::new_i64(0, 0, i64::from(tmx_floor)),
            floor_z: i64::from(tmx_floor),
            tmx_floor,
            room_name: room.to_string(),
            is_nv_on: nv_on,
            in_truck: false,
            sort_id: bits,
        }
    }

    fn mk_body(
        bits: u64,
        net_id: u64,
        name: &str,
        tmx_floor: i32,
        in_truck: bool,
    ) -> CameraFeedEntry {
        CameraFeedEntry {
            entity: Entity::from_bits(bits),
            kind: RemoteFeedKind::Bodycam,
            label: String::new(),
            short_name: name.to_string(),
            position: Position::new_i64(0, 0, i64::from(tmx_floor)),
            floor_z: i64::from(tmx_floor),
            tmx_floor,
            room_name: "Hallway".to_string(),
            is_nv_on: false,
            in_truck,
            sort_id: net_id,
        }
    }

    #[test]
    fn canonical_sort_puts_cams_highest_floor_first_then_field_teammates_then_van() {
        let mut entries = vec![
            mk_body(30, 5, "Bob", 0, true),
            mk_cam(10, 0, "Kitchen", false),
            mk_body(20, 2, "Alice", 1, false),
            mk_cam(11, 1, "Attic", true),
            mk_cam(12, -1, "Basement", false),
        ];
        sort_and_label_feed_entries(&mut entries);

        let labels: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "CAM 01 — Attic (F1)",
                "CAM 02 — Kitchen (F0)",
                "CAM 03 — Basement (B1)",
                "BODYCAM — Alice (F1)",
                "BODYCAM — Bob (IN VAN)",
            ]
        );
    }

    #[test]
    fn selected_camera_feed_is_entity_sticky_across_reorders_and_wraps() {
        let mut feed = SelectedCameraFeed {
            sources: vec![
                mk_cam(100, 1, "Attic", false),
                mk_cam(200, 0, "Kitchen", true),
            ],
            ..default()
        };
        sort_and_label_feed_entries(&mut feed.sources);
        feed.reconcile();
        assert_eq!(feed.selected_entity, Some(Entity::from_bits(100)));

        // Step to Kitchen (200)
        assert!(feed.step_next());
        assert_eq!(feed.selected_entity, Some(Entity::from_bits(200)));

        // Insert a new higher-floor camera (300); selection MUST stay stuck on 200!
        feed.sources.push(mk_cam(300, 2, "Roof", false));
        sort_and_label_feed_entries(&mut feed.sources);
        feed.reconcile();
        assert_eq!(feed.selected_entity, Some(Entity::from_bits(200)));
        assert_eq!(feed.current().map(|(i, n, _)| (i, n)), Some((3, 3)));

        // Wrap forward -> index 1 (300), wrap backward -> index 3 (200)
        assert!(feed.step_next());
        assert_eq!(feed.selected_entity, Some(Entity::from_bits(300)));
        assert!(feed.step_prev());
        assert_eq!(feed.selected_entity, Some(Entity::from_bits(200)));
    }
}
