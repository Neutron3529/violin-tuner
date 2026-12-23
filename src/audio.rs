//! 麦克风音频采集模块（对应 AGENTS.md 第 3 节 audio.rs 职责）。
//!
//! 用 cpal 打开输入设备，启动采集流，把 f32 单声道采样写入共享缓冲。
//! 本模块不做任何分析计算；分析由 iced subscription 触发（见 app.rs）。
//!
//! 设备选择策略：优先系统默认输入设备（`default_input_device()`，正常系统行为不变）；
//! 当默认设备打开失败（如 ALSA `default` 虚拟设备被系统级配置缺失破坏）时，
//! 回退到枚举 host 的输入设备并逐个尝试，物理设备（`hw:`/`plughw:`）优先。
//! 全部失败时返回 [`AudioError`]，错误信息包含尝试过的设备与失败原因，便于排查。
//!
//! 共享缓冲采用 `Arc<Mutex<Vec<f32>>>`，音频线程写入、分析线程按帧读取；
//! 缓冲长度超过上限时丢弃最旧样本，保证分析线程总能拿到最近样本。

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    Device, SampleFormat, Stream, SupportedStreamConfig, SAMPLE_RATE_48K, SAMPLE_RATE_CD,
};

/// 共享样本缓冲：音频线程写入，分析线程读取。
pub type SharedSamples = Arc<Mutex<Vec<f32>>>;

/// 音频采集错误（对应 AGENTS.md 第 3 节：无设备 / 打开流失败等）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    /// 系统没有默认输入设备。
    NoDefaultInputDevice,
    /// 默认输入设备不支持的采样格式。
    UnsupportedSampleFormat(String),
    /// 打开或播放采集流失败。
    Stream(String),
}

impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AudioError::NoDefaultInputDevice => {
                write!(f, "未找到默认输入设备（麦克风）")
            }
            AudioError::UnsupportedSampleFormat(fmt) => {
                write!(f, "不支持的采样格式：{fmt}")
            }
            AudioError::Stream(err) => write!(f, "音频流错误：{err}"),
        }
    }
}

impl std::error::Error for AudioError {}

/// 打开输入设备并启动采集流，把 f32 单声道样本写入 `shared`。
///
/// 设备选择策略：
/// 1. 优先尝试系统默认输入设备（`default_input_device()`），正常系统行为不变；
/// 2. 默认设备打开失败时回退：枚举 host 的输入设备，物理设备（`hw:`/`plughw:`，
///    方向经实测可靠）优先于虚拟设备（ALSA hints），逐个构建采集流并 `play()`，
///    成功即返回；
/// 3. 全部失败时返回 [`AudioError`]，错误信息包含每个尝试过的设备与失败原因。
///
/// `max_samples` 为共享缓冲保留的最大样本数（建议 ≥ `fft_size` + 一个分析周期的余量）。
/// 返回 `(Stream, 实际采集采样率)`：[`Stream`] 必须保持存活（由调用方持有），
/// 丢弃它会停止采集；采样率为设备实际选中的采样率，调用方应把它写入 DSP 配置，
/// 避免采样率错配导致频率换算错误（如 44100Hz 设备被当成 48000Hz 分析）。
pub fn start_capture(
    shared: SharedSamples,
    max_samples: usize,
) -> Result<(Stream, u32), AudioError> {
    let host = cpal::default_host();
    let mut attempts: Vec<String> = Vec::new();

    // 1. 首选：系统默认输入设备（正常系统行为不变）
    if let Some(device) = host.default_input_device() {
        let label = device_label(&device);
        match try_open_input_stream(&device, &shared, max_samples) {
            Ok(result) => return Ok(result),
            Err(err) => {
                eprintln!("默认输入设备 {label} 不可用（{err}），回退到枚举输入设备…");
                attempts.push(format!("{label}: {err}"));
            }
        }
    }

    // 2. 回退：枚举 host 的输入设备（物理设备优先），逐个尝试。
    // 注：ALSA host 下 supports_input 基于实测方向判断，枚举时不会打开设备。
    if let Ok(devices) = host.input_devices() {
        for device in order_input_devices(devices) {
            let label = device_label(&device);
            match try_open_input_stream(&device, &shared, max_samples) {
                Ok(result) => return Ok(result),
                Err(err) => attempts.push(format!("{label}: {err}")),
            }
        }
    }

    // 3. 全部失败：错误信息带上尝试过的设备与原因；无任何候选时报无默认设备
    if attempts.is_empty() {
        return Err(AudioError::NoDefaultInputDevice);
    }
    Err(AudioError::Stream(format!(
        "未找到可用的输入设备；已尝试：{}",
        attempts.join("; ")
    )))
}

