//! tuner-core：麦克风调音器的纯逻辑库。
//!
//! 负责 Hann 窗 + FFT（rustfft）、能量累积、峰值插值与音名 / cents 计算。
//! 不依赖 Tauri / 音频库，可独立单测。API 契约见仓库根目录 `DESIGN.md` §4、§5。
//!
//! 热路径 [`SpectrumAnalyzer::process`] 不 panic、不分配（除首帧初始化外）：
//! FFT 计划、scratch 缓冲、复数缓冲、Hann 窗与累积能量数组都在 `new()` 中预分配。

use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rustfft::{Fft, FftDirection, FftPlanner, num_complex::Complex};
use serde::{Deserialize, Serialize};

/// 峰值功率下限（dBFS），静默 / 无能量时钳制到此值。
const DB_FLOOR: f64 = -120.0;

/// 最低可识别频率（Hz），低于此值 `frequency_to_note` 返回 `None`。
const MIN_NOTE_FREQUENCY_HZ: f64 = 20.0;

/// 调音器配置，字段与默认值见 `DESIGN.md` §4。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunerConfig {
    /// 采样率（Hz），默认 48000。
    pub sample_rate: u32,
    /// FFT 点数（单帧样本数），默认 4096。
    pub frame_size: usize,
    /// 帧间隔（样本数），默认 2048（50% 重叠）。
    pub hop_size: usize,
    /// 基准音 A4 频率（Hz），默认 440.0。
    pub reference_a4_hz: f64,
    /// 累积能量衰减速率（dB/s），默认 10.0。
    pub decay_db_per_sec: f64,
    /// 峰值搜索频率区间（Hz），默认 `(60.0, 2000.0)`。
    pub search_range_hz: (f64, f64),
}

/// 峰值信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeakInfo {
    /// 抛物线插值后的峰值频率（Hz）。
    pub frequency_hz: f64,
    /// `10*log10(累积能量)`，相对满量程 dBFS，下限钳制 -120.0。
    pub power_db: f64,
}

/// 音名信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteInfo {
    /// 音名，如 `"A4"`。
    pub name: String,
    /// MIDI 音高号。
    pub midi: i32,
    /// 相对目标音高的偏移（cents），钳制到 `[-50, 50]`。
    pub cents: f64,
    /// 最近目标音高的频率（Hz）。
    pub target_frequency_hz: f64,
}

/// 单帧调音读数（事件 `tuner:reading` 的 payload）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunerReading {
    /// 能量最高的频率及其累积功率。
    pub peak: PeakInfo,
    /// 峰值频率对应的音名；频率 < 20 Hz / 非法时为 `None`。
    pub note: Option<NoteInfo>,
    /// 本帧 RMS（dBFS），静默时钳制 -120.0。
    pub rms_db: f64,
    /// `SystemTime` 毫秒时间戳。
    pub timestamp_ms: u64,
}

/// 音名表，索引为 `midi.rem_euclid(12)`。
const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// 当前毫秒时间戳（`SystemTime`，epoch 之前钳制为 0）。
fn timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 静默占位读数：长度不符等防御分支返回，不 panic。
fn silent_reading() -> TunerReading {
    TunerReading {
        peak: PeakInfo {
            frequency_hz: 0.0,
            power_db: DB_FLOOR,
        },
        note: None,
        rms_db: DB_FLOOR,
        timestamp_ms: timestamp_ms(),
    }
}

/// 把能量值换算为 dB，钳制下限 -120.0（非有限值同样钳制）。
fn energy_to_db(energy: f64) -> f64 {
    let db = 10.0 * energy.log10();
    if db.is_finite() {
        db.max(DB_FLOOR)
    } else {
        DB_FLOOR
    }
}

/// 把频率换算为音名信息。
///
/// `midi = round(12*log2(f / a4) + 69)`，目标频率 `a4 * 2^((midi-69)/12)`，
/// `cents = 1200*log2(f / target)` 钳制到 `[-50, 50]`。详见 `DESIGN.md` §5。
///
/// `f <= 0`、NaN、非有限或 `f < 20.0` 时返回 `None`；`reference_a4_hz`
/// 非正 / NaN / 非有限时同样返回 `None`。
pub fn frequency_to_note(frequency_hz: f64, reference_a4_hz: f64) -> Option<NoteInfo> {
    if !frequency_hz.is_finite()
        || frequency_hz <= 0.0
        || frequency_hz < MIN_NOTE_FREQUENCY_HZ
        || !reference_a4_hz.is_finite()
        || reference_a4_hz <= 0.0
    {
        return None;
    }

    let midi = (12.0 * (frequency_hz / reference_a4_hz).log2() + 69.0).round() as i32;
    let target_frequency_hz = reference_a4_hz * 2f64.powf((midi - 69) as f64 / 12.0);
    let cents = (1200.0 * (frequency_hz / target_frequency_hz).log2()).clamp(-50.0, 50.0);
    let name = format!(
        "{}{}",
        NOTE_NAMES[midi.rem_euclid(12) as usize],
        midi.div_euclid(12) - 1
    );

    Some(NoteInfo {
        name,
        midi,
        cents,
        target_frequency_hz,
    })
}

