use bevy::prelude::*;
use bevy_platform::collections::HashMap;
use ndarray::Array3;
use std::cell::RefCell;
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::roomdb::RoomTopology;
use unboard_core::resources::visibility_data::VisibilityData;
use unboard_core::resources::weather_exposure::TileWeatherExposure;
use undifficulty_core::difficulty::Difficulty;
use unlight_core::components::LightSensitive;
use unlight_core::flashlight::FlashlightData;
use unlight_core::resources::exhale_light::{ExhaleLightPulse, pulse_intensity};
use unlight_core::resources::light_grid::LightGrid;
use unlight_core::spectral::{SpectralInfluence, SpectralInfluenceType};
use unlight_core::types::light::{LightData, LightFieldData};
use unlight_core::types::light_type::LightType;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;

use crate::tonemapping::{self, TonemappingParams};

pub(crate) fn calculate_tutorial_light_factor(difficulty: &Difficulty) -> f32 {
    match difficulty {
        Difficulty::TutorialChapter1 => 1.0,
        Difficulty::TutorialChapter2 => 0.8,
        Difficulty::TutorialChapter3 => 0.6,
        Difficulty::TutorialChapter4 => 0.4,
        Difficulty::TutorialChapter5 => 0.2,
        _ => 0.0,
    }
}

fn evaluate_beam(
    rpos_raw: Position,
    lpos_unrot: Position,
    unrot_axes: [Direction; 3],
    dir_dist: f32,
    power_f: f32,
    beam_focus: f32,
) -> (f32, f32) {
    let mut rpos = Position {
        x: rpos_raw.x * unrot_axes[0].dx
            + rpos_raw.y * unrot_axes[1].dx
            + rpos_raw.z * unrot_axes[2].dx,
        y: rpos_raw.x * unrot_axes[0].dy
            + rpos_raw.y * unrot_axes[1].dy
            + rpos_raw.z * unrot_axes[2].dy,
        z: rpos_raw.x * unrot_axes[0].dz
            + rpos_raw.y * unrot_axes[1].dz
            + rpos_raw.z * unrot_axes[2].dz,
        visual_priority: rpos_raw.visual_priority,
    };

    rpos.x -= lpos_unrot.x;
    rpos.y -= lpos_unrot.y;

    const MIN_SPREAD: f32 = 2.5;

    let mut spot_rpos = rpos;
    let spot_dist = lpos_unrot.distance(&Position::new_i64(0, 0, 0));
    spot_rpos.y *= spot_dist / 40.0;
    spot_rpos.y = spot_rpos.y.abs().powf(1.4);

    if spot_rpos.x >= 0.0 {
        spot_rpos.x = fastapprox::faster::pow(spot_rpos.x, 1.0 / beam_focus.clamp(1.0, 1.3));
        spot_rpos.y /= spot_rpos.x * (beam_focus - 1.0).clamp(0.0, 10.0) / 30.0 + MIN_SPREAD;
    } else {
        spot_rpos.x =
            -fastapprox::faster::pow(-spot_rpos.x, (beam_focus / 5.0 + 1.0).clamp(1.0, 4.0));
        spot_rpos.y *= -spot_rpos.x * (beam_focus - 1.0).clamp(0.0, 10.0) / 30.0 + 1.0;
        spot_rpos.y /= MIN_SPREAD;
    }

    let emitter_pos = Position {
        x: 0.0,
        y: 0.0,
        z: lpos_unrot.z,
        visual_priority: 0.0,
    };

    let dist =
        (emitter_pos.distance(&spot_rpos) + 0.5).powf((dir_dist / 200.0).clamp(0.5, 1.0).recip());
    let spot_fl = power_f / (dist + 0.5);

    let beam_len = dir_dist / 30.0;
    let x_player_rel = rpos.x + beam_len;
    let mut cone_fl = 0.0;
    if x_player_rel > 0.0 && rpos.x < 0.0 {
        let progress = (x_player_rel / beam_len).clamp(0.0, 1.0);
        let range_factor = ((dir_dist - 150.0) / 250.0).clamp(0.0, 1.0);
        let angle_multiplier = 1.0 - (range_factor * 0.6);
        let cone_width = (progress * 15.0 + 5.0) * angle_multiplier;

        let dz = rpos.z - lpos_unrot.z;
        let lateral_dist = (rpos.y * rpos.y + dz * dz).sqrt();
        let angular_falloff = (1.0 - (lateral_dist / cone_width)).clamp(0.0, 1.0).powi(2);
        let intensity_mod = progress.powi(2) * (1.0 - progress) * 6.75;
        cone_fl = power_f * 0.20 * intensity_mod * angular_falloff;
    }

    (spot_fl, cone_fl)
}

