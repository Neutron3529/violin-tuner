//! 音频采集线程：cpal 输入 → 定长 chunk → hop 切帧 → `tuner-core::SpectrumAnalyzer`
//! → 节流 emit `tuner:reading`。
//!
//! 线程模型见 `DESIGN.md` §6：音频线程独占 `cpal::Stream` 与 `SpectrumAnalyzer`；
//! cpal 回调只把定长 chunk（1024 单声道样本）推入有界 `sync_channel(128)`，
//! 满则丢弃，不阻塞、不做 FFT；参数修改与停止走指令 channel。
//!
//! cpal 0.18.2 API 已查实（registry 源码）：`default_host()` / `input_devices()` /
//! `default_input_device()` / `device.id()`（`DeviceId` 实现 `Display` 为
//! `"alsa:<pcm_id>"`、可 `FromStr` 解析）、`default_input_config()` 返回
//! `SupportedStreamConfig`（`.config()` / `.sample_rate()` / `.channels()` /
//! `.sample_format()`）、`build_input_stream::<T, _, _>(config, data_cb, err_cb, timeout)`
//! 数据回调为 `FnMut(&[T], &InputCallbackInfo)`，`stream.play()` 启动。

use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, Host, SampleFormat, Stream};
use tauri::{AppHandle, Emitter};

use tuner_core::{SpectrumAnalyzer, TunerConfig};

use crate::commands::InputDeviceInfo;

/// cpal 回调攒满一个 chunk 的单声道样本数。
pub const CHUNK_LEN: usize = 1024;
/// chunk channel 容量，满则回调丢弃一个 chunk。
const CHUNK_CHANNEL_CAPACITY: usize = 128;
/// FFT 点数（单帧样本数）。
pub const FRAME_SIZE: usize = 4096;
/// 帧间隔（样本数），50% 重叠。
pub const HOP_SIZE: usize = 2048;
/// `tuner:reading` 的最小 emit 间隔（节流 ≥ 50 ms）。
const EMIT_INTERVAL: Duration = Duration::from_millis(50);
/// 音频线程等下一个 chunk 的超时；超时后回到循环顶检查指令 channel。
const RECV_TIMEOUT: Duration = Duration::from_millis(10);

/// 音频线程指令：参数修改与停止。
pub enum AudioCommand {
    /// 设置基准音 A4（Hz）。
    SetA4(f64),
    /// 设置累积能量衰减速率（dB/s）。
    SetDecay(f64),
    /// 停止采集，线程退出并 drop stream。
    Stop,
}

/// 采集控制句柄：指令发送端 + 音频线程 JoinHandle。
pub struct CaptureControl {
    cmd_tx: Sender<AudioCommand>,
    handle: JoinHandle<()>,
}

impl CaptureControl {
    /// 向音频线程转发一条指令（线程已退出时静默忽略）。
    pub fn send_command(&self, cmd: AudioCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// 发 `Stop` 并 join 音频线程；线程已退出时 join 的错误被忽略。
    pub fn stop(self) {
        let _ = self.cmd_tx.send(AudioCommand::Stop);
        let _ = self.handle.join();
    }
}

/// 枚举本机输入设备：`id` 用 `DeviceId` 的 `Display`（`"alsa:<pcm_id>"`，稳定可解析），
/// `name` 取设备描述名，取不到时用 id 兜底；`is_default` 与默认输入设备 id 对比。
pub fn enumerate_input_devices() -> Result<Vec<InputDeviceInfo>, String> {
    let host = cpal::default_host();
    let default_id = host
        .default_input_device()
        .and_then(|device| device.id().ok());

    let mut devices = Vec::new();
    for device in host
        .input_devices()
        .map_err(|e| format!("枚举输入设备失败：{e}"))?
    {
        let Ok(id) = device.id() else {
            continue;
        };
        let id_string = id.to_string();
        let name = device
            .description()
            .map(|desc| desc.name().to_owned())
            .unwrap_or_else(|_| id_string.clone());
        devices.push(InputDeviceInfo {
            id: id_string,
            name,
            is_default: Some(&id) == default_id.as_ref(),
        });
    }
    Ok(devices)
}

/// 启动采集：建 channel、spawn 音频线程（线程内打开设备、建 stream 并 play），
/// 等待线程就绪后返回控制句柄与实际采样率。
///
/// `device_id` 为 `None` 时用默认输入设备；`Some(id)` 时用 `DeviceId::from_str`
/// 解析并按 id 查找。打开 / 启动失败时返回 `Err`，不留线程残留。
pub fn start_capture(
    app: AppHandle,
    device_id: Option<String>,
    reference_a4_hz: f64,
    decay_db_per_sec: f64,
) -> Result<(CaptureControl, u32), String> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<AudioCommand>();
    let (chunk_tx, chunk_rx) = mpsc::sync_channel::<Vec<f32>>(CHUNK_CHANNEL_CAPACITY);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);

    let handle = thread::spawn(move || {
        run_capture_thread(
            app,
            device_id,
            reference_a4_hz,
            decay_db_per_sec,
            chunk_tx,
            chunk_rx,
            cmd_rx,
            ready_tx,
        );
    });

    match ready_rx.recv() {
        Ok(Ok(sample_rate)) => Ok((CaptureControl { cmd_tx, handle }, sample_rate)),
        Ok(Err(message)) => {
            let _ = handle.join();
            Err(message)
        }
        Err(_) => Err("音频线程在就绪前异常退出".to_string()),
    }
}

