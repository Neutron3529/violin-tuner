//! Audio input capture built on cpal 0.18.
//!
//! A dedicated worker thread owns the cpal [`cpal::Stream`] (which need not be `Send` on every
//! platform) and keeps it alive until stopped. The real-time data callback only downmixes
//! interleaved channels (`sum / channels`) and pushes mono f32 samples into a bounded
//! lock-free channel; it does not allocate, block or print. When the queue is full, new samples
//! are dropped and counted.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, Sample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use thiserror::Error;

/// Default number of mono f32 samples the capture queue can hold (~0.17 s at 48 kHz).
pub const CAPTURE_QUEUE_CAPACITY: usize = 8_192;

/// Errors raised while enumerating or opening audio input.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AudioError {
    /// No usable input device exists on the system.
    #[error("no audio input device available: {0}")]
    NoInputDevice(String),
    /// A device with the requested name was not found.
    #[error("input device not found: {0}")]
    DeviceNotFound(String),
    /// Opening, configuring or starting the input stream failed.
    #[error("audio stream error: {0}")]
    Stream(String),
    /// The requested sample format is not supported by this build.
    #[error("unsupported audio sample format: {0}")]
    UnsupportedConfig(String),
    /// The audio worker thread could not be started.
    #[error("audio thread error: {0}")]
    Thread(String),
}

/// Summary of one audio input device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Device display name (as printed by `--list-devices` and accepted by `start_capture`).
    pub name: String,
    /// Whether this device is the system default input device.
    pub is_default: bool,
    /// Sample rate of the device's default input configuration, when queryable.
    pub sample_rate_hint: Option<u32>,
}

/// Reader end of the capture queue.
///
/// Obtained from [`CaptureHandle::reader`]; cheap to clone and safe to move to the pipeline
/// thread. [`CaptureReader::drain_into`] never blocks.
#[derive(Debug, Clone)]
pub struct CaptureReader {
    rx: Receiver<f32>,
    disconnected: bool,
}

impl CaptureReader {
    /// Non-blocking drain: append every currently queued sample to `out` and return how many
    /// samples were appended.
    ///
    /// Returns `0` for an empty queue. Once all producers have gone away, [`Self::is_disconnected`]
    /// turns `true`.
    pub fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        let mut count = 0;
        loop {
            match self.rx.try_recv() {
                Ok(sample) => {
                    out.push(sample);
                    count += 1;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.disconnected = true;
                    break;
                }
            }
        }
        count
    }

    /// Whether the producer side has vanished and the queue is drained.
    pub fn is_disconnected(&self) -> bool {
        self.disconnected
    }
}

/// Handle to a running capture stream.
///
/// Dropping or calling [`CaptureHandle::stop`] asks the worker thread to release the cpal
/// stream and join it. A [`CaptureReader`] obtained through [`CaptureHandle::reader`] lets the
/// pipeline thread drain mono samples without blocking.
#[derive(Debug)]
pub struct CaptureHandle {
    sample_rate: u32,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    err_rx: Receiver<AudioError>,
    reader: CaptureReader,
    worker_thread: thread::Thread,
    worker: Option<JoinHandle<()>>,
}

impl CaptureHandle {
    /// The sample rate (Hz) of the opened input stream.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Create a new reader for the capture queue.
    ///
    /// Intended for a single pipeline thread; the channel is shared by all clones.
    pub fn reader(&self) -> CaptureReader {
        self.reader.clone()
    }

    /// Number of samples dropped because the queue was full.
    pub fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Non-blocking check for a stream error reported by cpal; returns the oldest pending one.
    pub fn take_error(&self) -> Option<AudioError> {
        self.err_rx.try_recv().ok()
    }

    /// Ask the worker thread to stop the stream and join it. Idempotent.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker_thread.unpark();
        if let Some(join) = self.worker.take() {
            let _ = join.join();
        }
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Internal record used to merge the system default input device into an enumerated list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceRecord {
    name: String,
    id: Option<String>,
    sample_rate_hint: Option<u32>,
    is_default: bool,
}

impl DeviceRecord {
    /// Capture the display name, device id and default input sample rate of one cpal device.
    fn from_device(device: &Device) -> Self {
        Self {
            name: device_name(device),
            id: device.id().ok().map(|id| id.to_string()),
            sample_rate_hint: device.default_input_config().ok().map(|c| c.sample_rate()),
            is_default: false,
        }
    }

