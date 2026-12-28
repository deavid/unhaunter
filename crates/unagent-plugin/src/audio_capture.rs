use bevy::prelude::*;
use bevy_seedling::firewheel::{
    StreamInfo,
    backend::{AudioBackend, BackendProcessInfo, DeviceInfoSimple},
    node::StreamStatus,
    processor::FirewheelProcessor,
};
use std::{
    num::NonZeroU32,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        mpsc::{self, TryRecvError},
    },
    time::{Duration, Instant},
};
use unagent_core::{AudioSnapRequest, AudioSnapResponse};

/// Default capture sample rate (48 kHz).
pub(crate) const DEFAULT_SAMPLE_RATE: u32 = 48_000;
/// Default capture channel count (stereo).
pub(crate) const DEFAULT_CHANNELS: u16 = 2;
/// Default capture ring buffer duration in seconds (60 seconds).
pub(crate) const DEFAULT_CAPACITY_SECS: f32 = 60.0;

/// Interleaved `f32` ring buffer holding recent rendered audio output.
#[derive(Debug, Clone)]
pub struct AudioCaptureRingBuffer {
    sample_rate: u32,
    channels: u16,
    data: Vec<f32>,
    write_pos: usize,
    filled: usize,
}

impl Default for AudioCaptureRingBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_SAMPLE_RATE, DEFAULT_CHANNELS, DEFAULT_CAPACITY_SECS)
    }
}

impl AudioCaptureRingBuffer {
    /// Create a ring buffer sized for `capacity_secs` of interleaved audio at `sample_rate` and `channels`.
    pub fn new(sample_rate: u32, channels: u16, capacity_secs: f32) -> Self {
        let channels = channels.max(1);
        let sample_rate = sample_rate.max(1);
        let capacity_frames = (sample_rate as f64 * capacity_secs.max(0.0) as f64)
            .round()
            .max(1.0) as usize;
        let capacity_samples = capacity_frames * channels as usize;
        Self {
            sample_rate,
            channels,
            data: vec![0.0; capacity_samples],
            write_pos: 0,
            filled: 0,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Push a slice of interleaved `f32` samples into the ring buffer, overwriting oldest samples on wrap.
    pub fn push_interleaved(&mut self, samples: &[f32]) {
        let cap = self.data.len();
        if cap == 0 || samples.is_empty() {
            return;
        }

        if samples.len() >= cap {
            let tail = &samples[samples.len() - cap..];
            self.data.copy_from_slice(tail);
            self.write_pos = 0;
            self.filled = cap;
            return;
        }

        let first_chunk = (cap - self.write_pos).min(samples.len());
        self.data[self.write_pos..self.write_pos + first_chunk]
            .copy_from_slice(&samples[..first_chunk]);

        let remaining = samples.len() - first_chunk;
        if remaining > 0 {
            self.data[..remaining].copy_from_slice(&samples[first_chunk..]);
        }

        self.write_pos = (self.write_pos + samples.len()) % cap;
        self.filled = (self.filled + samples.len()).min(cap);
    }

    /// Extract the most recent `seconds` of interleaved audio in chronological order (oldest to newest).
    pub fn extract_last_secs(&self, seconds: f32) -> Vec<f32> {
        let ch = self.channels as usize;
        let cap = self.data.len();
        if ch == 0 || cap == 0 || self.filled == 0 || seconds <= 0.0 {
            return Vec::new();
        }

        let requested_frames = ((seconds as f64) * (self.sample_rate as f64)).round() as usize;
        let available_frames = self.filled / ch;
        let take_frames = requested_frames.min(available_frames);
        let take_samples = take_frames * ch;
        if take_samples == 0 {
            return Vec::new();
        }

        let start = (self.write_pos + cap - take_samples) % cap;
        let mut out = Vec::with_capacity(take_samples);
        let first_chunk = (cap - start).min(take_samples);
        out.extend_from_slice(&self.data[start..start + first_chunk]);
        let remaining = take_samples - first_chunk;
        if remaining > 0 {
            out.extend_from_slice(&self.data[..remaining]);
        }
        out
    }

    /// Compute `(peak_dbfs, rms_dbfs)` for interleaved samples, clamping silence to `-120.0`.
    pub fn compute_stats(samples: &[f32]) -> (f32, f32) {
        if samples.is_empty() {
            return (-120.0, -120.0);
        }

        let mut peak: f32 = 0.0;
        let mut sum_sq: f64 = 0.0;
        for &s in samples {
            let abs = s.abs();
            if abs > peak {
                peak = abs;
            }
            let sf = s as f64;
            sum_sq += sf * sf;
        }

        let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
        (amp_to_dbfs(peak), amp_to_dbfs(rms))
    }
}

fn amp_to_dbfs(amp: f32) -> f32 {
    if amp <= 0.0 || !amp.is_finite() {
        -120.0
    } else {
        (20.0 * amp.log10()).max(-120.0)
    }
}

/// Stream configuration for [`CapturingAudioBackend`].
#[derive(Clone)]
pub struct CapturingAudioConfig {
    pub buffer: Arc<Mutex<AudioCaptureRingBuffer>>,
}

impl Default for CapturingAudioConfig {
    fn default() -> Self {
        Self {
            buffer: Arc::new(Mutex::new(AudioCaptureRingBuffer::default())),
        }
    }
}

/// Bevy resource holding the shared audio capture ring buffer.
#[derive(Resource, Clone)]
pub struct AudioCaptureResource(pub Arc<Mutex<AudioCaptureRingBuffer>>);

/// Error type for [`CapturingAudioBackend`].
#[derive(Debug)]
pub struct CapturingAudioError;

impl core::fmt::Display for CapturingAudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CapturingAudioError")
    }
}