/// 音频线程主体：打开设备 → 建 stream → play → 循环处理指令与 chunk。
///
/// 建流 / play 失败时经 `ready_tx` 回报 `Err` 后返回；运行中的 stream 错误
/// 经 `tuner:error` 事件通知前端后返回；`Stop` 正常返回（不 emit error）。
///
/// 参数多是因为 channel 发送端 / 接收端与初始配置都要交给线程独占使用，
/// 不适合再打包（线程内即消费即丢弃）。
#[allow(clippy::too_many_arguments)]
fn run_capture_thread(
    app: AppHandle,
    device_id: Option<String>,
    reference_a4_hz: f64,
    decay_db_per_sec: f64,
    chunk_tx: SyncSender<Vec<f32>>,
    chunk_rx: mpsc::Receiver<Vec<f32>>,
    cmd_rx: mpsc::Receiver<AudioCommand>,
    ready_tx: SyncSender<Result<u32, String>>,
) {
    let host = cpal::default_host();
    let device = match select_input_device(&host, device_id.as_deref()) {
        Ok(device) => device,
        Err(message) => {
            let _ = ready_tx.send(Err(message));
            return;
        }
    };

    let input_config = match device.default_input_config() {
        Ok(config) => config,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("获取设备默认输入配置失败：{e}")));
            return;
        }
    };
    let sample_rate = input_config.sample_rate();
    let sample_format = input_config.sample_format();
    if !matches!(
        sample_format,
        SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
    ) {
        let _ = ready_tx.send(Err(format!(
            "不支持的输入采样格式：{sample_format:?}（只接受 f32 / i16 / u16）"
        )));
        return;
    }

    let stream_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let error_slot = Arc::clone(&stream_error);
    let error_callback = move |err: cpal::Error| {
        if let Ok(mut slot) = error_slot.lock() {
            if slot.is_none() {
                *slot = Some(format!("{err}"));
            }
        }
    };

    let stream = match sample_format {
        SampleFormat::F32 => build_f32_stream(&device, &input_config, chunk_tx, error_callback),
        SampleFormat::I16 => build_i16_stream(&device, &input_config, chunk_tx, error_callback),
        SampleFormat::U16 => build_u16_stream(&device, &input_config, chunk_tx, error_callback),
        _ => unreachable!("采样格式已在上方校验"),
    };
    let stream = match stream {
        Ok(stream) => stream,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("创建输入流失败：{e}")));
            return;
        }
    };

    if let Err(e) = stream.play() {
        let _ = ready_tx.send(Err(format!("启动输入流失败：{e}")));
        return;
    }
    if ready_tx.send(Ok(sample_rate)).is_err() {
        return;
    }

    let config = TunerConfig {
        sample_rate,
        frame_size: FRAME_SIZE,
        hop_size: HOP_SIZE,
        reference_a4_hz,
        decay_db_per_sec,
        search_range_hz: (60.0, 2000.0),
    };
    let mut analyzer = SpectrumAnalyzer::new(config);

    let mut pending: Vec<f32> = Vec::with_capacity(FRAME_SIZE + CHUNK_LEN);
    let mut last_emit: Option<Instant> = None;

    loop {
        // 指令优先：参数修改与 Stop 在 RECV_TIMEOUT 内生效。
        let mut stop = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                AudioCommand::SetA4(hz) => analyzer.set_reference_a4_hz(hz),
                AudioCommand::SetDecay(db_per_sec) => analyzer.set_decay_db_per_sec(db_per_sec),
                AudioCommand::Stop => stop = true,
            }
        }
        if stop {
            break;
        }

        // stream 运行时错误 → 通知前端并退出。
        if let Ok(slot) = stream_error.lock() {
            if let Some(message) = slot.clone() {
                let _ = app.emit("tuner:error", message);
                break;
            }
        }

        match chunk_rx.recv_timeout(RECV_TIMEOUT) {
            Ok(chunk) => pending.extend_from_slice(&chunk),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        // 按 hop 切帧（50% 重叠）：处理一帧后只推进 hop_size，保留重叠尾巴。
        while pending.len() >= FRAME_SIZE {
            let reading = analyzer.process(&pending[..FRAME_SIZE], Instant::now());
            pending.drain(..HOP_SIZE);
            if last_emit.is_none_or(|t| t.elapsed() >= EMIT_INTERVAL) {
                let _ = app.emit("tuner:reading", reading);
                last_emit = Some(Instant::now());
            }
        }
    }
    // 循环退出后 stream 在此作用域结束时 drop，采集随之停止。
}