pub struct LightingSampler<'a> {
    pub(crate) flashlights: &'a [FlashlightData],
    pub(crate) bf: &'a BoardTopology,
    pub(crate) lf: &'a Array3<LightFieldData>,
    pub(crate) vf: &'a VisibilityData,
    pub(crate) exposure: f32,
    pub(crate) tutorial_light_factor: f32,
    pub(crate) sky_ambient_factor: f32,
    pub(crate) lightning_flash_lux: f32,
    pub(crate) lightning_strike_dir: Vec2,
    pub(crate) room_topology: Option<&'a RoomTopology>,
    pub(crate) exposure_grid: Option<&'a TileWeatherExposure>,
    pub(crate) exhale_env: f32,
    pub(crate) exhale_pulses: &'a [ExhaleLightPulse],
    pub(crate) cache_tiles:
        RefCell<HashMap<BoardPosition, ((f32, f32, f32), (f32, f32, f32), LightData)>>,
    pub(crate) cache_corners: RefCell<HashMap<BoardPosition, (f32, f32, Color, LightData)>>,
    pub(crate) tonemap: TonemappingParams,
}

pub(crate) struct SpectralParams {
    pub(crate) att_charge: f32,
    pub(crate) rep_charge: f32,
    pub(crate) uv_charge: f32,
    pub(crate) red_charge: f32,
    pub(crate) ir_charge: f32,
}

impl From<Option<&SpectralInfluence>> for SpectralParams {
    fn from(si: Option<&SpectralInfluence>) -> Self {
        si.map(|x| {
            let (att, rep) = if x.has_visual_charge() {
                match x.influence_type {
                    SpectralInfluenceType::Attractive => (x.charge_value.abs().sqrt() + 0.01, 0.0),
                    SpectralInfluenceType::Repulsive => (0.0, x.charge_value.abs().sqrt() + 0.01),
                }
            } else {
                (0.0, 0.0)
            };
            Self {
                att_charge: att,
                rep_charge: rep,
                uv_charge: x.uv_charge,
                red_charge: x.red_charge,
                ir_charge: x.ir_charge,
            }
        })
        .unwrap_or(Self {
            att_charge: 0.0,
            rep_charge: 0.0,
            uv_charge: 0.0,
            red_charge: 0.0,
            ir_charge: 0.0,
        })
    }
}

impl<'a> LightingSampler<'a> {
    pub fn new(
        flashlights: &'a [FlashlightData],
        bf: &'a BoardTopology,
        lg: &'a LightGrid,
        vf: &'a VisibilityData,
        difficulty: &Difficulty,
    ) -> Self {
        let tutorial_light_factor = calculate_tutorial_light_factor(difficulty);
        let tonemap = TonemappingParams::new(
            tutorial_light_factor,
            tonemapping::DARK_COLOR2,
            tonemapping::BRIGHTNESS,
            lg.exposure.current,
        );
        Self {
            flashlights,
            bf,
            lf: &lg.light_field,
            vf,
            exposure: lg.exposure.current,
            tutorial_light_factor,
            sky_ambient_factor: lg.sky_ambient_factor.clamp(0.5, 1.5),
            lightning_flash_lux: lg.lightning_flash_lux.max(0.0),
            lightning_strike_dir: lg.lightning_strike_dir.normalize_or_zero(),
            room_topology: None,
            exposure_grid: None,
            exhale_env: 0.0,
            exhale_pulses: &[],
            cache_tiles: RefCell::new(HashMap::new()),
            cache_corners: RefCell::new(HashMap::new()),
            tonemap,
        }
    }