/// 在候选设备上构建采集流并启动播放，失败时返回可记录的 [`AudioError`]。
///
/// 先从设备支持的输入格式里挑 `f32`（优先）或 `i16`（本模块仅支持这两种），
/// 再构建流并 `play()`。
fn try_open_input_stream(
    device: &Device,
    shared: &SharedSamples,
    max_samples: usize,
) -> Result<(Stream, u32), AudioError> {
    let config = pick_input_config(device)?;
    let sample_rate = config.sample_rate();
    let channels = config.channels() as usize;
    let err_fn = |err| eprintln!("音频采集错误: {err}");

    let stream = match config.sample_format() {
        SampleFormat::F32 => {
            device
                .build_input_stream::<f32, _, _>(
                    config.config(),
                    {
                        let shared = shared.clone();
                        move |data: &[f32], _| {
                            push_samples(&shared, &mix_channels(data, channels), max_samples);
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| AudioError::Stream(e.to_string()))?
        }
        SampleFormat::I16 => {
            device
                .build_input_stream::<i16, _, _>(
                    config.config(),
                    {
                        let shared = shared.clone();
                        move |data: &[i16], _| {
                            // i16 → f32：-32768..32767 归一化到 -1.0..1.0
                            let samples: Vec<f32> =
                                data.iter().map(|&s| s as f32 / 32768.0).collect();
                            push_samples(&shared, &mix_channels(&samples, channels), max_samples);
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| AudioError::Stream(e.to_string()))?
        }
        fmt => {
            return Err(AudioError::UnsupportedSampleFormat(format!("{fmt:?}")));
        }
    };

    stream.play().map_err(|e| AudioError::Stream(e.to_string()))?;
    Ok((stream, sample_rate))
}

/// 从设备支持的输入格式中挑选 `f32`（优先）或 `i16` 的标准采样率配置。
///
/// ALSA host 下 `supported_input_configs()` 会打开设备探测格式（物理设备方向经实测，
/// 安全）；设备不支持 `f32`/`i16` 时返回 [`AudioError::Stream`]，调用方应跳过该设备。
fn pick_input_config(device: &Device) -> Result<SupportedStreamConfig, AudioError> {
    let mut f32_range = None;
    let mut i16_range = None;
    let configs = device
        .supported_input_configs()
        .map_err(|e| AudioError::Stream(e.to_string()))?;
    for range in configs {
        match range.sample_format() {
            SampleFormat::F32 => {
                f32_range = f32_range.or(Some(range));
            }
            SampleFormat::I16 => {
                i16_range = i16_range.or(Some(range));
            }
            _ => {}
        }
    }

    let range = f32_range.or(i16_range).ok_or_else(|| {
        AudioError::Stream("设备不支持 f32/i16 采样格式".to_string())
    })?;

    // 优先 48kHz（本项目标准采样率），其次 44.1kHz，最后取最大采样率
    let config = if range.contains_rate(SAMPLE_RATE_48K) {
        range.with_sample_rate(SAMPLE_RATE_48K)
    } else if range.contains_rate(SAMPLE_RATE_CD) {
        range.with_sample_rate(SAMPLE_RATE_CD)
    } else {
        range.with_max_sample_rate()
    };
    Ok(config)
}

/// 设备的可读标签：优先用 ALSA pcm_id（如 `default`、`hw:CARD=2,DEV=0`），
/// 获取失败时用 Display（设备描述名）。
fn device_label(device: &Device) -> String {
    device
        .id()
        .map(|id| id.id().to_string())
        .unwrap_or_else(|_| device.to_string())
}

/// 回退排序：物理设备优先（`hw:` 直连 > `plughw:` 带转换），虚拟设备（ALSA hints）最后；
/// 组内保持枚举顺序（`sort_by_key` 为稳定排序）。
fn order_input_devices(devices: impl Iterator<Item = Device>) -> Vec<Device> {
    let mut devices: Vec<Device> = devices.collect();
    devices.sort_by_key(|device| match device_pcm_id(device).as_deref() {
        Some(pcm_id) if pcm_id.starts_with("hw:") => 0,
        Some(pcm_id) if pcm_id.starts_with("plughw:") => 1,
        _ => 2,
    });
    devices
}

/// 设备的 ALSA pcm_id（如 `default`、`hw:CARD=2,DEV=0`）；获取失败时返回 `None`。
fn device_pcm_id(device: &Device) -> Option<String> {
    device.id().ok().map(|id| id.id().to_string())
}

/// 把一帧单声道样本写入共享缓冲，超过 `max_samples` 时丢弃最旧样本。
fn push_samples(shared: &SharedSamples, samples: &[f32], max_samples: usize) {
    let mut buffer = shared.lock().unwrap_or_else(|e| e.into_inner());
    buffer.extend_from_slice(samples);
    if buffer.len() > max_samples {
        let excess = buffer.len() - max_samples;
        buffer.drain(..excess);
    }
    // 锁内只做追加与截断，不做重计算（FFT 由分析线程在锁外完成）
}

/// 立体声输入时取左右声道平均，输出单声道 f32；单声道原样返回。
fn mix_channels(data: &[f32], channels: usize) -> Vec<f32> {
    match channels {
        0 | 1 => data.to_vec(),
        _ => data
            .chunks(2)
            .map(|pair| pair.iter().sum::<f32>() / pair.len() as f32)
            .collect(),
    }
}

/// 读取共享缓冲中最近 `n` 个样本（用于分析帧）。
///
/// 缓冲不足 `n` 时返回 `None`；读取后不清空缓冲（分析可重复拉取最近数据）。
pub fn take_recent(shared: &SharedSamples, n: usize) -> Option<Vec<f32>> {
    let buffer = shared.lock().unwrap_or_else(|e| e.into_inner());
    if buffer.len() < n {
        return None;
    }
    Some(buffer[buffer.len() - n..].to_vec())
}