/// 按 `device_id` 选取输入设备：`None` 用默认设备，`Some` 解析为 `DeviceId` 后按 id 查找。
fn select_input_device(host: &Host, device_id: Option<&str>) -> Result<Device, String> {
    match device_id {
        None => host
            .default_input_device()
            .ok_or_else(|| "没有可用的默认输入设备".to_string()),
        Some(id_string) => {
            let parsed: cpal::DeviceId = id_string
                .parse()
                .map_err(|e| format!("无效的设备 id {id_string:?}：{e}"))?;
            host.device_by_id(&parsed)
                .ok_or_else(|| format!("找不到输入设备：{id_string}"))
        }
    }
}

/// 把一帧多声道样本混为单声道 f32（各声道平均）追加到 `buf`；
/// 尾部不足一个完整帧的部分丢弃。回调内只做归一化与平均，不分配（除 `buf` 增长）。
fn mix_to_mono<T, F>(data: &[T], channels: usize, convert: F, buf: &mut Vec<f32>)
where
    T: Copy,
    F: Fn(T) -> f32,
{
    let channels = channels.max(1);
    let frame_count = data.len() / channels;
    for frame in data[..frame_count * channels].chunks_exact(channels) {
        buf.push(frame.iter().map(|&sample| convert(sample)).sum::<f32>() / channels as f32);
    }
}

/// 把攒满 `CHUNK_LEN` 的 `buf` 推入 channel；channel 满或已断开时丢弃当前 chunk。
fn flush_chunk(buf: &mut Vec<f32>, tx: &SyncSender<Vec<f32>>) {
    if buf.len() < CHUNK_LEN {
        return;
    }
    let chunk = std::mem::take(buf);
    if tx.try_send(chunk).is_err() {
        // channel 满或接收端已退出：丢弃该 chunk，避免回调阻塞或积压。
    }
}

/// f32 输入流：样本已在 -1.0..=1.0，直接混单声道。
fn build_f32_stream<D>(
    device: &Device,
    input_config: &cpal::SupportedStreamConfig,
    tx: SyncSender<Vec<f32>>,
    error_callback: D,
) -> Result<Stream, cpal::Error>
where
    D: FnMut(cpal::Error) + Send + 'static,
{
    let channels = input_config.channels() as usize;
    let mut buf: Vec<f32> = Vec::with_capacity(CHUNK_LEN);
    device.build_input_stream::<f32, _, _>(
        input_config.config(),
        move |data, _info| {
            mix_to_mono(data, channels, |sample| sample, &mut buf);
            flush_chunk(&mut buf, &tx);
        },
        error_callback,
        None,
    )
}

/// i16 输入流：归一化到 -1.0..=1.0 后混单声道。
fn build_i16_stream<D>(
    device: &Device,
    input_config: &cpal::SupportedStreamConfig,
    tx: SyncSender<Vec<f32>>,
    error_callback: D,
) -> Result<Stream, cpal::Error>
where
    D: FnMut(cpal::Error) + Send + 'static,
{
    let channels = input_config.channels() as usize;
    let mut buf: Vec<f32> = Vec::with_capacity(CHUNK_LEN);
    device.build_input_stream::<i16, _, _>(
        input_config.config(),
        move |data, _info| {
            mix_to_mono(
                data,
                channels,
                |sample| sample as f32 / i16::MAX as f32,
                &mut buf,
            );
            flush_chunk(&mut buf, &tx);
        },
        error_callback,
        None,
    )
}

/// u16 输入流：无符号偏移归一化到 -1.0..=1.0 后混单声道。
fn build_u16_stream<D>(
    device: &Device,
    input_config: &cpal::SupportedStreamConfig,
    tx: SyncSender<Vec<f32>>,
    error_callback: D,
) -> Result<Stream, cpal::Error>
where
    D: FnMut(cpal::Error) + Send + 'static,
{
    let channels = input_config.channels() as usize;
    let mut buf: Vec<f32> = Vec::with_capacity(CHUNK_LEN);
    device.build_input_stream::<u16, _, _>(
        input_config.config(),
        move |data, _info| {
            mix_to_mono(
                data,
                channels,
                |sample| (sample as f32 - 32768.0) / 32768.0,
                &mut buf,
            );
            flush_chunk(&mut buf, &tx);
        },
        error_callback,
        None,
    )
}