    pub fn with_weather(
        mut self,
        room_topology: Option<&'a RoomTopology>,
        exposure_grid: Option<&'a TileWeatherExposure>,
    ) -> Self {
        self.room_topology = room_topology;
        self.exposure_grid = exposure_grid;
        self
    }

    pub fn with_exhale(mut self, env: f32, pulses: &'a [ExhaleLightPulse]) -> Self {
        self.exhale_env = env.clamp(0.0, 1.0);
        self.exhale_pulses = pulses;
        self
    }

    /// Evaluates world-space lightning illumination at `bpos`:
    /// - Exterior tiles (`!room_tiles`): full cool storm-sky flash.
    /// - Indoor tiles within `3.5` tiles of an `exterior_windows` entry on the same floor:
    ///   directional window-spill weighted toward windows facing `lightning_strike_dir`.
    /// - Windowless deep interior hallways & basements: exact `0.0`.
    fn sample_lightning_lux(&self, bpos: &BoardPosition) -> f32 {
        if self.lightning_flash_lux <= 0.001 {
            return 0.0;
        }
        let is_interior = self
            .room_topology
            .is_some_and(|rt| rt.room_tiles.contains_key(bpos));
        if !is_interior {
            return self.lightning_flash_lux * 3.0;
        }
        let Some(exposure) = self.exposure_grid else {
            return 0.0;
        };
        let mut max_spill = 0.0_f32;
        for (wpos, win_normal) in &exposure.exterior_windows {
            if wpos.z != bpos.z {
                continue;
            }
            let dx = (bpos.x - wpos.x) as f32;
            let dy = (bpos.y - wpos.y) as f32;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > 3.5 {
                continue;
            }
            let prox = (1.0 - dist / 3.5).clamp(0.0, 1.0);
            let facing = if self.lightning_strike_dir.length_squared() > 0.01 {
                0.35 + 0.65 * win_normal.dot(self.lightning_strike_dir).clamp(0.0, 1.0)
            } else {
                0.75
            };
            max_spill = max_spill.max(prox * prox * facing * 0.85);
        }
        self.lightning_flash_lux * 2.4 * max_spill
    }

    fn effective_exposure(&self) -> f32 {
        // Exposure is the divisor in `r = lux / exposure`, so lowering effective_exposure
        // by `1 / (1 + 0.45 * exhale_env)` lifts brightness up to +45% without whiteout.
        (self.exposure / (1.0 + 0.45 * self.exhale_env)).max(0.03)
    }

    pub(crate) fn apply_spectral_modulation(
        &self,
        r: &mut f32,
        g: &mut f32,
        b: &mut f32,
        ld: &LightData,
        sp: &SpectralParams,
    ) -> f32 {
        let rgbl = (*r + *g + *b) / 3.0 + 1.0;

        // Combine instant light with persistent charge
        let u = ld.ultraviolet.max(sp.uv_charge);
        let i = ld.infrared.max(sp.ir_charge);
        let rd = ld.red.max(sp.red_charge);

        *g += u * sp.att_charge * 2.5 * rgbl;
        *b += i * (sp.att_charge + sp.rep_charge) * 2.5 * rgbl;
        *b += rd * sp.rep_charge * 0.01 * rgbl;
        *r /= 1.0 + rd * sp.rep_charge * 50.0 * rgbl + u * sp.att_charge * 12.0 * rgbl;
        *g /= 1.0 + rd * sp.rep_charge * 10.0 * rgbl;
        *b /= 1.0
            + i * (sp.att_charge + sp.rep_charge) * 10.0 * rgbl
            + u * sp.att_charge * 12.0 * rgbl;
        (*r + *g + *b) / 3.0
    }

