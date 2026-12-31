use crate::metrics::{LIMIT_REMAINING, LIMIT_USAGE};
use crate::resources::{FpsLimit, FpsLimitRemaining, FpsLimitUsage};
use bevy::prelude::*;
use std::time::Instant;
use unmetrics_core::metrics::SendMetric;

#[cfg(not(target_arch = "wasm32"))]
use std::thread::sleep;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource)]
struct LastFrameEnd(Instant);

#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource)]
struct FpsStatsTracker {
    frame_times_ms: Vec<f32>,
    work_times_ms: Vec<f32>,
    last_frame_tick: Instant,
    window_start: Instant,
}

pub(crate) fn app_setup(app: &mut App) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let now = Instant::now();
        app.insert_resource(LastFrameEnd(now));
        app.insert_resource(FpsStatsTracker {
            frame_times_ms: Vec::with_capacity(512),
            work_times_ms: Vec::with_capacity(512),
            last_frame_tick: now,
            window_start: now,
        });
        app.add_systems(Last, fps_limiter);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn fps_limiter(
    fps_limit: Res<FpsLimit>,
    mut last_frame_end: ResMut<LastFrameEnd>,
    mut stats: ResMut<FpsStatsTracker>,
    mut remaining_res: ResMut<FpsLimitRemaining>,
    mut usage_res: ResMut<FpsLimitUsage>,
) {
    let now = Instant::now();
    // True wall-clock frame-to-frame time (includes previous sleep()).
    let wall_dt_ms = now.duration_since(stats.last_frame_tick).as_secs_f32() * 1000.0;
    stats.last_frame_tick = now;
    // CPU/render work time before sleeping.
    let work_dt_ms = now.duration_since(last_frame_end.0).as_secs_f32() * 1000.0;
    if wall_dt_ms > 0.0 && wall_dt_ms < 5000.0 {
        stats.frame_times_ms.push(wall_dt_ms);
        stats.work_times_ms.push(work_dt_ms.max(0.0));
    }
    if now.duration_since(stats.window_start).as_secs_f32() >= 5.0
        && !stats.frame_times_ms.is_empty()
    {
        let n = stats.frame_times_ms.len();
        let sum_dt_ms: f32 = stats.frame_times_ms.iter().sum();
        let work_avg_ms: f32 = stats.work_times_ms.iter().sum::<f32>() / n as f32;
        // Harmonic mean of FPS = total frames / total elapsed seconds.
        let avg = n as f32 * 1000.0 / sum_dt_ms.max(0.001);
        let mut fps_vals: Vec<f32> = stats
            .frame_times_ms
            .iter()
            .map(|ms| 1000.0 / ms.max(0.01))
            .collect();
        fps_vals.sort_by(|a, b| a.total_cmp(b));
        let min = fps_vals[0];
        let p1 = fps_vals[(n as f32 * 0.01) as usize];
        let p10 = fps_vals[(n as f32 * 0.10) as usize];
        let median = fps_vals[n / 2];
        let max = fps_vals[n - 1];
        info!(
            "FPS_STATS: n={n} avg={avg:.1} median={median:.1} p10_worst={p10:.1} p1_worst={p1:.1} min={min:.1} max={max:.1} work_avg_ms={work_avg_ms:.2}"
        );
        stats.frame_times_ms.clear();
        stats.work_times_ms.clear();
        stats.window_start = now;
    }

    let target_fps = fps_limit.0;
    let target_frame_time = if target_fps.is_finite() && target_fps > 0.0 {
        std::time::Duration::try_from_secs_f32(1.0 / target_fps).ok()
    } else {
        None
    };
    let Some(target_frame_time) = target_frame_time else {
        last_frame_end.0 = Instant::now();
        remaining_res.0 = 0.0;
        usage_res.0 = 0.0;
        LIMIT_REMAINING.tx(0.0);
        LIMIT_USAGE.tx(0.0);
        return;
    };
    let elapsed = now.duration_since(last_frame_end.0);

    let remaining = target_frame_time.as_secs_f32() - elapsed.as_secs_f32();
    let usage = elapsed.as_secs_f32() / target_frame_time.as_secs_f32();
    remaining_res.0 = remaining;
    usage_res.0 = usage;
    LIMIT_REMAINING.tx(remaining as f64 * 1000.0);
    LIMIT_USAGE.tx(usage as f64 * 100.0);

    if elapsed < target_frame_time {
        let remaining_duration = target_frame_time - elapsed;
        sleep(remaining_duration);
    }
    last_frame_end.0 = Instant::now();
}