    fn into_info(self) -> DeviceInfo {
        DeviceInfo {
            name: self.name,
            is_default: self.is_default,
            sample_rate_hint: self.sample_rate_hint,
        }
    }
}

/// Merge the system default input device into the enumerated device records.
///
/// When a default device exists, exactly one entry is marked `is_default = true`. An enumerated
/// entry with the same display name (or, failing that, the same device id) is marked in place;
/// otherwise a new entry named after the default device is appended. No duplicate default entry
/// is created, and every other entry is left with `is_default = false`.
fn merge_default_device(
    mut enumerated: Vec<DeviceRecord>,
    default: Option<DeviceRecord>,
) -> Vec<DeviceRecord> {
    for device in &mut enumerated {
        device.is_default = false;
    }
    let Some(default) = default else {
        return enumerated;
    };

    let matched = enumerated
        .iter()
        .position(|device| device.name == default.name)
        .or_else(|| {
            default.id.as_deref().and_then(|id| {
                enumerated
                    .iter()
                    .position(|device| device.id.as_deref() == Some(id))
            })
        });
    if let Some(index) = matched {
        enumerated[index].is_default = true;
    } else {
        enumerated.push(DeviceRecord {
            is_default: true,
            ..default
        });
    }
    enumerated
}

/// Keep only the device records that are listable to the user.
///
/// Every record reporting a known default input sample rate is kept, and the system default
/// entry is always kept even when its sample rate hint is unknown. Records that are neither
/// default nor report a sample rate hint are dropped. Relative order is preserved.
fn retain_listable_devices(records: Vec<DeviceRecord>) -> Vec<DeviceRecord> {
    records
        .into_iter()
        .filter(|record| record.is_default || record.sample_rate_hint.is_some())
        .collect()
}

/// Enumerate available audio input devices.
///
/// The returned list reflects the system default input device: when the default's reported name
/// is not present among the enumerated devices, an entry with `is_default = true` is appended.
/// Only the default entry and non-default entries with a known sample rate hint are listed;
/// non-default devices whose sample rate cannot be queried are filtered out.
pub fn input_devices() -> Result<Vec<DeviceInfo>, AudioError> {
    let host = cpal::default_host();
    let default = host
        .default_input_device()
        .map(|device| DeviceRecord::from_device(&device));
    let devices = host
        .input_devices()
        .map_err(|e| AudioError::Stream(format!("failed to enumerate input devices: {e}")))?;
    let enumerated = devices
        .map(|device| DeviceRecord::from_device(&device))
        .collect();
    Ok(
        retain_listable_devices(merge_default_device(enumerated, default))
            .into_iter()
            .map(DeviceRecord::into_info)
            .collect(),
    )
}

/// Name of the system default input device, or `None` when there is none.
pub fn default_input_device_name() -> Result<Option<String>, AudioError> {
    let host = cpal::default_host();
    Ok(host.default_input_device().map(|d| device_name(&d)))
}

/// Open `device_name` (or the system default input when `None`) and start capturing.
///
/// Returns the [`CaptureHandle`] and the actual sample rate of the opened stream. When the
/// device cannot be found or opened, a clear [`AudioError`] is returned instead of panicking.
pub fn start_capture(device_name: Option<&str>) -> Result<(CaptureHandle, u32), AudioError> {
    let requested = device_name.map(str::to_owned);
    let (init_tx, init_rx) = bounded::<Result<u32, AudioError>>(1);
    let (audio_tx, audio_rx) = bounded::<f32>(CAPTURE_QUEUE_CAPACITY);
    let (err_tx, err_rx) = bounded::<AudioError>(8);
    let stop = Arc::new(AtomicBool::new(false));
    let dropped = Arc::new(AtomicU64::new(0));

    let stop_worker = Arc::clone(&stop);
    let dropped_worker = Arc::clone(&dropped);
    let join = thread::Builder::new()
        .name("tuner-audio".to_owned())
        .spawn(move || {
            worker_main(
                requested,
                audio_tx,
                err_tx,
                stop_worker,
                dropped_worker,
                init_tx,
            );
        })
        .map_err(|e| AudioError::Thread(format!("failed to spawn audio thread: {e}")))?;
    let worker_thread = join.thread().clone();

    let init = init_rx
        .recv()
        .map_err(|_| AudioError::Stream("audio thread closed before initialisation".to_owned()))?;
    let sample_rate = match init {
        Ok(sr) => sr,
        Err(e) => {
            let _ = join.join();
            return Err(e);
        }
    };

    Ok((
        CaptureHandle {
            sample_rate,
            stop,
            dropped,
            err_rx,
            reader: CaptureReader {
                rx: audio_rx,
                disconnected: false,
            },
            worker_thread,
            worker: Some(join),
        },
        sample_rate,
    ))
}

/// Worker thread body: open the stream, report readiness, hold the stream until stopped.
fn worker_main(
    requested: Option<String>,
    audio_tx: Sender<f32>,
    err_tx: Sender<AudioError>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    init_tx: Sender<Result<u32, AudioError>>,
) {
    let opened = open_capture(requested.as_deref(), audio_tx, err_tx, dropped);
    match opened {
        Ok((stream, sample_rate)) => {
            let _ = init_tx.try_send(Ok(sample_rate));
            while !stop.load(Ordering::Relaxed) {
                thread::park_timeout(Duration::from_millis(100));
            }
            // Dropping the stream stops the callback worker thread joined in its Drop.
            drop(stream);
        }
        Err(e) => {
            let _ = init_tx.try_send(Err(e));
        }
    }
}

/// Whether `requested` asks for the system default input device: the literal name `default`
/// (case-insensitive) or the default device's reported name (case-insensitive).
fn is_default_device_request(requested: &str, default_name: Option<&str>) -> bool {
    let requested_lower = requested.to_lowercase();
    requested_lower == "default"
        || default_name.is_some_and(|name| name.to_lowercase() == requested_lower)
}

/// Resolve the requested device or the system default input device.
fn resolve_input_device(host: &cpal::Host, requested: Option<&str>) -> Result<Device, AudioError> {
    match requested {
        Some(name) => {
            let default_device = host.default_input_device();
            let default_name = default_device.as_ref().map(device_name);
            if is_default_device_request(name, default_name.as_deref())
                && let Some(device) = default_device
            {
                return Ok(device);
            }

            let devices = host.input_devices().map_err(|e| {
                AudioError::Stream(format!("failed to enumerate input devices: {e}"))
            })?;
            let mut exact: Option<Device> = None;
            let mut loose: Option<Device> = None;
            let mut all_names = Vec::new();
            for device in devices {
                let dname = device_name(&device);
                all_names.push(dname.clone());
                if dname == name {
                    exact = Some(device);
                    break;
                }
                if loose.is_none()
                    && (dname.to_lowercase().contains(&name.to_lowercase())
                        || name.to_lowercase().contains(&dname.to_lowercase()))
                {
                    loose = Some(device);
                }
            }
            if let Some(d) = exact.or(loose) {
                return Ok(d);
            }

            let mut available = all_names;
            if let Some(default_name) = default_name
                && !available.iter().any(|existing| existing == &default_name)
            {
                available.push(default_name);
            }
            if available.is_empty() {
                return Err(AudioError::NoInputDevice(format!(
                    "no input devices found while looking for '{name}'"
                )));
            }
            Err(AudioError::DeviceNotFound(format!(
                "{name} (available input devices: {})",
                available.join(", ")
            )))
        }
        None => {
            if let Some(d) = host.default_input_device() {
                return Ok(d);
            }
            let mut devices = host.input_devices().map_err(|e| {
                AudioError::Stream(format!("failed to enumerate input devices: {e}"))
            })?;
            devices.next().ok_or_else(|| {
                AudioError::NoInputDevice(
                    "no audio input device is available on this system".to_owned(),
                )
            })
        }
    }
}

/// Human-readable device name: description name when available, otherwise the device id.
fn device_name(device: &Device) -> String {
    match device.description() {
        Ok(d) => d.name().to_owned(),
        Err(_) => format!(
            "<unknown device: {}>",
            device.id().map(|id| id.to_string()).unwrap_or_default()
        ),
    }
}

/// Whether this build can convert the sample format to f32.
fn format_supported(f: SampleFormat) -> bool {
    use SampleFormat::*;
    matches!(
        f,
        F32 | F64 | I8 | U8 | I16 | U16 | I24 | U24 | I32 | U32 | I64 | U64
    )
}

/// Preference score for a sample format (higher is better).
fn format_score(f: SampleFormat) -> i32 {
    use SampleFormat::*;
    match f {
        F32 => 100,
        F64 => 70,
        I16 => 60,
        U16 => 55,
        I24 => 50,
        I32 => 45,
        U32 => 40,
        U64 => 30,
        I8 => 25,
        U8 => 20,
        _ => -1000,
    }
}

/// Pick the best available input configuration: prefer F32, 48 kHz, and 1-2 channels.
///
/// Falls back to the device default configuration when enumeration yields nothing usable.
fn choose_input_config(device: &Device) -> Result<SupportedStreamConfig, AudioError> {
    if let Ok(default_cfg) = device.default_input_config()
        && default_cfg.sample_format() == SampleFormat::F32
        && default_cfg.sample_rate() == 48_000
        && default_cfg.channels() > 0
        && default_cfg.channels() <= 2
    {
        return Ok(default_cfg);
    }

    let mut best: Option<(i32, SupportedStreamConfig)> = None;
    if let Ok(ranges) = device.supported_input_configs() {
        for range in ranges {
            let format = range.sample_format();
            if !format_supported(format) || range.channels() == 0 {
                continue;
            }
            let cfg = range
                .try_with_standard_sample_rate()
                .unwrap_or_else(|| range.with_max_sample_rate());
            let mut score = format_score(format);
            if cfg.sample_rate() == 48_000 {
                score += 40;
            } else if cfg.sample_rate() == 44_100 {
                score += 20;
            }
            match cfg.channels() {
                1 => score += 20,
                2 => score += 10,
                other => score -= other as i32 * 4,
            }
            if best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, cfg));
            }
        }
    }
    if let Some((_, cfg)) = best {
        return Ok(cfg);
    }

    match device.default_input_config() {
        Ok(cfg) if format_supported(cfg.sample_format()) && cfg.channels() > 0 => Ok(cfg),
        Ok(cfg) => Err(AudioError::UnsupportedConfig(format!(
            "{} channel(s), {} Hz, format {}",
            cfg.channels(),
            cfg.sample_rate(),
            cfg.sample_format()
        ))),
        Err(e) => Err(AudioError::Stream(format!(
            "no usable input configuration for '{}': {e}",
            device_name(device)
        ))),
    }
}