    /// Returns ((tonemapped_r, tonemapped_g, tonemapped_b), (raw_r, raw_g, raw_b), LightData).
    /// Raw values are pre-tonemap, needed for correct averaging at corners.
    pub fn fpos_gamma_color(
        &self,
        target_pos: Position,
        is_light_sensitive: bool,
    ) -> Option<((f32, f32, f32), (f32, f32, f32), LightData)> {
        let rpos_raw = target_pos;
        let bpos = target_pos.to_board_position();
        let p = bpos.ndidx_checked(self.bf.map_size)?;

        let is_integer_tile = !is_light_sensitive
            && (rpos_raw.x - bpos.x as f32).abs() < 0.01
            && (rpos_raw.y - bpos.y as f32).abs() < 0.01;

        if is_integer_tile && let Some(res) = self.cache_tiles.borrow().get(&bpos) {
            return Some(*res);
        }

        let mut lux_fl = [0_f32; 3];
        let mut lightdata = LightData::default();
        for flash in self.flashlights.iter() {
            let flvis = flash.vis_field[p];
            if flvis < 0.000001 {
                continue;
            }

            let flcolor = &flash.color;
            let fltype = &flash.light_type;

            let d2 = rpos_raw.distance2(&flash.pos);
            let fl = if is_light_sensitive && d2 < 4.0 {
                // Smooth, distance-only lighting for players/ghosts near light sources
                flash.power / (d2.sqrt() + 5.0) * 2.0
            } else {
                let (spot, cone) = evaluate_beam(
                    rpos_raw,
                    flash.lpos_unrot,
                    flash.unrot_axes,
                    flash.dir.distance(),
                    flash.power_f,
                    flash.beam_focus,
                );
                let direct_fl = spot + cone;

                let bounce_fl = if flash.bounce_valid {
                    let (b_spot, b_cone) = evaluate_beam(
                        rpos_raw,
                        flash.bounce_lpos_unrot,
                        flash.bounce_unrot_axes,
                        flash.bounce_dir.distance() * 5.0,
                        flash.bounce_power_f,
                        flash.beam_focus,
                    );
                    // Specular bounce tweak: bright cone, dim spotlight
                    b_spot * 0.5 + b_cone * 6.0
                } else {
                    0.0
                };

                (direct_fl + bounce_fl) * flvis.clamp(0.0001, 1.0)
            };

            let flsrgba = flcolor.to_srgba();
            lux_fl[0] += fl * flsrgba.red;
            lux_fl[1] += fl * flsrgba.green;
            lux_fl[2] += fl * flsrgba.blue;
            let ld = LightData::from_type(*fltype, fl);
            lightdata = lightdata.add(&ld);
        }

        let mut exhale_r = 0.0_f32;
        let mut exhale_g = 0.0_f32;
        let mut exhale_b = 0.0_f32;
        let mut exhale_lux_total = 0.0_f32;
        for pulse in self.exhale_pulses {
            if (rpos_raw.z - pulse.pos[2]).abs() >= 0.7 || pulse.radius <= 0.0 {
                continue;
            }
            let dx = rpos_raw.x - pulse.pos[0];
            let dy = rpos_raw.y - pulse.pos[1];
            let dist_sq = dx * dx + dy * dy;
            let r_sq = pulse.radius * pulse.radius;
            if dist_sq >= r_sq {
                continue;
            }
            let p_int = pulse_intensity(pulse);
            if p_int <= 0.0 {
                continue;
            }
            let edge = 1.0 - dist_sq / r_sq;
            let falloff = (edge * edge) / (1.0 + dist_sq * 0.35);
            let contrib = p_int * falloff;
            exhale_r += contrib * pulse.color[0];
            exhale_g += contrib * pulse.color[1];
            exhale_b += contrib * pulse.color[2];
            exhale_lux_total += contrib;
        }

        let is_exterior = self
            .room_topology
            .is_none_or(|rt| !rt.room_tiles.contains_key(&bpos));
        let sky_mult = if is_exterior {
            self.sky_ambient_factor
        } else {
            1.0
        };
        let lightning_lux = self.sample_lightning_lux(&bpos);
        let lt_r = lightning_lux * 0.76;
        let lt_g = lightning_lux * 0.88;
        let lt_b = lightning_lux;

        let ambient_light = (0.0001 + self.tutorial_light_factor * 0.0001) * sky_mult;
        let exhale_ambient = 0.012 * self.exhale_env;
        let amb_r = ambient_light + exhale_ambient * 0.94 + lt_r;
        let amb_g = ambient_light + exhale_ambient * 0.98 + lt_g;
        let amb_b = ambient_light + exhale_ambient * 1.04 + lt_b;
        let effective_exposure = self.effective_exposure();
        let res = self.lf.get(bpos.ndidx()).map(|lf| {
            let r = (lf.lux * lf.color.0 + lux_fl[0] + amb_r + exhale_r) / effective_exposure;
            let g = (lf.lux * lf.color.1 + lux_fl[1] + amb_g + exhale_g) / effective_exposure;
            let b = (lf.lux * lf.color.2 + lux_fl[2] + amb_b + exhale_b) / effective_exposure;

            (
                (
                    tonemapping::artistic_tonemap(r, effective_exposure),
                    tonemapping::artistic_tonemap(g, effective_exposure),
                    tonemapping::artistic_tonemap(b, effective_exposure),
                ),
                (r, g, b),
                lightdata.add(&LightData::from_type(
                    LightType::Visible,
                    lf.lux + ambient_light + exhale_ambient + exhale_lux_total + lightning_lux,
                )),
            )
        });

        if is_integer_tile && let Some(r) = res {
            self.cache_tiles.borrow_mut().insert(bpos, r);
        }
        res
    }

