//! Background bridge: audio capture -> `TunerEngine` pipeline -> UI subscription.
//!
//! The pipeline thread owns the [`CaptureHandle`], drains the non-blocking capture reader,
//! feeds [`TunerEngine::push_samples`] and publishes the latest state into a shared
//! latest-wins slot. The UI subscription waits on that slot and yields
//! [`crate::app::Message`] values.

use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use iced::futures::SinkExt;
use iced::futures::StreamExt;
use iced::futures::stream::BoxStream;
use tuner_core::{
    AudioError, CAPTURE_QUEUE_CAPACITY, CaptureHandle, CaptureReader, TunerConfig, TunerEngine,
    start_capture,
};

use crate::app::Message;

/// Latest-wins slot pairing one producer and one consumer.
///
/// Publishing overwrites any unconsumed value, so the UI always receives the newest state
/// without accumulating stale entries. Waiting is blocking, which is acceptable because the
/// stream runs on the `thread-pool` executor's worker thread, never on the audio callback.
#[derive(Debug)]
struct Slot {
    state: Mutex<SlotState>,
    ready: Condvar,
}

#[derive(Debug, Default)]
struct SlotState {
    latest: Option<Message>,
    closed: bool,
}

impl Slot {
    fn new() -> Self {
        Self {
            state: Mutex::new(SlotState::default()),
            ready: Condvar::new(),
        }
    }

    fn publish(&self, message: Message) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.latest = Some(message);
        drop(guard);
        self.ready.notify_one();
    }

    fn close(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        drop(guard);
        self.ready.notify_all();
    }

    fn wait_next(&self) -> Option<Message> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(message) = guard.latest.take() {
                return Some(message);
            }
            if guard.closed {
                return None;
            }
            guard = self.ready.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Cloneable handle to the shared UI event slot.
///
/// Implements [`Hash`] by identity so it can be used as the data of
/// [`iced::Subscription::run_with`].
#[derive(Debug, Clone)]
pub struct BridgeSource {
    slot: Arc<Slot>,
}

impl BridgeSource {
    fn new() -> Self {
        Self {
            slot: Arc::new(Slot::new()),
        }
    }

    /// Blocks until the next message is available, or `None` once the bridge has closed.
    fn next_message(&self) -> Option<Message> {
        self.slot.wait_next()
    }
}

impl Hash for BridgeSource {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.slot) as usize).hash(state);
    }
}

/// Builds the stream that forwards bridge messages to the UI.
///
/// Intended to be passed to [`iced::Subscription::run_with`]. The stream ends when the
/// pipeline thread closes the slot (capture stopped or disconnected).
pub fn subscription_stream(source: &BridgeSource) -> BoxStream<'static, Message> {
    let source = source.clone();
    let stream = iced::stream::channel(16, async move |mut output| {
        while let Some(message) = source.next_message() {
            if output.send(message).await.is_err() {
                break;
            }
        }
    });
    stream.boxed()
}

/// Handle to the running pipeline thread; stops cleanly when dropped.
pub struct Bridge {
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    source: BridgeSource,
    commands: Sender<BridgeCommand>,
}

/// Commands sent from the UI thread to the pipeline thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum BridgeCommand {
    /// Update the A4 reference frequency (Hz) without reopening audio capture.
    SetA4(f64),
}

/// Backlog capacity for UI-to-pipeline commands; clicks are rare and the pipeline drains
/// every iteration.
const COMMAND_CAPACITY: usize = 16;

/// Sends a UI command to the pipeline thread, mapping a closed channel to an error string.
fn send_command(commands: &Sender<BridgeCommand>, command: BridgeCommand) -> Result<(), String> {
    commands
        .send(command)
        .map_err(|error| format!("failed to send command to pipeline thread: {error}"))
}

impl Bridge {
    /// Clone of the shared slot handle used by the UI subscription.
    pub fn source(&self) -> BridgeSource {
        self.source.clone()
    }