/// Build the input stream for the chosen sample format, with a downmixing real-time callback.
fn open_capture(
    requested: Option<&str>,
    audio_tx: Sender<f32>,
    err_tx: Sender<AudioError>,
    dropped: Arc<AtomicU64>,
) -> Result<(cpal::Stream, u32), AudioError> {
    let host = cpal::default_host();
    let device = resolve_input_device(&host, requested)?;
    let cfg = choose_input_config(&device)?;
    let sample_rate = cfg.sample_rate();
    let channels = cfg.channels() as usize;
    if channels == 0 {
        return Err(AudioError::Stream(format!(
            "device '{}' reported zero channels",
            device_name(&device)
        )));
    }
    let stream_config = cfg.config();
    let sample_format = cfg.sample_format();

    let stream = build_stream(
        &device,
        stream_config,
        sample_format,
        channels,
        audio_tx,
        dropped,
        err_tx,
    )
    .map_err(|e| {
        AudioError::Stream(format!(
            "failed to open input stream on '{}': {e}",
            device_name(&device)
        ))
    })?;

    stream.play().map_err(|e| {
        AudioError::Stream(format!(
            "failed to start input stream on '{}': {e}",
            device_name(&device)
        ))
    })?;

    Ok((stream, sample_rate))
}

/// Dispatch to a typed `build_input_stream` call for the selected sample format.
fn build_stream(
    device: &Device,
    config: StreamConfig,
    format: SampleFormat,
    channels: usize,
    audio_tx: Sender<f32>,
    dropped: Arc<AtomicU64>,
    err_tx: Sender<AudioError>,
) -> Result<cpal::Stream, cpal::Error> {
    fn error_callback(tx: Sender<AudioError>) -> impl FnMut(cpal::Error) + Send + 'static {
        move |err: cpal::Error| {
            // Rare error path: report the error kind text through a non-blocking channel.
            let _ = tx.try_send(AudioError::Stream(err.to_string()));
        }
    }

    macro_rules! build {
        ($ty:ty) => {{
            let tx = audio_tx.clone();
            let cb = downmix_callback::<$ty>(tx, dropped.clone(), channels);
            device.build_input_stream::<$ty, _, _>(config, cb, error_callback(err_tx.clone()), None)
        }};
    }

    use SampleFormat::*;
    match format {
        F32 => build!(f32),
        F64 => build!(f64),
        I8 => build!(i8),
        U8 => build!(u8),
        I16 => build!(i16),
        U16 => build!(u16),
        I24 => build!(cpal::I24),
        U24 => build!(cpal::U24),
        I32 => build!(i32),
        U32 => build!(u32),
        I64 => build!(i64),
        U64 => build!(u64),
        other => Err(cpal::Error::with_message(
            cpal::ErrorKind::UnsupportedConfig,
            format!("sample format '{other:?}' is not supported by tuner-core"),
        )),
    }
}

