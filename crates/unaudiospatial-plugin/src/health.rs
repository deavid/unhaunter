use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bevy::prelude::*;
use bevy_seedling::context::{SeedlingContext, SeedlingContextWrapper, StreamRestartEvent};
use bevy_seedling::edge::PendingConnections;
use bevy_seedling::firewheel::channel_config::{ChannelConfig, ChannelCount};
use bevy_seedling::firewheel::event::ProcEvents;
use bevy_seedling::firewheel::node::{
    AudioNode, AudioNodeInfo, AudioNodeProcessor, ConstructProcessorContext, EmptyConfig, NodeID,
    ProcBuffers, ProcExtra, ProcInfo, ProcStreamCtx, ProcessStatus, StreamStatus,
};
use bevy_seedling::prelude::{AudioContext, FirewheelNode, MainBus, NodeLabel};
use bevy_seedling::sample::SamplePlayer;

const AUDIO_STATS_INTERVAL_SECS: f32 = 10.0;
const WIRE_RETRY_INITIAL_SECS: f32 = 0.25;
const WIRE_RETRY_MAX_SECS: f32 = 5.0;
const WIRE_MAX_RETRIES: u32 = 8;

/// Lock-free counters updated from the realtime audio callback thread.
#[derive(Debug, Default)]
pub struct AudioHealthCounters {
    pub callbacks: AtomicU64,
    pub underruns: AtomicU64,
    pub dropped_frames: AtomicU64,
    pub last_sample_rate: AtomicU64,
    pub last_frames: AtomicU64,
    pub max_gap_us: AtomicU64,
}

/// Snapshot of interval counters and latest stream geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioHealthSnapshot {
    pub callbacks: u64,
    pub underruns: u64,
    pub dropped_frames: u64,
    pub sample_rate: u64,
    pub frames: u64,
    pub max_gap_us: u64,
}

impl AudioHealthCounters {
    pub fn new() -> Self {
        Self::default()
    }

    /// Atomically swaps interval counters back to zero while preserving the
    /// most recently observed sample rate and buffer frame count.
    pub fn snapshot_and_reset(&self) -> AudioHealthSnapshot {
        AudioHealthSnapshot {
            callbacks: self.callbacks.swap(0, Ordering::Relaxed),
            underruns: self.underruns.swap(0, Ordering::Relaxed),
            dropped_frames: self.dropped_frames.swap(0, Ordering::Relaxed),
            sample_rate: self.last_sample_rate.load(Ordering::Relaxed),
            frames: self.last_frames.load(Ordering::Relaxed),
            max_gap_us: self.max_gap_us.swap(0, Ordering::Relaxed),
        }
    }
}

/// Formats a single `AUDIO_STATS` summary line from a snapshot and active voice count.
pub fn format_audio_stats_line(snap: AudioHealthSnapshot, voices: usize) -> String {
    let buf_ms = if snap.sample_rate > 0 {
        (snap.frames as f64 / snap.sample_rate as f64) * 1000.0
    } else {
        0.0
    };
    let max_gap_ms = snap.max_gap_us as f64 / 1000.0;
    format!(
        "AUDIO_STATS: sr={} buf={} ({:.1}ms) cbs={} voices={} underruns={} dropped_frames={} max_gap_ms={:.1}",
        snap.sample_rate,
        snap.frames,
        buf_ms,
        snap.callbacks,
        voices,
        snap.underruns,
        snap.dropped_frames,
        max_gap_ms
    )
}

/// Node label for the `MainBus` audio health tap node.
#[derive(NodeLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AudioHealthBus;

/// Stereo passthrough node inserted after `MainBus` to observe audio callbacks.
#[derive(Component, Clone)]
pub struct AudioHealthNode {
    counters: Arc<AudioHealthCounters>,
}

impl AudioHealthNode {
    pub fn new(counters: Arc<AudioHealthCounters>) -> Self {
        Self { counters }
    }
}

impl AudioNode for AudioHealthNode {
    type Configuration = EmptyConfig;

    fn info(&self, _configuration: &Self::Configuration) -> AudioNodeInfo {
        AudioNodeInfo::new()
            .debug_name("audio_health_monitor")
            .channel_config(ChannelConfig {
                num_inputs: ChannelCount::STEREO,
                num_outputs: ChannelCount::STEREO,
            })
    }