    /// Signals the pipeline thread to stop and waits for it to finish.
    ///
    /// Idempotent. The pipeline thread joins the audio worker via [`CaptureHandle::stop`] or
    /// its `Drop` impl before returning.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    /// Requests a new A4 reference frequency on the running pipeline thread.
    ///
    /// Only pitch mapping changes; audio capture, the analyzer and peak-hold state stay
    /// intact. Returns an error string when the pipeline command channel is closed.
    pub fn set_reference(&self, a4_hz: f64) -> Result<(), String> {
        send_command(&self.commands, BridgeCommand::SetA4(a4_hz))
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Maximum number of capture-start attempts before giving up.
const START_ATTEMPTS: usize = 5;

/// Delay between capture-start attempts after a transient device failure.
const START_RETRY_DELAY: Duration = Duration::from_millis(250);

/// Lower-case keywords in an [`AudioError::Stream`] message that signal a transient
/// device-availability failure worth retrying.
const TRANSIENT_KEYWORDS: [&str; 5] = [
    "not available",
    "disconnected",
    "temporarily busy",
    "busy",
    "no usable input configuration",
];

/// Returns `true` when `message` describes a transient device-availability failure.
fn is_transient_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    TRANSIENT_KEYWORDS
        .iter()
        .any(|needle| lower.contains(*needle))
}

/// Returns `true` for transient audio errors that may succeed when retried shortly.
fn is_transient_start_error(error: &AudioError) -> bool {
    matches!(error, AudioError::Stream(message) if is_transient_message(message))
}

/// Reports whether a human-readable startup error text is transient.
///
/// Used by the app to attach a short recovery hint to transient startup failures.
pub(crate) fn is_transient_error_text(message: &str) -> bool {
    is_transient_message(message)
}

/// Runs `op` up to `attempts` times, sleeping `delay` between attempts only when the error
/// is a transient device-availability failure.
///
/// Non-transient errors return immediately without waiting. When attempts are exhausted the
/// last error is returned unchanged.
fn retry_transient<T, F>(mut op: F, attempts: usize, delay: Duration) -> Result<T, AudioError>
where
    F: FnMut() -> Result<T, AudioError>,
{
    let attempts = attempts.max(1);
    for _ in 1..attempts {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) if is_transient_start_error(&error) => thread::sleep(delay),
            Err(error) => return Err(error),
        }
    }
    op()
}

/// Opens audio capture, builds the engine and starts the background pipeline thread.
///
/// Returns a human-readable error string on failure instead of panicking.
pub fn spawn(config: TunerConfig, device: Option<String>) -> Result<Bridge, String> {
    let (handle, sample_rate) = retry_transient(
        || start_capture(device.as_deref()),
        START_ATTEMPTS,
        START_RETRY_DELAY,
    )
    .map_err(|e| e.to_string())?;
    let engine = TunerEngine::new(config, sample_rate).map_err(|e| e.to_string())?;
    let reader = handle.reader();

    let source = BridgeSource::new();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_source = source.clone();
    let thread_stop = Arc::clone(&stop_flag);
    let (command_tx, command_rx) = bounded(COMMAND_CAPACITY);

    let join = thread::Builder::new()
        .name("tuner-pipeline".to_owned())
        .spawn(move || {
            pipeline_loop(
                engine,
                reader,
                handle,
                thread_stop,
                thread_source,
                command_rx,
            )
        })
        .map_err(|e| format!("failed to spawn pipeline thread: {e}"))?;

    Ok(Bridge {
        stop_flag,
        join: Some(join),
        source,
        commands: command_tx,
    })
}