/// Real-time callback: downmix each interleaved frame to mono (`sum / channels`) and push it
/// into the bounded queue. No allocation, no blocking, no printing.
fn downmix_callback<T>(
    tx: Sender<f32>,
    dropped: Arc<AtomicU64>,
    channels: usize,
) -> impl FnMut(&[T], &cpal::InputCallbackInfo) + Send + 'static
where
    T: SizedSample,
    f32: cpal::FromSample<T>,
{
    move |data: &[T], _info: &cpal::InputCallbackInfo| {
        push_downmixed(data, channels, &tx, &dropped);
    }
}

/// Downmix interleaved frames to mono (`sum / channels`), pushing each frame into the bounded
/// queue; overflows drop the remaining frames and add them to `dropped`.
///
/// Kept separate so unit tests can exercise the exact real-time path without constructing a
/// cpal `InputCallbackInfo`.
fn push_downmixed<T>(data: &[T], channels: usize, tx: &Sender<f32>, dropped: &AtomicU64)
where
    T: SizedSample,
    f32: cpal::FromSample<T>,
{
    let ch = channels.max(1);
    let total_frames = data.len() / ch;
    if total_frames == 0 {
        return;
    }
    let ch_f = ch as f32;
    for (frame_idx, frame) in data.chunks_exact(ch).enumerate() {
        let mut sum = 0.0_f32;
        for &sample in frame {
            sum += Sample::to_sample::<f32>(sample);
        }
        let mono = sum / ch_f;
        match tx.try_send(mono) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                // Count all frames that could not be enqueued, then bail out of this callback.
                let lost = (total_frames - frame_idx) as u64;
                dropped.fetch_add(lost, Ordering::Relaxed);
                return;
            }
            Err(TrySendError::Disconnected(_)) => {
                // Reader is gone; nothing useful left to do.
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drain every queued sample without blocking.
    fn drain(rx: &Receiver<f32>) -> Vec<f32> {
        let mut out = Vec::new();
        while let Ok(sample) = rx.try_recv() {
            out.push(sample);
        }
        out
    }

    #[test]
    fn push_downmixed_averages_channels() {
        let (tx, rx) = bounded::<f32>(16);
        let dropped = AtomicU64::new(0);

        push_downmixed::<f32>(&[1.0, -1.0, 0.5], 1, &tx, &dropped);
        let out = drain(&rx);
        assert_eq!(out.len(), 3);
        assert!((out[0] - 1.0).abs() < 1e-9);
        assert!((out[1] + 1.0).abs() < 1e-9);
        assert!((out[2] - 0.5).abs() < 1e-9);

        // Interleaved stereo: (1.0, 0.0) and (-0.5, -0.5).
        push_downmixed::<f32>(&[1.0, 0.0, -0.5, -0.5], 2, &tx, &dropped);
        let out = drain(&rx);
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.5).abs() < 1e-9);
        assert!((out[1] + 0.5).abs() < 1e-9);

        // Integer samples convert to normalized f32, then average.
        push_downmixed::<i16>(&[i16::MAX, i16::MAX], 2, &tx, &dropped);
        let out = drain(&rx);
        assert_eq!(out.len(), 1);
        assert!(out[0] > 0.99 && out[0] <= 1.0);
        assert_eq!(dropped.load(Ordering::Relaxed), 0);

        // A trailing partial frame is ignored; zero-length input is a no-op.
        push_downmixed::<f32>(&[1.0, 2.0, 3.0], 2, &tx, &dropped);
        assert_eq!(drain(&rx), vec![1.5]);
        push_downmixed::<f32>(&[], 2, &tx, &dropped);
        assert!(drain(&rx).is_empty());
    }

    #[test]
    fn push_downmixed_counts_overflow_and_never_blocks() {
        let (tx, rx) = bounded::<f32>(2);
        let dropped = AtomicU64::new(0);

        // Four stereo frames -> four mono samples; only two fit, the remaining two are dropped.
        push_downmixed::<f32>(&[1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0], 2, &tx, &dropped);
        assert_eq!(dropped.load(Ordering::Relaxed), 2);

        // While the queue stays full, a new callback simply counts its frames as dropped.
        push_downmixed::<f32>(&[5.0, 5.0, 6.0, 6.0], 2, &tx, &dropped);
        assert_eq!(dropped.load(Ordering::Relaxed), 4);
        assert_eq!(drain(&rx), vec![1.0, 2.0]);
    }

    #[test]
    fn push_downmixed_stops_when_reader_is_gone() {
        let (tx, rx) = bounded::<f32>(4);
        let dropped = AtomicU64::new(0);
        drop(rx);
        push_downmixed::<f32>(&[1.0, 2.0, 3.0], 1, &tx, &dropped);
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn capture_reader_pop_batch_and_disconnect() {
        let (tx, rx) = bounded::<f32>(4);
        let mut reader = CaptureReader {
            rx,
            disconnected: false,
        };
        let mut out = Vec::new();
        assert_eq!(reader.drain_into(&mut out), 0);
        assert!(!reader.is_disconnected());

        tx.try_send(1.0).unwrap();
        tx.try_send(2.0).unwrap();
        tx.try_send(3.0).unwrap();
        assert_eq!(reader.drain_into(&mut out), 3);
        assert_eq!(out, vec![1.0, 2.0, 3.0]);

        drop(tx);
        assert_eq!(reader.drain_into(&mut out), 0);
        assert!(reader.is_disconnected());
    }

    #[test]
    fn capture_types_are_thread_friendly() {
        fn assert_reader_bounds<T: Send + Sync + Clone>() {}
        fn assert_send<T: Send>() {}
        assert_reader_bounds::<CaptureReader>();
        assert_send::<CaptureHandle>();
    }

    #[test]
    fn default_input_device_name_does_not_panic() {
        // May be Ok(None) or an error on headless systems without an input source.
        match default_input_device_name() {
            Ok(Some(name)) => assert!(!name.is_empty()),
            Ok(None) => {}
            Err(_) => {}
        }
    }

    #[test]
    fn input_devices_enumerate_without_panic() {
        match input_devices() {
            Ok(devices) => {
                for d in &devices {
                    assert!(!d.name.is_empty());
                    assert!(d.is_default || d.sample_rate_hint.is_some());
                }
                assert!(devices.iter().filter(|d| d.is_default).count() <= 1);
            }
            Err(_) => {
                // No audio subsystem in the test environment is tolerated.
            }
        }
    }

    fn record(name: &str, id: Option<&str>, hint: Option<u32>) -> DeviceRecord {
        DeviceRecord {
            name: name.to_owned(),
            id: id.map(str::to_owned),
            sample_rate_hint: hint,
            is_default: false,
        }
    }

    #[test]
    fn merge_default_appends_when_name_absent() {
        let enumerated = vec![
            record(
                "HD-Audio Generic, ALC274 Analog",
                Some("alsa:CARD=0,DEV=0"),
                Some(48_000),
            ),
            record("PipeWire Sound Server", Some("alsa:pipewire"), Some(48_000)),
        ];
        let default = record("Default Audio Device", Some("alsa:default"), Some(48_000));
        let merged = merge_default_device(enumerated, Some(default));
        let infos: Vec<DeviceInfo> = merged.into_iter().map(DeviceRecord::into_info).collect();

        assert_eq!(infos.len(), 3);
        assert_eq!(infos[0].name, "HD-Audio Generic, ALC274 Analog");
        assert!(!infos[0].is_default);
        assert_eq!(infos[1].name, "PipeWire Sound Server");
        assert!(!infos[1].is_default);
        assert_eq!(infos[2].name, "Default Audio Device");
        assert!(infos[2].is_default);
        assert_eq!(infos[2].sample_rate_hint, Some(48_000));
        assert_eq!(infos.iter().filter(|d| d.is_default).count(), 1);
        assert_eq!(
            infos
                .iter()
                .filter(|d| d.name == "Default Audio Device")
                .count(),
            1
        );
    }

    #[test]
    fn merge_default_marks_existing_same_name_without_duplicate() {
        let enumerated = vec![
            record("Default Audio Device", Some("alsa:default"), Some(48_000)),
            record(
                "HD-Audio Generic, ALC274 Analog",
                Some("alsa:CARD=0,DEV=0"),
                Some(48_000),
            ),
        ];
        let default = record("Default Audio Device", Some("alsa:default"), Some(48_000));
        let merged = merge_default_device(enumerated, Some(default));

        assert_eq!(merged.len(), 2);
        assert!(merged[0].is_default);
        assert!(!merged[1].is_default);
        assert_eq!(merged.iter().filter(|d| d.is_default).count(), 1);
        assert_eq!(
            merged
                .iter()
                .filter(|d| d.name == "Default Audio Device")
                .count(),
            1
        );
    }

    #[test]
    fn merge_default_marks_only_one_of_duplicate_names() {
        let enumerated = vec![
            record("HD-Audio Generic, ALC274 Analog", Some("alsa:hw0"), None),
            record("HD-Audio Generic, ALC274 Analog", Some("alsa:hw1"), None),
            record("PipeWire Sound Server", Some("alsa:pipewire"), Some(48_000)),
        ];
        let default = record(
            "HD-Audio Generic, ALC274 Analog",
            Some("alsa:hw0"),
            Some(48_000),
        );
        let merged = merge_default_device(enumerated, Some(default));

        assert_eq!(merged.len(), 3);
        assert_eq!(
            merged.iter().filter(|d| d.is_default).count(),
            1,
            "duplicate names must not receive multiple default markers"
        );
        assert!(merged.iter().any(|d| d.is_default));
    }

    #[test]
    fn merge_default_matches_by_id_when_name_differs() {
        let enumerated = vec![
            record("Local default PCM", Some("alsa:default"), Some(48_000)),
            record("PipeWire Sound Server", Some("alsa:pipewire"), Some(48_000)),
        ];
        let default = record("Default Audio Device", Some("alsa:default"), Some(48_000));
        let merged = merge_default_device(enumerated, Some(default));

        assert_eq!(merged.len(), 2);
        assert!(merged[0].is_default);
        assert!(!merged[1].is_default);
        assert_eq!(merged.iter().filter(|d| d.is_default).count(), 1);
    }

    #[test]
    fn merge_default_without_default_clears_markers() {
        let enumerated = vec![
            DeviceRecord {
                is_default: true,
                ..record("PipeWire Sound Server", None, Some(48_000))
            },
            record("HD-Audio Generic, ALC274 Analog", None, Some(48_000)),
        ];
        let merged = merge_default_device(enumerated, None);
        assert_eq!(merged.len(), 2);
        assert!(merged.iter().all(|d| !d.is_default));
    }

    #[test]
    fn retain_listable_keeps_default_without_sample_rate_hint() {
        let records = vec![
            DeviceRecord {
                is_default: true,
                ..record("Default Audio Device", Some("alsa:default"), None)
            },
            record(
                "HD-Audio Generic, ALC274 Analog",
                Some("alsa:hw0"),
                Some(48_000),
            ),
            record("PipeWire Sound Server", Some("alsa:pipewire"), Some(48_000)),
        ];
        let filtered = retain_listable_devices(records);

        assert_eq!(filtered.len(), 3);
        assert_eq!(filtered[0].name, "Default Audio Device");
        assert!(filtered[0].is_default);
        assert_eq!(filtered[0].sample_rate_hint, None);
        assert_eq!(filtered[1].name, "HD-Audio Generic, ALC274 Analog");
        assert_eq!(filtered[2].name, "PipeWire Sound Server");
    }

    #[test]
    fn retain_listable_drops_non_default_unknown_and_keeps_known_in_order() {
        let records = vec![
            record("Discard all samples", Some("alsa:snoop"), Some(48_000)),
            record("HD-Audio Generic, ALC274 Analog", Some("alsa:hw0"), None),
            record("JACK", Some("alsa:jack"), Some(48_000)),
            record("HD-Audio Generic, ACC2X", Some("alsa:hw1"), None),
            DeviceRecord {
                is_default: true,
                ..record("Default Audio Device", Some("alsa:default"), Some(48_000))
            },
        ];
        let filtered = retain_listable_devices(records);
        let names: Vec<&str> = filtered.iter().map(|r| r.name.as_str()).collect();

        assert_eq!(
            names,
            vec!["Discard all samples", "JACK", "Default Audio Device"]
        );
        assert!(filtered[2].is_default);
        assert_eq!(filtered[2].sample_rate_hint, Some(48_000));
        assert_eq!(filtered.iter().filter(|r| r.is_default).count(), 1);
    }

    #[test]
    fn retain_listable_after_merge_filters_unknown_non_defaults() {
        let enumerated = vec![
            record("HD-Audio Generic, ALC274 Analog", Some("alsa:hw0"), None),
            record(
                "HD-Audio Generic, ALC274 Analog",
                Some("alsa:hw1"),
                Some(48_000),
            ),
            record("PipeWire Sound Server", Some("alsa:pipewire"), Some(48_000)),
            record("JACK", Some("alsa:jack"), None),
        ];
        let default = record("Default Audio Device", Some("alsa:default"), None);
        let merged = merge_default_device(enumerated, Some(default));
        assert_eq!(merged.iter().filter(|r| r.is_default).count(), 1);

        let filtered = retain_listable_devices(merged);
        let names: Vec<&str> = filtered.iter().map(|r| r.name.as_str()).collect();

        assert_eq!(
            names,
            vec![
                "HD-Audio Generic, ALC274 Analog",
                "PipeWire Sound Server",
                "Default Audio Device"
            ]
        );
        assert!(
            filtered
                .iter()
                .all(|r| r.is_default || r.sample_rate_hint.is_some())
        );
        assert_eq!(
            filtered
                .iter()
                .filter(|r| r.sample_rate_hint.is_none())
                .count(),
            1
        );
        assert!(filtered[2].is_default);
        assert_eq!(filtered[2].sample_rate_hint, None);
        assert_eq!(filtered.iter().filter(|r| r.is_default).count(), 1);
    }

    #[test]
    fn retain_listable_after_merge_keeps_marked_default_without_hint() {
        let enumerated = vec![
            record("Default Audio Device", Some("alsa:default"), None),
            record("PipeWire Sound Server", Some("alsa:pipewire"), Some(48_000)),
            record("JACK", Some("alsa:jack"), None),
            record(
                "HD-Audio Generic, ALC274 Analog",
                Some("alsa:hw0"),
                Some(48_000),
            ),
        ];
        let default = record("Default Audio Device", Some("alsa:default"), None);
        let merged = merge_default_device(enumerated, Some(default));
        assert_eq!(merged.iter().filter(|r| r.is_default).count(), 1);

        let filtered = retain_listable_devices(merged);
        let names: Vec<&str> = filtered.iter().map(|r| r.name.as_str()).collect();

        assert_eq!(
            names,
            vec![
                "Default Audio Device",
                "PipeWire Sound Server",
                "HD-Audio Generic, ALC274 Analog"
            ]
        );
        assert!(filtered[0].is_default);
        assert_eq!(filtered[0].sample_rate_hint, None);
        assert!(
            filtered
                .iter()
                .all(|r| r.is_default || r.sample_rate_hint.is_some())
        );
        assert_eq!(filtered.iter().filter(|r| r.is_default).count(), 1);
    }

    #[test]
    fn default_device_request_matches_name_case_insensitively() {
        for requested in ["default", "Default", "DEFAULT", "dEfAuLt"] {
            assert!(is_default_device_request(requested, None));
            assert!(is_default_device_request(requested, Some("Some Input")));
        }
        for requested in [
            "Default Audio Device",
            "default audio device",
            "DEFAULT AUDIO DEVICE",
        ] {
            assert!(is_default_device_request(
                requested,
                Some("Default Audio Device")
            ));
        }
        assert!(!is_default_device_request(
            "HD-Audio Generic, ALC274 Analog",
            Some("Default Audio Device")
        ));
        assert!(!is_default_device_request(
            "def",
            Some("Default Audio Device")
        ));
        assert!(!is_default_device_request(
            "Default Audio Device Extra",
            Some("Default Audio Device")
        ));
        assert!(!is_default_device_request("Default Audio Device", None));
        assert!(!is_default_device_request("PipeWire Sound Server", None));
    }

    #[test]
    fn nonexistent_device_reports_error() {
        // A wildly unique name can never match a real device.
        match start_capture(Some("tuner-core-definitely-no-such-device-9f3a")) {
            Err(AudioError::DeviceNotFound(_)) | Err(AudioError::NoInputDevice(_)) => {}
            // A host without any working audio subsystem may fail earlier during enumeration.
            Err(AudioError::Stream(_)) => {}
            Err(other) => panic!("unexpected error variant: {other:?}"),
            Ok((mut handle, _sr)) => {
                // Some exotic system matched loosely; make sure cleanup works.
                handle.stop();
            }
        }
    }

    #[test]
    #[ignore = "requires a live audio input device"]
    fn live_capture_smoke() {
        let (mut handle, sample_rate) = start_capture(None).expect("expected an input device");
        assert!(sample_rate > 0);
        let mut reader = handle.reader();
        std::thread::sleep(Duration::from_millis(150));
        let mut buf = Vec::new();
        let _ = reader.drain_into(&mut buf);
        let _ = handle.dropped_samples();
        let _ = handle.take_error();
        handle.stop();
    }
}
