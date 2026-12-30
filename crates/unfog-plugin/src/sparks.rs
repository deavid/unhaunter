use crate::plugin::FogAssets;
use crate::systems::compute_localized_agitation;
use bevy::prelude::*;
use ndarray::Array3;
use rand::prelude::*;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unbehavior_core::behavior::Behavior;
use unboard_core::components::mapcolor::MapColor;
use unboard_core::entity::GameSprite;
use unboard_core::resources::visibility_data::VisibilityData;
use uncommon_app_core::random_seed;
use unfog_core::components::{MiasmaSource, MiasmaSprite};
use unfog_core::miasma::MiasmaGrid;
use unplayer_core::components::MainPlayer;
use unrender_std::components::sprite_layer::SpriteLayer;
use unrender_std::components::visuals::Emissive;
use unsoundfield_core::resources::SoundGrid;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::perspective::to_screen_coord;
use unspatial_core::position::Position;
use unthermal_core::resources::ThermalGrid;

const SPARK_SPRITE_PIXELS: f32 = 8.0;
const SPARK_MIN_VISIBILITY: f32 = 0.01;
const SPARK_BUCKET_WINDOW_SECS: f32 = 0.15;
const SPARK_PLAY_COOLDOWN_SECS: f32 = 0.14;
const FIXTURE_ANCHOR_RADIUS_SQ: f32 = 7.0 * 7.0;
const GRADIENT_FALLBACK_RADIUS: i64 = 7;
pub(crate) const SPARK_MIN_AGITATION: f32 = 0.55;
pub(crate) const SPARK_MIN_CHARGE: f32 = 0.15;

pub(crate) fn compute_spark_charge(pressure: f32, agitation: f32) -> f32 {
    (pressure.max(0.0) / 2500.0).clamp(0.0, 2.0) * agitation.clamp(0.0, 1.0)
}

pub(crate) fn should_spawn_sparks(pressure: f32, agitation: f32) -> bool {
    agitation >= SPARK_MIN_AGITATION
        && compute_spark_charge(pressure, agitation) >= SPARK_MIN_CHARGE
}

#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component)]
pub(crate) struct StaticSpark {
    pub(crate) lifetime: f32,
    pub(crate) max_lifetime: f32,
    pub(crate) base_thickness: f32,
    pub(crate) len_scale: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SparkAudioTier {
    Tick,
    Snap,
    Crackle,
    Arc,
}

impl SparkAudioTier {
    pub(crate) fn sound_file(self) -> &'static str {
        match self {
            Self::Tick => "third_party_cc0/sounds/spark_tick.ogg",
            Self::Snap => "third_party_cc0/sounds/spark_snap.ogg",
            Self::Crackle => "third_party_cc0/sounds/spark_crackle.ogg",
            Self::Arc => "third_party_cc0/sounds/spark_arc.ogg",
        }
    }

    pub(crate) fn base_volume(self) -> f32 {
        match self {
            Self::Tick => 0.24,
            Self::Snap => 0.34,
            Self::Crackle => 0.48,
            Self::Arc => 0.58,
        }
    }
}

pub(crate) fn select_spark_tier(count: u32) -> SparkAudioTier {
    match count {
        0 | 1 => SparkAudioTier::Tick,
        2..=4 => SparkAudioTier::Snap,
        5..=10 => SparkAudioTier::Crackle,
        _ => SparkAudioTier::Arc,
    }
}

#[derive(Resource, Debug, Clone, Default)]
pub(crate) struct SparkAudioAggregator {
    pub(crate) bucket_elapsed: f32,
    pub(crate) cooldown_remaining: f32,
    pub(crate) energy_count: u32,
    pub(crate) weighted_pos_sum: Vec3,
    pub(crate) emitted_plays: u32,
}

impl SparkAudioAggregator {
    pub(crate) fn record_spark(&mut self, pos: Position, segments: u32) {
        if segments == 0 {
            return;
        }
        self.energy_count = self.energy_count.saturating_add(segments);
        self.weighted_pos_sum += Vec3::new(pos.x, pos.y, pos.z) * (segments as f32);
    }