/// 频谱分析器：Hann 窗 → FFT → 能量累积 → 峰值插值。
pub struct SpectrumAnalyzer {
    config: TunerConfig,
    /// 实际 FFT 点数（`config.frame_size` 的下限钳制为 1，防规划器 panic）。
    fft_len: usize,
    fft: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex<f32>>,
    buffer: Vec<Complex<f32>>,
    window: Vec<f32>,
    /// 累积能量，长度 `fft_len / 2 + 1`（正频率半边，含 DC）。
    accum: Vec<f64>,
    last_instant: Option<Instant>,
}

impl SpectrumAnalyzer {
    /// 按配置初始化：规划 FFT、预分配缓冲与 Hann 窗。
    pub fn new(config: TunerConfig) -> Self {
        let fft_len = config.frame_size.max(1);
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft(fft_len, FftDirection::Forward);
        let scratch = vec![Complex::new(0.0, 0.0); fft.get_inplace_scratch_len()];
        let buffer = vec![Complex::new(0.0, 0.0); fft_len];
        // 对称 Hann 窗：w[n] = 0.5 - 0.5*cos(2πn / (N-1))。
        let window: Vec<f32> = (0..fft_len)
            .map(|n| {
                let denom = (fft_len - 1).max(1) as f64;
                0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / denom).cos()
            })
            .map(|w| w as f32)
            .collect();
        Self {
            config,
            fft_len,
            fft,
            scratch,
            buffer,
            window,
            accum: vec![0.0; fft_len / 2 + 1],
            last_instant: None,
        }
    }

    /// 处理一帧 `frame_size` 个单声道 `f32` 样本，返回调音读数。
    ///
    /// `frame.len() != frame_size` 时返回静默占位（不 panic、不改状态）。
    /// `now` 与上一帧的时间差用于能量衰减，首帧用 `hop_size / sample_rate` 兜底。
    pub fn process(&mut self, frame: &[f32], now: Instant) -> TunerReading {
        if frame.len() != self.fft_len {
            return silent_reading();
        }

        let dt = match self.last_instant {
            Some(prev) => now.saturating_duration_since(prev).as_secs_f64(),
            None => self.config.hop_size as f64 / self.config.sample_rate.max(1) as f64,
        };
        self.last_instant = Some(now);

        let n = self.fft_len;
        let n_half = n / 2;
        let sample_rate = self.config.sample_rate.max(1) as f64;

        // RMS（原始样本，未加窗），静默钳制 -120.0。
        let mean_square = frame.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / n as f64;
        let rms_db = {
            let db = 20.0 * mean_square.sqrt().log10();
            if db.is_finite() {
                db.max(DB_FLOOR)
            } else {
                DB_FLOOR
            }
        };

        // Hann 窗 + FFT（复用预分配缓冲，热路径不分配）。
        for (buf, (&sample, &w)) in self
            .buffer
            .iter_mut()
            .zip(frame.iter().zip(self.window.iter()))
        {
            buf.re = sample * w;
            buf.im = 0.0;
        }
        self.fft
            .process_with_scratch(&mut self.buffer, &mut self.scratch);

        // 能量累积：A[k] ← E[k] + A[k] * 10^(-decay * dt / 10)，E[k] = |X[k]|² / N²。
        let decay_factor = 10f64.powf(-self.config.decay_db_per_sec * dt / 10.0);
        let n_sq = (n * n) as f64;
        for k in 0..=n_half {
            let bin = self.buffer[k];
            let energy =
                ((bin.re as f64) * (bin.re as f64) + (bin.im as f64) * (bin.im as f64)) / n_sq;
            self.accum[k] = energy + self.accum[k] * decay_factor;
        }

        // 在 search_range_hz 对应的 bin 区间内取 argmax（排除 DC）。
        let (lo_hz, hi_hz) = self.config.search_range_hz;
        let k_lo = (lo_hz * n as f64 / sample_rate).ceil() as i64;
        let k_hi = (hi_hz * n as f64 / sample_rate).floor() as i64;
        let k_lo = k_lo.clamp(1, n_half as i64) as usize;
        let k_hi = k_hi.clamp(1, n_half as i64) as usize;
        if k_lo > k_hi {
            return TunerReading {
                peak: PeakInfo {
                    frequency_hz: 0.0,
                    power_db: DB_FLOOR,
                },
                note: None,
                rms_db,
                timestamp_ms: timestamp_ms(),
            };
        }

        let mut best_k = k_lo;
        let mut best_val = self.accum[k_lo];
        for (k, &val) in self
            .accum
            .iter()
            .enumerate()
            .skip(k_lo + 1)
            .take(k_hi - k_lo)
        {
            if val > best_val {
                best_val = val;
                best_k = k;
            }
        }

        // dB 域抛物线插值（k-1, k, k+1 三点）。
        let beta = energy_to_db(best_val);
        let alpha = if best_k > 0 {
            energy_to_db(self.accum[best_k - 1])
        } else {
            beta
        };
        let gamma = if best_k < n_half {
            energy_to_db(self.accum[best_k + 1])
        } else {
            beta
        };
        let denom = alpha - 2.0 * beta + gamma;
        let delta = if denom == 0.0 || !denom.is_finite() {
            0.0
        } else {
            (0.5 * (alpha - gamma) / denom).clamp(-1.0, 1.0)
        };

        let frequency_hz = (best_k as f64 + delta) * sample_rate / n as f64;
        TunerReading {
            peak: PeakInfo {
                frequency_hz,
                power_db: beta,
            },
            note: frequency_to_note(frequency_hz, self.config.reference_a4_hz),
            rms_db,
            timestamp_ms: timestamp_ms(),
        }
    }

    /// 设置基准音 A4 频率（Hz）。
    pub fn set_reference_a4_hz(&mut self, hz: f64) {
        self.config.reference_a4_hz = hz;
    }

    /// 设置累积能量衰减速率（dB/s）。
    pub fn set_decay_db_per_sec(&mut self, db_per_sec: f64) {
        self.config.decay_db_per_sec = db_per_sec;
    }

    /// 清零累积能量与上一帧时间戳，回到首帧状态。
    pub fn reset(&mut self) {
        self.accum.fill(0.0);
        self.last_instant = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;
    use std::time::Duration;

    fn default_config() -> TunerConfig {
        TunerConfig {
            sample_rate: 48000,
            frame_size: 4096,
            hop_size: 2048,
            reference_a4_hz: 440.0,
            decay_db_per_sec: 10.0,
            search_range_hz: (60.0, 2000.0),
        }
    }

    /// 生成指定频率、幅度的单帧正弦波。
    fn sine_frame(config: &TunerConfig, frequency_hz: f64, amplitude: f32) -> Vec<f32> {
        (0..config.frame_size)
            .map(|n| {
                amplitude * (TAU * frequency_hz * n as f64 / config.sample_rate as f64).sin() as f32
            })
            .collect()
    }

    #[test]
    fn frequency_to_note_a4() {
        let note = frequency_to_note(440.0, 440.0).expect("440 Hz 应有音名");
        assert_eq!(note.name, "A4");
        assert_eq!(note.midi, 69);
        assert!(note.cents.abs() < 1e-9, "cents 应为 0，实际 {}", note.cents);
        assert!((note.target_frequency_hz - 440.0).abs() < 1e-9);
    }

    #[test]
    fn frequency_to_note_sharp_and_octave() {
        let sharp = frequency_to_note(466.16, 440.0).expect("466.16 Hz 应有音名");
        assert_eq!(sharp.name, "A#4");
        assert_eq!(sharp.midi, 70);
        assert!(
            sharp.cents.abs() < 1.0,
            "cents 应接近 0，实际 {}",
            sharp.cents
        );

        let low = frequency_to_note(220.0, 440.0).expect("220 Hz 应有音名");
        assert_eq!(low.name, "A3");
        assert_eq!(low.midi, 57);
        assert!(low.cents.abs() < 1e-9, "cents 应为 0，实际 {}", low.cents);
    }

    #[test]
    fn frequency_to_note_semitone_boundary() {
        // ±50 cents 边界：应落在相邻半音 / 钳制边界附近，|cents| 不超过 50。
        let above =
            frequency_to_note(440.0 * 2f64.powf(50.0 / 1200.0), 440.0).expect("+50 cents 应有音名");
        assert!(
            above.cents.abs() <= 50.0 + 1e-9,
            "cents 越界：{}",
            above.cents
        );
        assert!(
            above.cents.abs() > 49.9,
            "应接近 ±50 cents，实际 {}",
            above.cents
        );
        assert!(
            matches!(above.name.as_str(), "A4" | "A#4"),
            "应为 A4 或 A#4，实际 {}",
            above.name
        );

        let below = frequency_to_note(440.0 * 2f64.powf(-50.0 / 1200.0), 440.0)
            .expect("-50 cents 应有音名");
        assert!(
            below.cents.abs() <= 50.0 + 1e-9,
            "cents 越界：{}",
            below.cents
        );
        assert!(
            below.cents.abs() > 49.9,
            "应接近 ±50 cents，实际 {}",
            below.cents
        );
        assert!(
            matches!(below.name.as_str(), "A4" | "G#4"),
            "应为 A4 或 G#4，实际 {}",
            below.name
        );
    }

    #[test]
    fn frequency_to_note_invalid() {
        for invalid in [0.0, -440.0, f64::NAN, f64::INFINITY, 19.99, 19.0] {
            assert!(
                frequency_to_note(invalid, 440.0).is_none(),
                "{invalid} 应返回 None"
            );
        }
        assert!(
            frequency_to_note(20.0, 440.0).is_some(),
            "20.0 Hz 是合法下界"
        );
    }

    #[test]
    fn process_peak_sine_440() {
        let config = default_config();
        let mut analyzer = SpectrumAnalyzer::new(config.clone());
        let frame = sine_frame(&config, 440.0, 1.0);
        let reading = analyzer.process(&frame, Instant::now());

        assert!(
            (reading.peak.frequency_hz - 440.0).abs() <= 1.0,
            "峰值频率应 ≈ 440 Hz ±1，实际 {}",
            reading.peak.frequency_hz
        );
        // Hann 窗 coherent gain 为 0.5，峰值能量为矩形窗的 1/4（约 -6 dB），
        // 440 Hz 又非 bin 对齐，满量程正弦 power_db 约 -13.2 dB。
        assert!(
            (-14.5..=-11.5).contains(&reading.peak.power_db),
            "满量程正弦 power_db 应合理（约 -13.2 dB），实际 {}",
            reading.peak.power_db
        );
        let note = reading.note.expect("440 Hz 应识别出音名");
        assert_eq!(note.name, "A4");
        assert!(note.cents.abs() < 50.0);
    }

    #[test]
    fn decay_ten_db_per_second() {
        let config = default_config();
        let mut analyzer = SpectrumAnalyzer::new(config.clone());
        let frame = sine_frame(&config, 440.0, 0.5);
        let t0 = Instant::now();
        let first = analyzer.process(&frame, t0);

        // 静音帧，dt = 1.0 s：累积能量 × 10^(-10*1/10) = ×0.1，power_db 下降 10 dB。
        let silence = vec![0.0f32; config.frame_size];
        let second = analyzer.process(&silence, t0 + Duration::from_secs(1));
        let delta = second.peak.power_db - first.peak.power_db;
        assert!(
            (delta + 10.0).abs() < 1e-4,
            "静音 1 s 后 power_db 应下降 10 dB，实际变化 {delta}"
        );
        assert_eq!(second.rms_db, DB_FLOOR, "静音帧 rms_db 应钳制 -120");
    }

    #[test]
    fn decay_zero_no_decay() {
        let mut config = default_config();
        config.decay_db_per_sec = 0.0;
        let mut analyzer = SpectrumAnalyzer::new(config.clone());
        let frame = sine_frame(&config, 440.0, 0.5);
        let t0 = Instant::now();
        let first = analyzer.process(&frame, t0);

        let silence = vec![0.0f32; config.frame_size];
        let second = analyzer.process(&silence, t0 + Duration::from_secs(1));
        assert!(
            (second.peak.power_db - first.peak.power_db).abs() < 1e-9,
            "decay=0 时静音帧后 power_db 不应变化：{} -> {}",
            first.peak.power_db,
            second.peak.power_db
        );
    }

    #[test]
    fn process_wrong_length_returns_silent() {
        let config = default_config();
        let mut analyzer = SpectrumAnalyzer::new(config.clone());
        let short = vec![0.0f32; config.frame_size - 1];
        let reading = analyzer.process(&short, Instant::now());
        assert_eq!(reading.peak.frequency_hz, 0.0);
        assert_eq!(reading.peak.power_db, DB_FLOOR);
        assert!(reading.note.is_none());
        assert_eq!(reading.rms_db, DB_FLOOR);
    }

    #[test]
    fn reset_clears_accumulation() {
        let config = default_config();
        let mut analyzer = SpectrumAnalyzer::new(config.clone());
        let frame = sine_frame(&config, 440.0, 0.5);
        let first = analyzer.process(&frame, Instant::now());
        analyzer.reset();
        // reset 后首帧 dt 兜底、累积从 0 开始，功率应回到首帧水平而非叠加抬升。
        let second = analyzer.process(&frame, Instant::now());
        assert!(
            (second.peak.power_db - first.peak.power_db).abs() < 1e-9,
            "reset 后应回到首帧能量水平：{} -> {}",
            first.peak.power_db,
            second.peak.power_db
        );
    }
}