impl std::error::Error for CapturingAudioError {}

/// Virtual software audio backend that renders audio blocks in real-time and captures them
/// into an [`AudioCaptureRingBuffer`] without requiring a hardware audio device.
pub struct CapturingAudioBackend {
    processor: mpsc::Sender<FirewheelProcessor<Self>>,
}

impl core::fmt::Debug for CapturingAudioBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapturingAudioBackend").finish()
    }
}

impl AudioBackend for CapturingAudioBackend {
    type Enumerator = ();
    type Config = CapturingAudioConfig;
    type Instant = Instant;
    type StartStreamError = CapturingAudioError;
    type StreamError = CapturingAudioError;

    fn enumerator() -> Self::Enumerator {}

    fn input_devices_simple(&mut self) -> Vec<DeviceInfoSimple> {
        vec![]
    }

    fn output_devices_simple(&mut self) -> Vec<DeviceInfoSimple> {
        vec![DeviceInfoSimple {
            id: "unagent-capture".into(),
            name: "Unhaunter Agent Audio Capture".into(),
        }]
    }

    fn convert_simple_config(
        &mut self,
        _config: &bevy_seedling::firewheel::backend::SimpleStreamConfig,
    ) -> Self::Config {
        CapturingAudioConfig::default()
    }

    fn delay_from_last_process(&self, process_timestamp: Self::Instant) -> Option<Duration> {
        Some(Instant::now().saturating_duration_since(process_timestamp))
    }