    pub(crate) fn f_vis(&self, v: f32) -> f32 {
        (v.clamp(0.0, 1.0) * 1.5).clamp(0.0001, 1.0)
    }

    pub(crate) fn fpos_sampling_corner(
        &self,
        target_pos: Position,
        o_light_sens: Option<&LightSensitive>,
    ) -> (f32, f32, Color, LightData) {
        let x = target_pos.x;
        let y = target_pos.y;
        let z = target_pos.z.round() as i64;
        let x0 = x.floor() as i64;
        let y0 = y.floor() as i64;
        let x1 = x.ceil() as i64;
        let y1 = y.ceil() as i64;

        let is_light_sensitive = o_light_sens.is_some();

        // Corner cache for non-sensitive grid-aligned corners
        let bpos_corner = target_pos.to_board_position();
        let is_grid_corner = !is_light_sensitive
            && (target_pos.x * 2.0).fract() == 0.0
            && (target_pos.y * 2.0).fract() == 0.0;

        if is_grid_corner && let Some(res) = self.cache_corners.borrow().get(&bpos_corner) {
            return *res;
        }

        let mut total_v = 0.0;
        let mut total_raw_r = 0.0;
        let mut total_raw_g = 0.0;
        let mut total_raw_b = 0.0;
        let mut total_ld = LightData::default();
        let mut count = 0.0;
        for tx in [x0, x1] {
            for ty in [y0, y1] {
                let bpos = BoardPosition { x: tx, y: ty, z };
                if let Some(p) = bpos.ndidx_checked(self.bf.map_size) {
                    let vis = self.f_vis(self.vf.visibility_field[p]);
                    if vis > 0.0001
                        && let Some((_tonemapped, (raw_r, raw_g, raw_b), ld)) =
                            self.fpos_gamma_color(bpos.to_position(), is_light_sensitive)
                    {
                        // Accumulate RAW (pre-tonemap) values to avoid Jensen's
                        // inequality error. Tonemap is concave, so averaging
                        // tonemapped values would produce corners darker than
                        // correct, causing visible tile seams in bright areas.
                        total_raw_r += raw_r;
                        total_raw_g += raw_g;
                        total_raw_b += raw_b;
                        total_v += vis;
                        total_ld = total_ld.add(&ld);
                        count += 1.0;
                    }
                }
            }
        }
        let res = if count > 0.0 {
            // Average raw values first, THEN tonemap the result
            let avg_raw_r = total_raw_r / count;
            let avg_raw_g = total_raw_g / count;
            let avg_raw_b = total_raw_b / count;
            let effective_exposure = self.effective_exposure();
            let tm_r = tonemapping::artistic_tonemap(avg_raw_r, effective_exposure);
            let tm_g = tonemapping::artistic_tonemap(avg_raw_g, effective_exposure);
            let tm_b = tonemapping::artistic_tonemap(avg_raw_b, effective_exposure);
            (
                (tm_r + tm_g + tm_b) / 3.0,
                (total_v / count).clamp(0.0001, 1.0),
                Color::srgb(tm_r, tm_g, tm_b),
                total_ld.scale(1.0 / count),
            )
        } else {
            let vis = self.f_vis(
                self.vf
                    .visibility_field
                    .get(target_pos.to_board_position().ndidx())
                    .copied()
                    .unwrap_or(0.0),
            );
            let ((r, g, b), _raw, ld) = self
                .fpos_gamma_color(target_pos, is_light_sensitive)
                .unwrap_or(((1.0, 1.0, 1.0), (1.0, 1.0, 1.0), LightData::UNIT_VISIBLE));
            ((r + g + b) / 3.0, vis, Color::srgb(r, g, b), ld)
        };
        if is_grid_corner {
            self.cache_corners.borrow_mut().insert(bpos_corner, res);
        }
        res
    }

