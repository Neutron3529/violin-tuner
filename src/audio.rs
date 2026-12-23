//! 麦克风音频采集模块（对应 AGENTS.md 第 3 节 audio.rs 职责）。
//!
//! 用 cpal 打开默认输入设备，启动采集流，把 f32 单声道采样写入共享缓冲。
//! 本模块不做任何分析计算；分析由 iced subscription 触发（见 app.rs）。
//!
//! 共享缓冲采用 `Arc<Mutex<Vec<f32>>>`，音频线程写入、分析线程按帧读取；
//! 缓冲长度超过上限时丢弃最旧样本，保证分析线程总能拿到最近样本。

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, SupportedStreamConfig};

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

/// 打开默认输入设备并启动采集流，把 f32 单声道样本写入 `shared`。
///
/// `max_samples` 为共享缓冲保留的最大样本数（建议 ≥ `fft_size` + 一个分析周期的余量）。
/// 返回的 [`Stream`] 必须保持存活（由调用方持有），丢弃它会停止采集。
pub fn start_capture(shared: SharedSamples, max_samples: usize) -> Result<Stream, AudioError> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or(AudioError::NoDefaultInputDevice)?;

    let config: SupportedStreamConfig = device
        .default_input_config()
        .map_err(|e| AudioError::Stream(e.to_string()))?;

    // SampleRate 是 u32 的类型别名（cpal 0.18）
    let _sample_rate = config.sample_rate();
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

    stream
        .play()
        .map_err(|e| AudioError::Stream(e.to_string()))?;

    Ok(stream)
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