    pub(crate) fn tick_and_flush(&mut self, dt: f32) -> Option<(SparkAudioTier, Position)> {
        let dt = dt.max(0.0);
        self.cooldown_remaining = (self.cooldown_remaining - dt).max(0.0);
        if self.energy_count > 0 {
            self.bucket_elapsed += dt;
        }
        if self.energy_count > 0
            && self.bucket_elapsed >= SPARK_BUCKET_WINDOW_SECS
            && self.cooldown_remaining <= 0.0
        {
            let avg = self.weighted_pos_sum / (self.energy_count as f32);
            let centroid = Position {
                x: avg.x,
                y: avg.y,
                z: avg.z,
                visual_priority: 0.0,
            };
            let tier = select_spark_tier(self.energy_count);
            self.energy_count = 0;
            self.bucket_elapsed = 0.0;
            self.weighted_pos_sum = Vec3::ZERO;
            self.cooldown_remaining = SPARK_PLAY_COOLDOWN_SECS;
            self.emitted_plays = self.emitted_plays.saturating_add(1);
            return Some((tier, centroid));
        }
        None
    }
}

pub(crate) fn compute_spark_z(player_floor_z: i64, rand_unit: f32) -> f32 {
    player_floor_z as f32 + 0.05 + rand_unit.clamp(0.0, 1.0) * 0.35
}

fn sample_visibility(vf: &Array3<f32>, pos: Position) -> f32 {
    pos.to_board_position()
        .ndidx_checked(vf.dim())
        .and_then(|idx| vf.get(idx).copied())
        .unwrap_or(0.0)
}

fn is_spark_fixture(behavior: &Behavior) -> bool {
    behavior.p.is_electrical
        || behavior.p.is_appliance
        || behavior.p.is_switch
        || behavior.p.is_breaker
}

fn pick_charged_gradient_anchor<R: Rng + ?Sized>(
    pressure_field: &Array3<f32>,
    visibility_field: &Array3<f32>,
    player_bpos: &BoardPosition,
    rng: &mut R,
) -> Option<(Position, f32)> {
    let p_dim = pressure_field.dim();
    let v_dim = visibility_field.dim();
    if p_dim.0 == 0 || p_dim.1 == 0 || player_bpos.z < 0 || (player_bpos.z as usize) >= p_dim.2 {
        return None;
    }
    let z = player_bpos.z as usize;
    if z >= v_dim.2 {
        return None;
    }

    let sample_pressure = |x: i64, y: i64| -> Option<f32> {
        let bpos = BoardPosition {
            x,
            y,
            z: player_bpos.z,
        };
        bpos.ndidx_checked(p_dim)
            .and_then(|idx| pressure_field.get(idx).copied())
    };

    let mut candidates: Vec<(f32, f32, Position)> = Vec::new();
    let mut max_pressure = 0.0_f32;
    for dy in -GRADIENT_FALLBACK_RADIUS..=GRADIENT_FALLBACK_RADIUS {
        for dx in -GRADIENT_FALLBACK_RADIUS..=GRADIENT_FALLBACK_RADIUS {
            let x = player_bpos.x + dx;
            let y = player_bpos.y + dy;
            let bpos = BoardPosition {
                x,
                y,
                z: player_bpos.z,
            };
            let Some(p_idx) = bpos.ndidx_checked(p_dim) else {
                continue;
            };
            let Some(v_idx) = bpos.ndidx_checked(v_dim) else {
                continue;
            };
            if visibility_field[v_idx] <= SPARK_MIN_VISIBILITY {
                continue;
            }
            let center = pressure_field[p_idx];
            if center < 20.0 {
                continue;
            }
            if center > max_pressure {
                max_pressure = center;
            }
            let left = sample_pressure(x - 1, y).unwrap_or(center);
            let right = sample_pressure(x + 1, y).unwrap_or(center);
            let down = sample_pressure(x, y - 1).unwrap_or(center);
            let up = sample_pressure(x, y + 1).unwrap_or(center);
            let gx = right - left;
            let gy = up - down;
            let weight = (gx * gx + gy * gy).sqrt() + center * 0.35;
            if weight > 1.0 {
                candidates.push((weight, center, bpos.to_position()));
            }
        }
    }

    if candidates.is_empty() {
        return None;
    }

    // Keep top charged/high-gradient visible tiles and pick randomly weighted across them
    // so sparks crackle organically across the visible room instead of pinning to one tile.
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    let pool_len = candidates.len().min(24);
    let pool = &candidates[..pool_len];
    let total_weight: f32 = pool.iter().map(|(w, _, _)| *w).sum();
    let mut pick = rng.random_range(0.0..total_weight.max(1e-3));
    for &(w, _, pos) in pool {
        pick -= w;
        if pick <= 0.0 {
            return Some((pos, max_pressure));
        }
    }
    pool.first().map(|&(_, _, pos)| (pos, max_pressure))
}

