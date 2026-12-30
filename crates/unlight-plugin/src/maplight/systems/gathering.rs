use crate::maplight::definitions::GridResources;
use crate::maplight::visibility::compute_visibility;
use crate::metrics::PLAYER_VISIBILITY;
use bevy::prelude::*;
use ndarray::Array3;
use unboard_core::resources::board_topology::BoardCollisionField;
use unboard_core::resources::roomdb::RoomTopology;
use unboard_core::resources::visibility_data::VisibilityData;
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::equipment::{EquipmentPosition, Hand};
use uninteraction_core::interaction::Toggleable;
use unlight_core::components::{FlashlightBounceState, LightEmitter};
use unlight_core::flashlight::{ActiveFlashlights, FlashlightData};
use unlight_core::resources::light_grid::LightGrid;
use unlight_core::types::light_type::LightType;
use unmetrics_core::metrics::SendMetric;
use unplayer_core::components::{MainPlayer, PlayerSpectating};
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;
use unspatial_core::viewpoint::ActiveViewpoint;

/// Resolves `(origin_pos, origin_dir, mutate_room_topology)` for `player_visibility_system`.
/// Strictly disables `room_topology` mutations while watching a remote feed so remote room
/// observation never fires local room-entry / walkie triggers on `MainPlayer`.
pub(crate) fn resolve_visibility_origin<'a>(
    local_pos: &'a Position,
    local_dir: &'a Direction,
    active_vp: Option<&'a ActiveViewpoint>,
) -> (&'a Position, &'a Direction, bool) {
    if let Some(vp) = active_vp.filter(|v| v.is_remote_feed()) {
        (&vp.position, &vp.direction, false)
    } else {
        (local_pos, local_dir, true)
    }
}

pub(crate) fn player_visibility_system(
    mut q_vf: Query<(&Position, &Direction, &mut VisibilityData), With<MainPlayer>>,
    bcf: Res<BoardCollisionField>,
    mut room_topology: ResMut<RoomTopology>,
    lg: Option<Res<LightGrid>>,
    active_vp: Option<Res<ActiveViewpoint>>,
) {
    if bcf.0.dim().0 == 0 || bcf.0.dim().1 == 0 || bcf.0.dim().2 == 0 {
        return;
    }
    let measure = PLAYER_VISIBILITY.clone().time_measure();

    let exposure = lg.map(|x| x.exposure.current).unwrap_or(1.0);
    let vp_ref = active_vp.as_deref();

    for (pos, dir, mut vf) in q_vf.iter_mut() {
        if vf.visibility_field.dim() != bcf.0.dim() {
            vf.visibility_field = Array3::from_elem(bcf.0.dim(), -0.001_f32);
        } else {
            vf.visibility_field.fill(-0.001_f32);
        }
        let (origin_pos, origin_dir, mutate_room_topology) =
            resolve_visibility_origin(pos, dir, vp_ref);
        let rt_opt = if mutate_room_topology {
            Some(&mut *room_topology)
        } else {
            None
        };
        // Calculate visibility
        compute_visibility(
            &mut vf.visibility_field,
            &bcf.0,
            origin_pos,
            rt_opt,
            Some(origin_dir),
            Some(exposure),
            false,
        );
    }
    measure.end_ms();
}