    fn start_stream(config: Self::Config) -> Result<(Self, StreamInfo), Self::StartStreamError> {
        let sample_rate = NonZeroU32::new(DEFAULT_SAMPLE_RATE).unwrap();
        let (sender, receiver) = mpsc::channel::<FirewheelProcessor<Self>>();

        const BLOCK_SIZE: usize = 128;
        const CHANNELS: usize = DEFAULT_CHANNELS as usize;

        std::thread::Builder::new()
            .name("unagent-audio-capture".into())
            .spawn(move || {
                let mut processor = match receiver.recv() {
                    Ok(p) => p,
                    Err(_) => return,
                };

                let block_duration =
                    Duration::from_secs_f64(BLOCK_SIZE as f64 / sample_rate.get() as f64);
                let mut output = [0f32; BLOCK_SIZE * CHANNELS];
                let start = Instant::now();
                let mut next_deadline = start;

                loop {
                    let now = Instant::now();

                    processor.process_interleaved(
                        &[],
                        &mut output,
                        BackendProcessInfo {
                            num_in_channels: 0,
                            num_out_channels: CHANNELS,
                            frames: BLOCK_SIZE,
                            process_timestamp: now,
                            duration_since_stream_start: now.saturating_duration_since(start),
                            input_stream_status: StreamStatus::empty(),
                            output_stream_status: StreamStatus::empty(),
                            dropped_frames: 0,
                        },
                    );

                    {
                        let mut guard = config
                            .buffer
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.push_interleaved(&output);
                    }

                    next_deadline += block_duration;
                    let after_process = Instant::now();
                    if let Some(remaining) = next_deadline.checked_duration_since(after_process) {
                        std::thread::sleep(remaining);
                    } else {
                        next_deadline = after_process;
                    }

                    match receiver.try_recv() {
                        Ok(new_processor) => processor = new_processor,
                        Err(TryRecvError::Empty) => {}
                        Err(TryRecvError::Disconnected) => break,
                    }
                }
            })
            .map_err(|_| CapturingAudioError)?;

        Ok((
            Self { processor: sender },
            StreamInfo {
                prev_sample_rate: sample_rate,
                sample_rate,
                sample_rate_recip: 1.0 / sample_rate.get() as f64,
                max_block_frames: NonZeroU32::new(BLOCK_SIZE as u32).unwrap(),
                num_stream_in_channels: 0,
                num_stream_out_channels: CHANNELS as u32,
                declick_frames: NonZeroU32::new(16).unwrap(),
                input_device_id: None,
                output_device_id: "unagent-capture".into(),
                input_to_output_latency_seconds: 0.0,
            },
        ))
    }

    fn set_processor(&mut self, processor: FirewheelProcessor<Self>) {
        let _ = self.processor.send(processor);
    }

    fn poll_status(&mut self) -> Result<(), Self::StreamError> {
        Ok(())
    }
}

/// Export the last `req.seconds` from `buffer` into an OGG file (plus optional WAV and spectrogram).
pub fn export_audio_snap(
    buffer: &AudioCaptureRingBuffer,
    req: &AudioSnapRequest,
) -> Result<AudioSnapResponse, String> {
    let samples = buffer.extract_last_secs(req.seconds);
    export_pcm_snap(&samples, buffer.sample_rate(), buffer.channels(), req)
}

fn validate_ffmpeg_path(label: &str, path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if path.starts_with('-') {
        return Err(format!("{label} must not start with '-': {path}"));
    }
    Ok(())
}

pub(crate) fn export_pcm_snap(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    req: &AudioSnapRequest,
) -> Result<AudioSnapResponse, String> {
    validate_ffmpeg_path("ogg_path", &req.ogg_path)?;
    if let Some(ref wp) = req.wav_path {
        validate_ffmpeg_path("wav_path", wp)?;
    }
    if let Some(ref sp) = req.spectrogram_path {
        validate_ffmpeg_path("spectrogram_path", sp)?;
    }

    let (peak_dbfs, rms_dbfs) = AudioCaptureRingBuffer::compute_stats(samples);
    let non_silent = peak_dbfs > -60.0;
    let frames = if channels > 0 {
        samples.len() / channels as usize
    } else {
        0
    };
    let duration_secs = frames as f32 / sample_rate.max(1) as f32;

    let ogg_path = PathBuf::from(&req.ogg_path);
    ensure_parent_dir(&ogg_path)?;

    let (wav_path, remove_wav_after) = if let Some(ref wp) = req.wav_path {
        let p = PathBuf::from(wp);
        ensure_parent_dir(&p)?;
        (p, false)
    } else {
        let temp_name = format!(
            ".unagent_snap_{}_{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let parent = ogg_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        (parent.join(temp_name), true)
    };

    write_wav_16bit(&wav_path, sample_rate, channels, samples)?;

    let result: Result<(), String> = (|| {
        run_ffmpeg(&[
            "-y",
            "-i",
            &wav_path.to_string_lossy(),
            "-c:a",
            "libvorbis",
            "-q:a",
            "4",
            &req.ogg_path,
        ])?;

        if let Some(ref sp) = req.spectrogram_path {
            ensure_parent_dir(Path::new(sp))?;
            run_ffmpeg(&[
                "-y",
                "-i",
                &wav_path.to_string_lossy(),
                "-lavfi",
                "showspectrumpic=s=1024x512:legend=1",
                sp,
            ])?;
        }

        Ok(())
    })();

    if remove_wav_after {
        let _ = std::fs::remove_file(&wav_path);
    }

    result?;

    Ok(AudioSnapResponse {
        ogg_path: req.ogg_path.clone(),
        spectrogram_path: req.spectrogram_path.clone(),
        wav_path: req.wav_path.clone(),
        duration_secs,
        sample_rate,
        channels,
        peak_dbfs,
        rms_dbfs,
        non_silent,
    })
}

fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {}", parent.display(), e))?;
    }
    Ok(())
}