fn pick_spark_anchor<R: Rng + ?Sized>(
    player_pos: Position,
    player_bpos: &BoardPosition,
    pressure_field: &Array3<f32>,
    visibility_field: &Array3<f32>,
    fixtures: impl Iterator<Item = (Position, bool)>,
    rng: &mut R,
) -> Option<Position> {
    let mut nearby_fixtures: Vec<Position> = Vec::new();
    for (pos, is_electrical_fixture) in fixtures {
        if !is_electrical_fixture || (pos.z - player_pos.z).abs() >= 0.5 {
            continue;
        }
        let dx = pos.x - player_pos.x;
        let dy = pos.y - player_pos.y;
        if dx * dx + dy * dy > FIXTURE_ANCHOR_RADIUS_SQ {
            continue;
        }
        if sample_visibility(visibility_field, pos) <= SPARK_MIN_VISIBILITY {
            continue;
        }
        nearby_fixtures.push(pos);
    }

    let use_fixture = !nearby_fixtures.is_empty() && rng.random_bool(0.55);
    let base_anchor = if use_fixture {
        let chosen = nearby_fixtures[rng.random_range(0..nearby_fixtures.len())];
        let jittered = Position {
            x: chosen.x + rng.random_range(-0.35_f32..=0.35),
            y: chosen.y + rng.random_range(-0.35_f32..=0.35),
            z: chosen.z,
            visual_priority: 0.0,
        };
        if sample_visibility(visibility_field, jittered) > SPARK_MIN_VISIBILITY {
            jittered
        } else {
            chosen
        }
    } else if let Some((grad_tile, _)) =
        pick_charged_gradient_anchor(pressure_field, visibility_field, player_bpos, rng)
    {
        let jittered = Position {
            x: grad_tile.x + rng.random_range(-0.4_f32..=0.4),
            y: grad_tile.y + rng.random_range(-0.4_f32..=0.4),
            z: grad_tile.z,
            visual_priority: 0.0,
        };
        if sample_visibility(visibility_field, jittered) > SPARK_MIN_VISIBILITY {
            jittered
        } else {
            grad_tile
        }
    } else if !nearby_fixtures.is_empty() {
        nearby_fixtures[rng.random_range(0..nearby_fixtures.len())]
    } else {
        return None;
    };

    Some(Position {
        x: base_anchor.x,
        y: base_anchor.y,
        z: compute_spark_z(player_bpos.z, rng.random()),
        visual_priority: 0.0,
    })
}