pub(crate) fn gather_flashlights_system(
    mut commands: Commands,
    mut q_deployed: Query<(
        Entity,
        &Position,
        &DeployedGear,
        &LightEmitter,
        &Toggleable,
        Option<&mut FlashlightBounceState>,
    )>,
    qp: Query<(&Position, &Direction, &PlayerGear)>,
    q_spectator: Query<&Position, (With<MainPlayer>, With<PlayerSpectating>)>,
    mut q_flashlight: Query<
        (
            Entity,
            &LightEmitter,
            &Toggleable,
            Option<&mut FlashlightBounceState>,
        ),
        Without<DeployedGear>,
    >,
    grids: GridResources,
    mut active_flashlights: ResMut<ActiveFlashlights>,
) {
    let bf = &grids.bf;
    let bcf = &grids.bcf;
    let board_dim = bcf.0.dim();
    if bf.map_size.0 == 0 {
        return;
    }

    let mut flashlights = vec![];
    const FLASHLIGHT_POWER_FACTOR: f32 = 0.1;

    let raymarch_bounce = |entity: Entity,
                           pos: Position,
                           dir: Direction,
                           power: f32,
                           color: Color,
                           light_type: LightType,
                           bounce_state: Option<Mut<FlashlightBounceState>>,
                           commands: &mut Commands|
     -> FlashlightData {
        let mut flash = FlashlightData::new(pos, dir, power, color, light_type, board_dim);
        compute_visibility(
            &mut flash.vis_field,
            &bcf.0,
            &flash.pos,
            None,
            None,
            None,
            false,
        );

        // Simple raymarch down the barrel of the flashlight beam
        let fdir = flash.dir.normalized();
        let mut raw_wall_dist = 60.0; // max plausible range without wall

        let mut t = 0.0;
        let step = 0.5;
        while t < 60.0 {
            let sample_pos = flash.pos + fdir * t;
            let sample_bpos = sample_pos.to_board_position();
            if let Some(idx) = sample_bpos.ndidx_checked(bf.map_size) {
                let collision = &bcf.0[idx];
                if !collision.see_through {
                    raw_wall_dist = t;
                    break;
                }
            } else {
                raw_wall_dist = t;
                break;
            }
            t += step;
        }

        let smoothed_dist = if let Some(mut state) = bounce_state {
            let prev_dist = state.smoothed_dist;
            let smooth = 0.15;
            let new_dist = prev_dist * (1.0 - smooth) + raw_wall_dist * smooth;
            state.smoothed_dist = new_dist;
            new_dist
        } else {
            commands.entity(entity).insert(FlashlightBounceState {
                smoothed_dist: raw_wall_dist,
            });
            raw_wall_dist
        };

        // E.g. Albedo 0.1 means bounce reflects 10% of light
        flash.set_bounce(smoothed_dist, 0.10);
        flash
    };

    // Deployed gear
    for (entity, pos, deployed_gear, fl, toggle, bounce_state) in q_deployed.iter_mut() {
        if !toggle.is_on {
            continue;
        }
        let power = fl.power;
        let color = fl.color;
        let light_type = fl.light_type;

        if power > 0.0 {
            flashlights.push(raymarch_bounce(
                entity,
                *pos,
                deployed_gear.direction,
                power * FLASHLIGHT_POWER_FACTOR,
                color,
                light_type,
                bounce_state,
                &mut commands,
            ));
        }
    }

    for (pos, direction, gear) in qp.iter() {
        let mut check_gear = |entity: Entity, p: EquipmentPosition| {
            if matches!(p, EquipmentPosition::Backpacked | EquipmentPosition::InVan) {
                return;
            }
            if let Ok((_, fl, toggle, bounce_state)) = q_flashlight.get_mut(entity)
                && toggle.is_on
            {
                flashlights.push(raymarch_bounce(
                    entity,
                    *pos,
                    *direction,
                    fl.power * FLASHLIGHT_POWER_FACTOR,
                    fl.color,
                    fl.light_type,
                    bounce_state,
                    &mut commands,
                ));
            }
        };

        let active = gear.resolved_active_hand();
        if let Some(e) = active {
            check_gear(e, EquipmentPosition::Hand(Hand::Right));
        }
        for e in gear.belt.iter().copied().flatten() {
            if Some(e) != active {
                check_gear(e, EquipmentPosition::Stowed);
            }
        }
    }

    if let Ok(pos) = q_spectator.single() {
        // Fictional flashlight for spectator that always points down
        // Using a slightly tilted direction to avoid degenerate matrix in FlashlightData
        let dir = Direction {
            dx: 0.001,
            dy: 0.0001,
            dz: -0.0001,
        };
        let mut flash = FlashlightData::new(
            *pos,
            dir,
            32.0,
            Color::srgb(1.0, 0.04, 0.001),
            LightType::Red,
            board_dim,
        );
        compute_visibility(
            &mut flash.vis_field,
            &bcf.0,
            &flash.pos,
            None,
            None,
            None,
            false,
        );
        flashlights.push(flash);
    }

    active_flashlights.list = flashlights;
}