    fn construct_processor(
        &self,
        _configuration: &Self::Configuration,
        _cx: ConstructProcessorContext,
    ) -> impl AudioNodeProcessor {
        AudioHealthProcessor::new(Arc::clone(&self.counters))
    }
}

/// Realtime audio processor counterpart of [`AudioHealthNode`].
pub struct AudioHealthProcessor {
    counters: Arc<AudioHealthCounters>,
    #[cfg(not(target_arch = "wasm32"))]
    prev_callback: Option<std::time::Instant>,
}

impl AudioHealthProcessor {
    pub fn new(counters: Arc<AudioHealthCounters>) -> Self {
        Self {
            counters,
            #[cfg(not(target_arch = "wasm32"))]
            prev_callback: None,
        }
    }

    /// Records callback diagnostics from `ProcInfo` using lock-free atomics only.
    pub fn record_proc_info(&mut self, info: &ProcInfo) {
        self.counters.callbacks.fetch_add(1, Ordering::Relaxed);
        if info.stream_status.contains(StreamStatus::OUTPUT_UNDERFLOW) {
            self.counters.underruns.fetch_add(1, Ordering::Relaxed);
        }
        if info.dropped_frames > 0 {
            self.counters
                .dropped_frames
                .fetch_add(info.dropped_frames as u64, Ordering::Relaxed);
        }
        self.counters
            .last_sample_rate
            .store(info.sample_rate.get() as u64, Ordering::Relaxed);
        self.counters
            .last_frames
            .store(info.frames as u64, Ordering::Relaxed);

        #[cfg(not(target_arch = "wasm32"))]
        {
            let now = std::time::Instant::now();
            if let Some(prev) = self.prev_callback {
                let gap_us = now.saturating_duration_since(prev).as_micros();
                let gap_us_u64 = u64::try_from(gap_us).unwrap_or(u64::MAX);
                self.counters
                    .max_gap_us
                    .fetch_max(gap_us_u64, Ordering::Relaxed);
            }
            self.prev_callback = Some(now);
        }
    }
}

impl AudioNodeProcessor for AudioHealthProcessor {
    fn process(
        &mut self,
        info: &ProcInfo,
        _buffers: ProcBuffers,
        _events: &mut ProcEvents,
        _extra: &mut ProcExtra,
    ) -> ProcessStatus {
        self.record_proc_info(info);
        // Firewheel calls `process` on every scheduled block even when `Bypass` is returned,
        // and handles buffer passthrough + silence mask propagation without extra copies.
        ProcessStatus::Bypass
    }

    fn stream_stopped(&mut self, _context: &mut ProcStreamCtx) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.prev_callback = None;
        }
    }

    fn new_stream(
        &mut self,
        _stream_info: &bevy_seedling::firewheel::StreamInfo,
        _context: &mut ProcStreamCtx,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.prev_callback = None;
        }
    }
}

#[derive(Resource)]
pub(crate) struct AudioHealthMonitorState {
    counters: Arc<AudioHealthCounters>,
    timer: Timer,
    wired: bool,
    wire_retry_cooldown: f32,
    wire_retry_delay: f32,
    wire_attempts: u32,
}

impl AudioHealthMonitorState {
    pub(crate) fn new() -> Self {
        Self {
            counters: Arc::new(AudioHealthCounters::new()),
            timer: Timer::from_seconds(AUDIO_STATS_INTERVAL_SECS, TimerMode::Repeating),
            wired: false,
            wire_retry_cooldown: 0.0,
            wire_retry_delay: WIRE_RETRY_INITIAL_SECS,
            wire_attempts: 0,
        }
    }

    pub(crate) fn reset_wiring(&mut self) {
        self.wired = false;
        self.wire_retry_cooldown = 0.0;
        self.wire_retry_delay = WIRE_RETRY_INITIAL_SECS;
        self.wire_attempts = 0;
    }

    pub(crate) fn should_attempt_wire(&mut self, dt: f32) -> bool {
        if self.wired || self.wire_attempts >= WIRE_MAX_RETRIES {
            return false;
        }
        if self.wire_retry_cooldown > 0.0 {
            let clean_dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
            self.wire_retry_cooldown = (self.wire_retry_cooldown - clean_dt).max(0.0);
            if self.wire_retry_cooldown > 0.0 {
                return false;
            }
        }
        true
    }