/// Pipeline thread body: drain capture samples, analyse hops, publish latest state.
fn pipeline_loop(
    mut engine: TunerEngine,
    mut reader: CaptureReader,
    mut handle: CaptureHandle,
    stop_flag: Arc<AtomicBool>,
    source: BridgeSource,
    commands: Receiver<BridgeCommand>,
) {
    let mut buf: Vec<f32> = Vec::with_capacity(CAPTURE_QUEUE_CAPACITY);

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        // Apply all pending UI commands first so a fresh A4 reference affects the analysis
        // of any hops produced from the samples drained right after.
        loop {
            match commands.try_recv() {
                Ok(BridgeCommand::SetA4(a4_hz)) => {
                    if let Err(error) = engine.set_a4_hz(a4_hz) {
                        source.slot.publish(Message::Error(error.to_string()));
                    }
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }

        buf.clear();
        let taken = reader.drain_into(&mut buf);
        if taken > 0 {
            let states = engine.push_samples(&buf);
            for state in states {
                source.slot.publish(Message::Sample(state));
            }
        }

        let mut reported_error = false;
        if let Some(error) = handle.take_error() {
            source.slot.publish(Message::Error(error.to_string()));
            reported_error = true;
        }

        if reader.is_disconnected() {
            if !reported_error && !stop_flag.load(Ordering::Relaxed) {
                source
                    .slot
                    .publish(Message::Error("audio input stream ended".to_owned()));
            }
            break;
        }

        if taken == 0 {
            thread::sleep(Duration::from_millis(5));
        }
    }

    source.slot.close();
    handle.stop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const NOT_AVAILABLE_MESSAGE: &str = "no usable input configuration for 'Default Audio Device': The requested audio device is not available. It may have been disconnected.";

    #[test]
    fn retry_transient_recovers_after_two_transient_failures() {
        let calls = Cell::new(0);
        let result = retry_transient(
            || {
                calls.set(calls.get() + 1);
                if calls.get() < 3 {
                    Err(AudioError::Stream(NOT_AVAILABLE_MESSAGE.to_owned()))
                } else {
                    Ok(42u32)
                }
            },
            START_ATTEMPTS,
            Duration::ZERO,
        );
        assert_eq!(result, Ok(42));
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn retry_transient_stops_immediately_on_non_transient_error() {
        let calls = Cell::new(0);
        let result = retry_transient::<(), _>(
            || {
                calls.set(calls.get() + 1);
                Err(AudioError::DeviceNotFound("alsa_input.example".to_owned()))
            },
            START_ATTEMPTS,
            Duration::ZERO,
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            result,
            Err(AudioError::DeviceNotFound("alsa_input.example".to_owned()))
        );
    }

    #[test]
    fn retry_transient_returns_last_error_when_attempts_are_exhausted() {
        let calls = Cell::new(0);
        let result = retry_transient::<(), _>(
            || {
                let attempt = calls.get() + 1;
                calls.set(attempt);
                Err(AudioError::Stream(format!(
                    "input device is temporarily busy (attempt {attempt})"
                )))
            },
            START_ATTEMPTS,
            Duration::ZERO,
        );
        assert_eq!(calls.get(), START_ATTEMPTS);
        assert_eq!(
            result,
            Err(AudioError::Stream(format!(
                "input device is temporarily busy (attempt {START_ATTEMPTS})"
            )))
        );
    }

    #[test]
    fn retry_transient_does_not_retry_stream_error_without_known_keyword() {
        let calls = Cell::new(0);
        let result = retry_transient::<(), _>(
            || {
                calls.set(calls.get() + 1);
                Err(AudioError::Stream("unsupported sample format".to_owned()))
            },
            START_ATTEMPTS,
            Duration::ZERO,
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            result,
            Err(AudioError::Stream("unsupported sample format".to_owned()))
        );
    }

    #[test]
    fn set_reference_command_round_trip_and_closed_channel_error() {
        let (commands, receiver) = bounded(COMMAND_CAPACITY);
        send_command(&commands, BridgeCommand::SetA4(432.0)).unwrap();
        assert_eq!(receiver.try_recv(), Ok(BridgeCommand::SetA4(432.0)));
        assert_eq!(receiver.try_recv().unwrap_err(), TryRecvError::Empty);

        drop(receiver);
        let error = send_command(&commands, BridgeCommand::SetA4(432.0)).unwrap_err();
        assert!(error.contains("failed to send command"), "got {error}");
    }
}