fn write_wav_16bit(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    samples: &[f32],
) -> Result<(), String> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate * channels as u32 * 2;
    let block_align = channels * 2;

    let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&riff_size.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        let clamped = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let pcm = (clamped * i16::MAX as f32).round() as i16;
        bytes.extend_from_slice(&pcm.to_le_bytes());
    }

    std::fs::write(path, &bytes)
        .map_err(|e| format!("failed to write WAV {}: {}", path.display(), e))
}

fn run_ffmpeg(args: &[&str]) -> Result<(), String> {
    let output = Command::new("ffmpeg")
        .args(args)
        .output()
        .map_err(|e| format!("failed to execute ffmpeg: {}", e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffmpeg exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_wrap_around_preserves_chronological_order() {
        // 4 frames * 2 channels = 8 samples capacity
        let mut buf = AudioCaptureRingBuffer::new(4, 2, 1.0);
        // Push 6 frames (12 samples): wraps around once
        let input: Vec<f32> = (0..12).map(|i| i as f32).collect();
        buf.push_interleaved(&input);

        // Last 1.0 second = 4 frames = 8 samples: [4, 5, 6, 7, 8, 9, 10, 11]
        let last_full = buf.extract_last_secs(1.0);
        assert_eq!(last_full, vec![4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0]);

        // Last 0.5 seconds = 2 frames = 4 samples: [8, 9, 10, 11]
        let last_half = buf.extract_last_secs(0.5);
        assert_eq!(last_half, vec![8.0, 9.0, 10.0, 11.0]);
    }

    #[test]
    fn compute_stats_silence_and_full_scale() {
        let (peak_sil, rms_sil) = AudioCaptureRingBuffer::compute_stats(&[0.0; 16]);
        assert_eq!(peak_sil, -120.0);
        assert_eq!(rms_sil, -120.0);

        let (peak_const, rms_const) = AudioCaptureRingBuffer::compute_stats(&[1.0; 16]);
        assert!((peak_const - 0.0).abs() < 1e-4);
        assert!((rms_const - 0.0).abs() < 1e-4);

        // Full-scale sine wave over an exact integer number of cycles
        let sine: Vec<f32> = (0..480)
            .map(|i| (2.0 * std::f32::consts::PI * (i as f32) / 48.0).sin())
            .collect();
        let (peak_sine, rms_sine) = AudioCaptureRingBuffer::compute_stats(&sine);
        assert!((peak_sine - 0.0).abs() < 0.01);
        assert!((rms_sine - (-3.0103)).abs() < 0.05);
    }

    #[test]
    fn export_pcm_snap_rejects_dash_prefixed_paths() {
        let base = AudioSnapRequest {
            seconds: 1.0,
            ogg_path: "-bad.ogg".to_string(),
            wav_path: None,
            spectrogram_path: None,
        };
        assert!(export_pcm_snap(&[0.0; 16], 48_000, 1, &base).is_err());

        let bad_wav = AudioSnapRequest {
            ogg_path: "ok.ogg".to_string(),
            wav_path: Some("-bad.wav".to_string()),
            ..base.clone()
        };
        assert!(export_pcm_snap(&[0.0; 16], 48_000, 1, &bad_wav).is_err());

        let bad_spec = AudioSnapRequest {
            ogg_path: "ok.ogg".to_string(),
            spectrogram_path: Some("--bad.png".to_string()),
            ..base
        };
        assert!(export_pcm_snap(&[0.0; 16], 48_000, 1, &bad_spec).is_err());
    }
}