    pub(crate) fn record_wire_result(&mut self, wired: bool) {
        if wired {
            self.wired = true;
            self.wire_retry_cooldown = 0.0;
            self.wire_retry_delay = WIRE_RETRY_INITIAL_SECS;
            self.wire_attempts = 0;
        } else {
            self.wired = false;
            self.wire_attempts = self.wire_attempts.saturating_add(1);
            self.wire_retry_cooldown = self.wire_retry_delay;
            self.wire_retry_delay = (self.wire_retry_delay * 2.0).min(WIRE_RETRY_MAX_SECS);
        }
    }
}

pub(crate) fn reset_audio_health_on_stream_restart(
    _: On<StreamRestartEvent>,
    mut state: ResMut<AudioHealthMonitorState>,
) {
    state.reset_wiring();
}

trait HealthGraphEditor {
    type Node: Copy + Eq;

    fn edges(&self) -> Vec<(Self::Node, Self::Node, u32, u32)>;
    fn connect(
        &mut self,
        src: Self::Node,
        dst: Self::Node,
        ports: &[(u32, u32)],
    ) -> Result<(), String>;
    fn disconnect(&mut self, src: Self::Node, dst: Self::Node, ports: &[(u32, u32)]);
}

impl HealthGraphEditor for SeedlingContext {
    type Node = NodeID;

    fn edges(&self) -> Vec<(NodeID, NodeID, u32, u32)> {
        SeedlingContextWrapper::edges(&**self)
            .into_iter()
            .map(|edge| (edge.src_node, edge.dst_node, edge.src_port, edge.dst_port))
            .collect()
    }