    pub(crate) fn calc_gamma(&self, lux: f32, tc: f32) -> f32 {
        tonemapping::calc_gamma(lux, tc, &self.tonemap)
    }

    pub(crate) fn calc_rgba(
        &self,
        lux: f32,
        visibility: f32,
        bcolor: Option<Color>,
        dst_color: Color,
        is_tile: bool,
        map_color_alpha: f32,
    ) -> LinearRgba {
        tonemapping::calc_rgba(
            lux,
            visibility,
            bcolor,
            dst_color,
            is_tile,
            map_color_alpha,
            &self.tonemap,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unboard_core::types::floor::FloorLevelMapping;
    use unlight_core::types::light::LightFieldData;

    fn test_grids(
        map_size: (usize, usize, usize),
        base_lux: f32,
        exposure: f32,
    ) -> (BoardTopology, LightGrid, VisibilityData) {
        let bf = BoardTopology {
            map_size,
            origin: (0, 0, 0),
            ambient_temp: 288.15,
            floor_z_map: HashMap::new(),
            z_floor_map: HashMap::new(),
            floor_mapping: FloorLevelMapping {
                floor_to_z: HashMap::new(),
                z_to_floor: HashMap::new(),
                floor_display_names: HashMap::new(),
                ghost_attracting_objects: HashMap::new(),
                ghost_repelling_objects: HashMap::new(),
            },
            map_path: String::new(),
            level_ready_time: 0.0,
            mission_reward_base: 0,
            required_deposit: 0,
        };

        let mut lg = LightGrid {
            light_field: Array3::from_elem(
                map_size,
                LightFieldData {
                    lux: base_lux,
                    color: (1.0, 1.0, 1.0),
                    ..Default::default()
                },
            ),
            ..Default::default()
        };
        lg.exposure.current = exposure;

        let vf = VisibilityData {
            visibility_field: Array3::from_elem(map_size, 1.0),
        };

        (bf, lg, vf)
    }

    #[test]
    fn exhale_env_brightens_midtones_and_dark_rooms_without_whiteout() {
        let (bf, lg, vf) = test_grids((8, 8, 2), 0.3, 1.0);
        let diff = Difficulty::StandardChallenge;
        let pos = Position::new_i64(4, 4, 0);

        let base_sampler = LightingSampler::new(&[], &bf, &lg, &vf, &diff);
        let exhale_sampler = LightingSampler::new(&[], &bf, &lg, &vf, &diff).with_exhale(1.0, &[]);

        let ((base_r, _, _), _, _) = base_sampler.fpos_gamma_color(pos, false).unwrap();
        let ((exhale_r, _, _), _, _) = exhale_sampler.fpos_gamma_color(pos, false).unwrap();

        assert!(
            exhale_r > base_r,
            "exhale_env=1.0 should brighten midtones (base={base_r}, exhale={exhale_r})"
        );
        assert!(
            exhale_r < 1.0,
            "exhale_env=1.0 should not wash out midtones to whiteout (got {exhale_r})"
        );
    }

    #[test]
    fn exhale_pulses_illuminate_same_floor_within_radius_only() {
        let (bf, lg, vf) = test_grids((20, 20, 2), 0.0, 0.5);
        let diff = Difficulty::StandardChallenge;
        let pulse = ExhaleLightPulse {
            pos: [10.0, 10.0, 0.0],
            age_secs: 0.6,
            duration_secs: 4.0,
            radius: 7.5,
            color: [0.90, 0.95, 1.0],
            intensity: 2.8,
        };
        let pulses = [pulse];

        let base_sampler = LightingSampler::new(&[], &bf, &lg, &vf, &diff);
        let pulse_sampler =
            LightingSampler::new(&[], &bf, &lg, &vf, &diff).with_exhale(0.0, &pulses);

        let ((base_near, _, _), _, _) = base_sampler
            .fpos_gamma_color(Position::new_i64(11, 10, 0), false)
            .unwrap();
        let ((near_r, near_g, near_b), _, _) = pulse_sampler
            .fpos_gamma_color(Position::new_i64(11, 10, 0), false)
            .unwrap();
        let ((far_r, _, _), _, _) = pulse_sampler
            .fpos_gamma_color(Position::new_i64(19, 10, 0), false)
            .unwrap();
        let ((other_floor_r, _, _), _, _) = pulse_sampler
            .fpos_gamma_color(Position::new_i64(11, 10, 1), false)
            .unwrap();

        assert!(near_r > base_near + 0.2);
        assert!(near_b > near_r); // subtle pale-blue tint [0.90, 0.95, 1.0]
        assert!(near_g > near_r);
        assert!((far_r - base_near).abs() < 1e-6);
        assert!((other_floor_r - base_near).abs() < 1e-6);
    }

    #[test]
    fn lightning_illuminates_exterior_and_window_spill_but_not_windowless_interior() {
        let (bf, mut lg, vf) = test_grids((16, 16, 2), 0.0, 0.8);
        lg.lightning_flash_lux = 1.6;
        lg.lightning_strike_dir = Vec2::new(0.0, -1.0); // south-facing strike

        let mut rt = RoomTopology::default();
        for x in 4..=12 {
            for y in 4..=12 {
                rt.room_tiles
                    .insert(BoardPosition { x, y, z: 0 }, "House".to_string());
            }
        }
        let exposure = TileWeatherExposure {
            exterior_windows: vec![(BoardPosition { x: 8, y: 4, z: 0 }, Vec2::new(0.0, -1.0))],
            ..Default::default()
        };
        let diff = Difficulty::StandardChallenge;
        let sampler = LightingSampler::new(&[], &bf, &lg, &vf, &diff)
            .with_weather(Some(&rt), Some(&exposure));

        let (_, (ext_r, ext_g, ext_b), _) = sampler
            .fpos_gamma_color(Position::new_i64(2, 2, 0), false)
            .unwrap();
        let (_, (win_r, _, _), _) = sampler
            .fpos_gamma_color(Position::new_i64(8, 5, 0), false)
            .unwrap();
        let (_, (deep_r, _, _), _) = sampler
            .fpos_gamma_color(Position::new_i64(8, 11, 0), false)
            .unwrap();

        // Cool storm-sky blue-white tint outdoors.
        assert!(ext_b > ext_g && ext_g > ext_r && ext_r > 0.5);
        // Window-adjacent indoor tile receives muted directional spill.
        assert!(win_r > deep_r + 0.05 && win_r < ext_r);
        // Deep windowless interior stays dark (ambient only).
        assert!(deep_r < 0.01);
    }
}
