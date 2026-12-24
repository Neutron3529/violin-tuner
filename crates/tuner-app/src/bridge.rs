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

use iced::futures::SinkExt;
use iced::futures::StreamExt;
use iced::futures::stream::BoxStream;
use tuner_core::{
    CAPTURE_QUEUE_CAPACITY, CaptureHandle, CaptureReader, TunerConfig, TunerEngine, start_capture,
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
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Opens audio capture, builds the engine and starts the background pipeline thread.
///
/// Returns a human-readable error string on failure instead of panicking.
pub fn spawn(config: TunerConfig, device: Option<String>) -> Result<Bridge, String> {
    let (handle, sample_rate) = start_capture(device.as_deref()).map_err(|e| e.to_string())?;
    let engine = TunerEngine::new(config, sample_rate).map_err(|e| e.to_string())?;
    let reader = handle.reader();

    let source = BridgeSource::new();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_source = source.clone();
    let thread_stop = Arc::clone(&stop_flag);

    let join = thread::Builder::new()
        .name("tuner-pipeline".to_owned())
        .spawn(move || pipeline_loop(engine, reader, handle, thread_stop, thread_source))
        .map_err(|e| format!("failed to spawn pipeline thread: {e}"))?;

    Ok(Bridge {
        stop_flag,
        join: Some(join),
        source,
    })
}

/// Pipeline thread body: drain capture samples, analyse hops, publish latest state.
fn pipeline_loop(
    mut engine: TunerEngine,
    mut reader: CaptureReader,
    mut handle: CaptureHandle,
    stop_flag: Arc<AtomicBool>,
    source: BridgeSource,
) {
    let mut buf: Vec<f32> = Vec::with_capacity(CAPTURE_QUEUE_CAPACITY);

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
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