fn spawn_arc_segment(
    commands: &mut Commands,
    spark_image: &Handle<Image>,
    visibility_field: &Array3<f32>,
    p0: Position,
    p1: Position,
    thickness_scale: f32,
    lifetime: f32,
) -> Option<Position> {
    let midpoint = Position {
        x: (p0.x + p1.x) * 0.5,
        y: (p0.y + p1.y) * 0.5,
        z: p0.z,
        visual_priority: 0.0,
    };
    if sample_visibility(visibility_field, midpoint) <= SPARK_MIN_VISIBILITY {
        return None;
    }

    let d = (to_screen_coord(p1) - to_screen_coord(p0)).truncate();
    let angle = d.y.atan2(d.x);
    let len_scale = (d.length() / SPARK_SPRITE_PIXELS).max(0.35);
    let white_hot = Color::linear_rgba(1.0, 1.0, 1.0, 1.0);

    commands
        .spawn(Sprite {
            image: spark_image.clone(),
            color: white_hot,
            ..default()
        })
        .insert(midpoint)
        .insert(Transform {
            rotation: Quat::from_rotation_z(angle),
            scale: Vec3::new(len_scale, thickness_scale, 1.0),
            ..default()
        })
        .insert(SpriteLayer(0.2))
        .insert(GameSprite)
        .insert(MapColor { color: white_hot })
        .insert(Emissive {
            color: white_hot,
            intensity: 8.0,
            ..default()
        })
        .insert(StaticSpark {
            lifetime,
            max_lifetime: lifetime,
            base_thickness: thickness_scale,
            len_scale,
        });

    Some(midpoint)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_static_sparks(
    mut commands: Commands,
    time: Res<Time>,
    miasma: If<Res<MiasmaGrid>>,
    q_player: Query<(&Position, &VisibilityData), With<MainPlayer>>,
    q_sources: Query<(&Position, &MiasmaSource)>,
    q_fixtures: Query<(&Position, &Behavior), Without<MiasmaSprite>>,
    sound_grid: Option<Res<SoundGrid>>,
    thermal_grid: Option<Res<ThermalGrid>>,
    fog_assets: Res<FogAssets>,
    mut aggregator: ResMut<SparkAudioAggregator>,
    mut audio: LocalAudioEmitter,
) {
    let dt = time.delta_secs();
    let mut rng = random_seed::rng();

    if let Ok((player_pos, vf)) = q_player.single() {
        let player_bpos = player_pos.to_board_position();
        if let Some(idx) = player_bpos.ndidx_checked(miasma.pressure_field.dim()) {
            let player_pressure = miasma.pressure_field[idx];
            let localized_agitation = compute_localized_agitation(
                *player_pos,
                &player_bpos,
                q_sources.iter(),
                sound_grid.as_deref(),
                thermal_grid.as_deref(),
            );
            let max_source_agitation = q_sources
                .iter()
                .filter(|(p, _)| (p.z - player_pos.z).abs() < 0.5)
                .map(|(_, s)| s.agitation)
                .fold(0.0_f32, f32::max);
            let effective_agitation = localized_agitation.max(max_source_agitation * 0.75);
            let visible_peak_pressure = if effective_agitation >= SPARK_MIN_AGITATION {
                pick_charged_gradient_anchor(
                    &miasma.pressure_field,
                    &vf.visibility_field,
                    &player_bpos,
                    &mut rng,
                )
                .map(|(_, peak)| peak)
                .unwrap_or(0.0)
            } else {
                0.0
            };
            let pressure = player_pressure.max(visible_peak_pressure);
            let charge = compute_spark_charge(pressure, effective_agitation);
            let spawn_prob = (1.0 - (-dt * 3.0).exp()).clamp(0.0, 1.0);

            if should_spawn_sparks(pressure, effective_agitation)
                && rng.random::<f32>() < spawn_prob
            {
                let arc_count = if charge >= 0.45 {
                    rng.random_range(1..=3)
                } else {
                    rng.random_range(1..=2)
                };
                for _ in 0..arc_count {
                    let Some(anchor) = pick_spark_anchor(
                        *player_pos,
                        &player_bpos,
                        &miasma.pressure_field,
                        &vf.visibility_field,
                        q_fixtures.iter().map(|(p, b)| (*p, is_spark_fixture(b))),
                        &mut rng,
                    ) else {
                        continue;
                    };

                    let seg_count = rng.random_range(2..=4);
                    let mut cur = anchor;
                    let mut dir_angle = rng.random_range(0.0..std::f32::consts::TAU);
                    let arc_lifetime = rng.random_range(0.08_f32..=0.16);
                    let mut forked = false;

                    for seg_idx in 0..seg_count {
                        let kink_sign = if seg_idx % 2 == 0 { 1.0 } else { -1.0 };
                        let kink_delta = kink_sign * rng.random_range(0.44_f32..=0.96);
                        dir_angle += kink_delta;

                        let step_len = rng.random_range(0.28_f32..=0.55);
                        let next = Position {
                            x: cur.x + dir_angle.cos() * step_len,
                            y: cur.y + dir_angle.sin() * step_len,
                            z: cur.z,
                            visual_priority: 0.0,
                        };
                        let thickness = rng.random_range(0.22_f32..=0.38);

                        let Some(mid) = spawn_arc_segment(
                            &mut commands,
                            &fog_assets.spark,
                            &vf.visibility_field,
                            cur,
                            next,
                            thickness,
                            arc_lifetime,
                        ) else {
                            break;
                        };
                        aggregator.record_spark(mid, 1);

                        if !forked
                            && seg_idx + 1 < seg_count
                            && (charge >= 0.35 || rng.random_bool(0.35))
                        {
                            forked = true;
                            let fork_angle =
                                dir_angle - kink_sign * rng.random_range(0.55_f32..=1.05);
                            let fork_len = rng.random_range(0.22_f32..=0.45);
                            let fork_end = Position {
                                x: next.x + fork_angle.cos() * fork_len,
                                y: next.y + fork_angle.sin() * fork_len,
                                z: next.z,
                                visual_priority: 0.0,
                            };
                            let fork_thickness = rng.random_range(0.14_f32..=0.24);
                            if let Some(fork_mid) = spawn_arc_segment(
                                &mut commands,
                                &fog_assets.spark,
                                &vf.visibility_field,
                                next,
                                fork_end,
                                fork_thickness,
                                arc_lifetime * 0.9,
                            ) {
                                aggregator.record_spark(fork_mid, 1);
                            }
                        }

                        cur = next;
                    }
                }
            }
        }
    }

    if let Some((tier, centroid)) = aggregator.tick_and_flush(dt) {
        let vol = tier.base_volume() * rng.random_range(0.92_f32..=1.05);
        debug!(
            "SPARK_AUDIO_BUCKET tier={:?} file={} vol={:.2} pos=({:.1},{:.1},{:.1})",
            tier,
            tier.sound_file(),
            vol,
            centroid.x,
            centroid.y,
            centroid.z,
        );
        audio.play_audio(tier.sound_file().to_string(), vol, &centroid);
    }
}

pub(crate) fn update_static_sparks(
    mut commands: Commands,
    time: Res<Time>,
    q_vf: Query<&VisibilityData, With<MainPlayer>>,
    mut query: Query<(
        Entity,
        &Position,
        &mut StaticSpark,
        &mut Sprite,
        &mut MapColor,
        &mut Emissive,
        &mut Transform,
        &mut Visibility,
    )>,
) {
    let dt = time.delta_secs();
    let elapsed = time.elapsed_secs();
    let vf = q_vf.single().ok();
    let cyan_blue = Vec3::new(0.45, 0.72, 1.0);
    let blue_violet = Vec3::new(0.55, 0.35, 1.0);

    for (
        entity,
        pos,
        mut spark,
        mut sprite,
        mut map_color,
        mut emissive,
        mut transform,
        mut visibility,
    ) in query.iter_mut()
    {
        spark.lifetime -= dt;
        if spark.lifetime <= 0.0 {
            commands.entity(entity).despawn();
            continue;
        }
        let los_vis = vf
            .map(|vf| sample_visibility(&vf.visibility_field, *pos))
            .unwrap_or(0.0);
        if los_vis <= SPARK_MIN_VISIBILITY {
            *visibility = Visibility::Hidden;
            sprite.color.set_alpha(0.0);
            map_color.color.set_alpha(0.0);
            emissive.intensity = 0.0;
            continue;
        }
        *visibility = Visibility::Inherited;

        let progress = (1.0 - spark.lifetime / spark.max_lifetime.max(1e-4)).clamp(0.0, 1.0);
        let vis_alpha = los_vis.clamp(0.0, 1.0);

        let (rgb, intensity, alpha, thickness_mul) = if progress < 0.25 {
            let flicker = (elapsed * 90.0 + pos.x * 13.0 + pos.y * 7.0).sin() * 1.2;
            (Vec3::ONE, 8.0 + flicker, vis_alpha, 1.0)
        } else {
            let cool_t = ((progress - 0.25) / 0.75).clamp(0.0, 1.0);
            let rgb = cyan_blue.lerp(blue_violet, cool_t);
            let intensity = 6.0 - 5.5 * cool_t;
            let alpha = (1.0 - cool_t).powf(0.85) * vis_alpha;
            let thickness_mul = 1.0 - 0.65 * cool_t;
            (rgb, intensity, alpha, thickness_mul)
        };

        let color = Color::linear_rgba(rgb.x, rgb.y, rgb.z, alpha);
        sprite.color = color;
        map_color.color = color;
        emissive.color = Color::linear_rgba(rgb.x, rgb.y, rgb.z, 1.0);
        emissive.intensity = intensity;
        transform.scale.x = spark.len_scale;
        transform.scale.y = spark.base_thickness * thickness_mul;
    }
}

pub(crate) fn cleanup_static_sparks(
    mut commands: Commands,
    q_sparks: Query<Entity, With<StaticSpark>>,
    mut aggregator: ResMut<SparkAudioAggregator>,
) {
    for entity in q_sparks.iter() {
        commands.entity(entity).despawn();
    }
    *aggregator = SparkAudioAggregator::default();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_spark_z_stays_strictly_below_floor_rounding_threshold() {
        for floor_z in -1_i64..=3 {
            for step in 0..=20 {
                let rand_unit = step as f32 / 20.0;
                let z = compute_spark_z(floor_z, rand_unit);
                assert!(z >= floor_z as f32 + 0.05);
                assert!(z < floor_z as f32 + 0.45);
                assert_eq!(z.round() as i64, floor_z);
            }
        }
    }

    #[test]
    fn spark_audio_aggregator_rate_limits_to_at_most_7_per_second() {
        let mut agg = SparkAudioAggregator::default();
        let pos = Position {
            x: 5.0,
            y: 6.0,
            z: 0.2,
            visual_priority: 0.0,
        };
        let dt = 1.0 / 60.0;
        let mut tiers = Vec::new();

        for _ in 0..60 {
            agg.record_spark(pos, 20);
            if let Some((tier, centroid)) = agg.tick_and_flush(dt) {
                assert!((centroid.x - pos.x).abs() < 1e-4);
                assert!((centroid.y - pos.y).abs() < 1e-4);
                assert!((centroid.z - pos.z).abs() < 1e-4);
                tiers.push(tier);
            }
        }

        assert!(
            agg.emitted_plays <= 7 && agg.emitted_plays >= 5,
            "expected 5..=7 plays/sec, got {}",
            agg.emitted_plays
        );
        assert!(tiers.iter().all(|&t| t == SparkAudioTier::Arc));
    }

    #[test]
    fn spark_threshold_blocks_calm_and_triggers_high_agitation() {
        for pressure in [1000.0_f32, 3000.0, 5000.0] {
            assert!(
                !should_spawn_sparks(pressure, 0.2),
                "calm miasma at pressure {pressure} should never spark"
            );
        }
        assert!(!should_spawn_sparks(3000.0, 0.50));
        assert!(!should_spawn_sparks(100.0, 0.85));
        assert!(should_spawn_sparks(600.0, 0.75));
        assert!(should_spawn_sparks(600.0, 0.85));
    }
}