pub(crate) fn update_exposure_system(
    qp: Query<(&Position, Has<MainPlayer>)>,
    q_vf: Query<&VisibilityData, With<MainPlayer>>,
    active_flashlights: Res<ActiveFlashlights>,
    mut lg: If<ResMut<LightGrid>>,
    active_vp: Option<Res<ActiveViewpoint>>,
    time: Res<Time>,
) {
    let Ok(vf) = q_vf.single() else {
        return;
    };
    if vf.visibility_field.is_empty() {
        return;
    }

    let pos = if let Some(vp) = active_vp.as_deref().filter(|v| v.is_remote_feed()) {
        &vp.position
    } else if let Some((pos, _)) = qp.iter().find(|x| x.1) {
        pos
    } else {
        return;
    };

    let board_dim = lg.light_field.dim();
    if board_dim.0 == 0
        || board_dim.1 == 0
        || board_dim.2 == 0
        || vf.visibility_field.dim() != board_dim
    {
        return;
    }
    let mut cursor_exp: f32 = 0.0;
    let mut exp_count: f32 = 0.0001;

    // Weight highlights more when calculating exposure (Power Average)
    const HIGHLIGHT_PRIORITY_POWER: f32 = 0.5;
    const CORRECTION_FACTOR: f32 = 0.7;

    let cursor_pos = pos.to_board_position();
    if !cursor_pos.is_valid(board_dim) {
        return;
    }
    for npos in cursor_pos.iter_xy_neighbors(10, board_dim) {
        let Some(idx) = npos.ndidx_checked(board_dim) else {
            continue;
        };
        let lf = &lg.light_field[idx];
        let vis = vf.visibility_field[idx].max(0.00001);

        // Power average to prioritize highlights in the field of view.
        cursor_exp += lf.lux.powf(HIGHLIGHT_PRIORITY_POWER) * vis;
        exp_count += vis;
    }

    cursor_exp = (cursor_exp / exp_count).powf(HIGHLIGHT_PRIORITY_POWER.recip());

    let fl_total_power: f32 = active_flashlights
        .list
        .iter()
        .map(|x| {
            let mut power = x.power;
            power *= match x.light_type {
                LightType::Visible => 1.0,
                LightType::Red => 0.0,
                LightType::InfraRedNV => 2.5,
                LightType::UltraViolet => 0.5,
            };
            power / (pos.distance2(&x.pos) + 1.0)
        })
        .sum();
    cursor_exp += fl_total_power.sqrt();

    // FIR Filter with Hann Window (240 frames).
    // Remote CCTV feeds get slower auto-exposure adaptation (~0.35x) and slightly compressed
    // dynamic range so watching from the van feels like a cheaper camera sensor.
    let is_remote = active_vp
        .as_deref()
        .is_some_and(ActiveViewpoint::is_remote_feed);
    let sample_exp = if is_remote {
        let compressed = (cursor_exp * CORRECTION_FACTOR).max(0.0).powf(0.85);
        compressed.clamp(0.18, 2.2)
    } else {
        cursor_exp * CORRECTION_FACTOR
    };
    let adapt_dt = if is_remote {
        time.delta_secs() * 0.35
    } else {
        time.delta_secs()
    };
    lg.exposure.add_sample(sample_exp);
    lg.exposure.update(adapt_dt);
}

#[cfg(test)]
mod tests {
    use super::*;
    use unspatial_core::viewpoint::{RemoteFeedKind, ViewMode};

    #[test]
    fn remote_feed_disables_room_topology_mutation_guard() {
        let local_pos = Position::new_i64(2, 3, 0);
        let local_dir = Direction {
            dx: 1.0,
            dy: 0.0,
            dz: 0.0,
        };

        // Without ActiveViewpoint or in LocalPlayer mode: mutates local room_topology.
        let (p, d, mutate) = resolve_visibility_origin(&local_pos, &local_dir, None);
        assert_eq!(*p, local_pos);
        assert_eq!(*d, local_dir);
        assert!(mutate);

        let mut vp = ActiveViewpoint::default();
        let (_, _, mutate_local) = resolve_visibility_origin(&local_pos, &local_dir, Some(&vp));
        assert!(mutate_local);

        // In RemoteFeed mode: uses remote pose AND forbids room_topology mutation!
        let cam_pos = Position::new_i64(14, 18, 1);
        let cam_dir = Direction {
            dx: 0.0,
            dy: -1.0,
            dz: 0.0,
        };
        let cam_ent = Entity::from_bits(77);
        vp.set_target(
            ViewMode::RemoteFeed {
                entity: cam_ent,
                kind: RemoteFeedKind::Videocam,
            },
            Some(cam_ent),
            cam_pos,
            cam_dir,
        );
        let (rp, rd, mutate_remote) = resolve_visibility_origin(&local_pos, &local_dir, Some(&vp));
        assert_eq!(*rp, cam_pos);
        assert_eq!(*rd, cam_dir);
        assert!(!mutate_remote);
    }
}