    fn connect(&mut self, src: NodeID, dst: NodeID, ports: &[(u32, u32)]) -> Result<(), String> {
        SeedlingContextWrapper::connect(&mut **self, src, dst, ports, false)
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    fn disconnect(&mut self, src: NodeID, dst: NodeID, ports: &[(u32, u32)]) {
        SeedlingContextWrapper::disconnect(&mut **self, src, dst, ports);
    }
}

fn group_edges_by_peer<N: Copy + Eq>(edges: Vec<(N, u32, u32)>) -> Vec<(N, Vec<(u32, u32)>)> {
    let mut groups: Vec<(N, Vec<(u32, u32)>)> = Vec::new();
    for (peer, src_port, dst_port) in edges {
        if let Some((_, ports)) = groups.iter_mut().find(|(existing, _)| *existing == peer) {
            ports.push((src_port, dst_port));
        } else {
            groups.push((peer, vec![(src_port, dst_port)]));
        }
    }
    groups
}

fn rollback_health_splice<G: HealthGraphEditor>(
    graph: &mut G,
    main_bus: G::Node,
    health_node: G::Node,
    disconnected_downstream: &[(G::Node, Vec<(u32, u32)>)],
) {
    let current_edges = graph.edges();
    let health_out = group_edges_by_peer(
        current_edges
            .iter()
            .filter(|(src, _, _, _)| *src == health_node)
            .map(|(_, dst, sp, dp)| (*dst, *sp, *dp))
            .collect(),
    );
    for (dst, ports) in health_out {
        graph.disconnect(health_node, dst, &ports);
    }

    let health_in = group_edges_by_peer(
        current_edges
            .iter()
            .filter(|(_, dst, _, _)| *dst == health_node)
            .map(|(src, _, sp, dp)| (*src, *sp, *dp))
            .collect(),
    );
    for (src, ports) in health_in {
        graph.disconnect(src, health_node, &ports);
    }

    for (dst_node, ports) in disconnected_downstream {
        let _ = graph.connect(main_bus, *dst_node, ports);
    }
}

fn splice_health_tap<G: HealthGraphEditor>(
    graph: &mut G,
    main_bus: G::Node,
    health_node: G::Node,
) -> bool {
    let all_edges = graph.edges();
    let outgoing: Vec<(G::Node, u32, u32)> = all_edges
        .iter()
        .filter(|(src, _, _, _)| *src == main_bus)
        .map(|(_, dst, sp, dp)| (*dst, *sp, *dp))
        .collect();

    if outgoing.is_empty() {
        return false;
    }
    let health_has_outgoing = all_edges.iter().any(|(src, _, _, _)| *src == health_node);
    if outgoing.iter().all(|(dst, _, _)| *dst == health_node) {
        return health_has_outgoing;
    }

    let downstream_groups = group_edges_by_peer(
        outgoing
            .into_iter()
            .filter(|(dst, _, _)| *dst != health_node)
            .collect(),
    );

    for (dst_node, ports) in &downstream_groups {
        graph.disconnect(main_bus, *dst_node, ports);
    }

    let has_tap_edge = graph
        .edges()
        .into_iter()
        .any(|(src, dst, _, _)| src == main_bus && dst == health_node);
    if !has_tap_edge
        && let Err(err) = graph.connect(main_bus, health_node, &[(0, 0), (1, 1)])
    {
        warn!("Failed to connect MainBus -> AudioHealthNode: {err}");
        rollback_health_splice(graph, main_bus, health_node, &downstream_groups);
        return false;
    }

    for (dst_node, ports) in &downstream_groups {
        if let Err(err) = graph.connect(health_node, *dst_node, ports) {
            warn!("Failed to connect AudioHealthNode -> downstream node: {err}");
            rollback_health_splice(graph, main_bus, health_node, &downstream_groups);
            return false;
        }
    }

    let post_edges = graph.edges();
    let wired_in = post_edges
        .iter()
        .any(|(src, dst, _, _)| *src == main_bus && *dst == health_node);
    let wired_out = post_edges.iter().any(|(src, _, _, _)| *src == health_node);
    if wired_in && wired_out {
        true
    } else {
        warn!("AudioHealthNode splice verification failed (in={wired_in}, out={wired_out})");
        rollback_health_splice(graph, main_bus, health_node, &downstream_groups);
        false
    }
}

pub(crate) fn spawn_audio_health_monitor(
    mut commands: Commands,
    state: Res<AudioHealthMonitorState>,
) {
    // Attach empty `PendingConnections` so `bevy_seedling`'s `auto_connect` does not
    // route this tap node back into `MainBus` and create a graph cycle.
    commands.spawn((
        AudioHealthBus,
        AudioHealthNode::new(Arc::clone(&state.counters)),
        PendingConnections::default(),
        Name::new("Audio Health Monitor"),
    ));
}

pub(crate) fn wire_audio_health_monitor(
    time: Option<Res<Time<Real>>>,
    mut state: ResMut<AudioHealthMonitorState>,
    main_bus: Query<&FirewheelNode, With<MainBus>>,
    health_node: Query<&FirewheelNode, With<AudioHealthBus>>,
    audio_context: Option<ResMut<AudioContext>>,
) {
    let dt = time.as_deref().map(Time::delta_secs).unwrap_or(0.0);
    if !state.should_attempt_wire(dt) {
        return;
    }
    let Some(mut audio_context) = audio_context else {
        return;
    };
    let Ok(main_bus) = main_bus.single() else {
        return;
    };
    let Ok(health_node) = health_node.single() else {
        return;
    };

    let wired = audio_context.with(|ctx| splice_health_tap(ctx, main_bus.0, health_node.0));
    state.record_wire_result(wired);
}

pub(crate) fn report_audio_health(
    time: Res<Time<Real>>,
    mut state: ResMut<AudioHealthMonitorState>,
    voices: Query<(), With<SamplePlayer>>,
) {
    if state.timer.tick(time.delta()).just_finished() {
        let snap = state.counters.snapshot_and_reset();
        let voice_count = voices.iter().count();
        info!("{}", format_audio_stats_line(snap, voice_count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_seedling::firewheel::clock::InstantSamples;
    use bevy_seedling::firewheel::mask::{ConnectedMask, ConstantMask, SilenceMask};
    use std::num::NonZeroU32;
    use std::time::Duration;

    fn make_proc_info(
        sample_rate: u32,
        frames: usize,
        stream_status: StreamStatus,
        dropped_frames: u32,
    ) -> ProcInfo {
        let sr = NonZeroU32::new(sample_rate).expect("non-zero sample rate");
        ProcInfo {
            frames,
            in_silence_mask: SilenceMask::NONE_SILENT,
            out_silence_mask: SilenceMask::NONE_SILENT,
            in_constant_mask: ConstantMask::NONE_CONSTANT,
            out_constant_mask: ConstantMask::NONE_CONSTANT,
            in_connected_mask: ConnectedMask::default(),
            out_connected_mask: ConnectedMask::default(),
            prev_output_was_silent: false,
            sample_rate: sr,
            sample_rate_recip: 1.0 / sample_rate as f64,
            clock_samples: InstantSamples(0),
            duration_since_stream_start: Duration::ZERO,
            stream_status,
            dropped_frames,
            transport_info: None,
        }
    }

    #[test]
    fn counters_snapshot_and_reset_preserves_stream_geometry() {
        let counters = AudioHealthCounters::new();
        counters.callbacks.fetch_add(42, Ordering::Relaxed);
        counters.underruns.fetch_add(3, Ordering::Relaxed);
        counters.dropped_frames.fetch_add(512, Ordering::Relaxed);
        counters.last_sample_rate.store(48_000, Ordering::Relaxed);
        counters.last_frames.store(480, Ordering::Relaxed);
        counters.max_gap_us.fetch_max(15_400, Ordering::Relaxed);

        let snap1 = counters.snapshot_and_reset();
        assert_eq!(
            snap1,
            AudioHealthSnapshot {
                callbacks: 42,
                underruns: 3,
                dropped_frames: 512,
                sample_rate: 48_000,
                frames: 480,
                max_gap_us: 15_400,
            }
        );

        let snap2 = counters.snapshot_and_reset();
        assert_eq!(
            snap2,
            AudioHealthSnapshot {
                callbacks: 0,
                underruns: 0,
                dropped_frames: 0,
                sample_rate: 48_000,
                frames: 480,
                max_gap_us: 0,
            }
        );
    }

    #[test]
    fn format_audio_stats_line_formats_exact_output_and_handles_zero_sr() {
        let snap = AudioHealthSnapshot {
            callbacks: 998,
            underruns: 2,
            dropped_frames: 256,
            sample_rate: 48_000,
            frames: 480,
            max_gap_us: 12_340,
        };
        assert_eq!(
            format_audio_stats_line(snap, 7),
            "AUDIO_STATS: sr=48000 buf=480 (10.0ms) cbs=998 voices=7 underruns=2 dropped_frames=256 max_gap_ms=12.3"
        );

        let zero_sr = AudioHealthSnapshot {
            callbacks: 0,
            underruns: 0,
            dropped_frames: 0,
            sample_rate: 0,
            frames: 512,
            max_gap_us: 0,
        };
        assert_eq!(
            format_audio_stats_line(zero_sr, 0),
            "AUDIO_STATS: sr=0 buf=512 (0.0ms) cbs=0 voices=0 underruns=0 dropped_frames=0 max_gap_ms=0.0"
        );
    }

    #[test]
    fn processor_record_proc_info_tracks_underflows_dropped_frames_and_gaps() {
        let counters = Arc::new(AudioHealthCounters::new());
        let mut processor = AudioHealthProcessor::new(Arc::clone(&counters));

        let ok_info = make_proc_info(44_100, 256, StreamStatus::empty(), 0);
        processor.record_proc_info(&ok_info);

        #[cfg(not(target_arch = "wasm32"))]
        std::thread::sleep(Duration::from_millis(2));

        let underflow_info = make_proc_info(44_100, 512, StreamStatus::OUTPUT_UNDERFLOW, 128);
        processor.record_proc_info(&underflow_info);

        let underflow_info_2 = make_proc_info(
            48_000,
            480,
            StreamStatus::OUTPUT_UNDERFLOW | StreamStatus::INPUT_OVERFLOW,
            64,
        );
        processor.record_proc_info(&underflow_info_2);

        let snap = counters.snapshot_and_reset();
        assert_eq!(snap.callbacks, 3);
        assert_eq!(snap.underruns, 2);
        assert_eq!(snap.dropped_frames, 192);
        assert_eq!(snap.sample_rate, 48_000);
        assert_eq!(snap.frames, 480);

        #[cfg(not(target_arch = "wasm32"))]
        assert!(
            snap.max_gap_us >= 1_000,
            "expected max_gap_us >= 1000us after 2ms sleep, got {}",
            snap.max_gap_us
        );
    }

    struct FakeGraph {
        edges: Vec<(u32, u32, u32, u32)>,
        fail_connect: Option<(u32, u32)>,
    }

    impl FakeGraph {
        fn new(edges: Vec<(u32, u32, u32, u32)>) -> Self {
            Self {
                edges,
                fail_connect: None,
            }
        }
    }

    impl HealthGraphEditor for FakeGraph {
        type Node = u32;

        fn edges(&self) -> Vec<(u32, u32, u32, u32)> {
            self.edges.clone()
        }

        fn connect(&mut self, src: u32, dst: u32, ports: &[(u32, u32)]) -> Result<(), String> {
            if self.fail_connect == Some((src, dst)) {
                return Err("injected connect failure".to_string());
            }
            for &(sp, dp) in ports {
                if !self.edges.contains(&(src, dst, sp, dp)) {
                    self.edges.push((src, dst, sp, dp));
                }
            }
            Ok(())
        }

        fn disconnect(&mut self, src: u32, dst: u32, ports: &[(u32, u32)]) {
            self.edges
                .retain(|&(s, d, sp, dp)| !(s == src && d == dst && ports.contains(&(sp, dp))));
        }
    }

    fn nid(n: u32) -> u32 {
        n
    }

    #[test]
    fn partial_splice_failure_rolls_back_all_health_edges_and_restores_main_bus() {
        let main_bus = nid(1);
        let health = nid(2);
        let dst1 = nid(3);
        let dst2 = nid(4);
        let original = vec![
            (main_bus, dst1, 0, 0),
            (main_bus, dst1, 1, 1),
            (main_bus, dst2, 0, 0),
            (main_bus, dst2, 1, 1),
        ];
        let mut graph = FakeGraph::new(original.clone());
        graph.fail_connect = Some((health, dst2));

        assert!(!splice_health_tap(&mut graph, main_bus, health));
        assert!(
            graph
                .edges
                .iter()
                .all(|&(s, d, _, _)| s != health && d != health),
            "expected all health edges rolled back, got {:?}",
            graph.edges
        );
        for edge in &original {
            assert!(
                graph.edges.contains(edge),
                "expected restored edge {edge:?} in {:?}",
                graph.edges
            );
        }
    }

    #[test]
    fn splice_refuses_to_latch_when_health_node_has_no_outgoing_edges() {
        let main_bus = nid(1);
        let health = nid(2);
        let mut graph = FakeGraph::new(vec![(main_bus, health, 0, 0), (main_bus, health, 1, 1)]);
        assert!(!splice_health_tap(&mut graph, main_bus, health));

        let dst = nid(3);
        graph.edges.push((health, dst, 0, 0));
        assert!(splice_health_tap(&mut graph, main_bus, health));
    }

    #[test]
    fn stream_restart_resets_wiring_and_backoff_is_bounded() {
        let mut app = App::new();
        app.insert_resource(AudioHealthMonitorState::new());
        app.add_observer(reset_audio_health_on_stream_restart);

        // First attempt runs immediately; consecutive failures back off exponentially and stop at cap.
        let mut attempts = 0u32;
        {
            let mut state = app.world_mut().resource_mut::<AudioHealthMonitorState>();
            assert!(state.should_attempt_wire(0.0));
            state.record_wire_result(false);
            attempts += 1;

            // Cooldown blocks immediate next-frame retries.
            assert!(!state.should_attempt_wire(0.05));
            assert!(state.should_attempt_wire(0.25));
            state.record_wire_result(false);
            attempts += 1;

            for _ in 0..20 {
                if state.should_attempt_wire(WIRE_RETRY_MAX_SECS) {
                    state.record_wire_result(false);
                    attempts += 1;
                }
            }
            assert_eq!(attempts, WIRE_MAX_RETRIES);
            assert!(!state.should_attempt_wire(100.0));

            // Pretend it eventually latched wired.
            state.record_wire_result(true);
            assert!(state.wired);
            assert!(!state.should_attempt_wire(100.0));
        }

        // Trigger StreamRestartEvent -> resets wired + retry budget so re-splice runs immediately.
        let sr = NonZeroU32::new(48_000).unwrap();
        app.world_mut().commands().trigger(StreamRestartEvent {
            previous_rate: sr,
            current_rate: sr,
        });
        app.update();

        let mut state = app.world_mut().resource_mut::<AudioHealthMonitorState>();
        assert!(!state.wired);
        assert_eq!(state.wire_attempts, 0);
        assert!(state.should_attempt_wire(0.0));
    }
}
