//! 数字信号处理模块：FFT 峰值检测、音名/音分计算、衰减保持逻辑。
//!
//! 全部对外接口均为纯函数，不依赖音频设备与 GUI，便于单元测试（见 `tests/dsp_tests.rs`）。
//!
//! 数据流（对应 DESIGN.md 第 6 节）：
//! 1. [`analyze_frame`] 对一帧 f32 样本做 Hann 加窗 + FFT，在 `[freq_min, freq_max]`
//!    范围内找能量最高的 bin，用抛物线插值把频率精度提升到亚 bin 级；
//! 2. [`note_from_freq`] 把频率换算成音名、八度与音分偏移；
//! 3. [`apply_hold`] 实现「衰减保持」交互：信号消失后显示频率保持一段时间，
//!    直到当前响度超过按 [`DspConfig::decay_rate`] 衰减后的旧响度才切换。

use rustfft::num_complex::Complex;
use rustfft::FftPlanner;

/// 音名表：C=0 … B=11，A4 对应 index 9。
const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// FFT 与音频分析的配置参数（对应 DESIGN.md 第 5.4 节）。
#[derive(Debug, Clone, PartialEq)]
pub struct DspConfig {
    /// 采样率（Hz），默认 48000。
    pub sample_rate: u32,
    /// FFT 帧长，默认 8192，可配置 4096 / 8192 / 16384。
    pub fft_size: usize,
    /// A4 基准频率（Hz），默认 440.0。
    pub ref_freq: f32,
    /// 衰减保持速率（dB/s），默认 1.0，可配置 0.5~10。
    pub decay_rate: f32,
    /// 峰值搜索频率下限（Hz），默认 40.0。
    pub freq_min: f32,
    /// 峰值搜索频率上限（Hz），默认 2000.0。
    pub freq_max: f32,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48000,
            fft_size: 8192,
            ref_freq: 440.0,
            decay_rate: 1.0,
            freq_min: 40.0,
            freq_max: 2000.0,
        }
    }
}

/// 一帧分析的结果（对应 DESIGN.md 第 5.4 节）。
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisResult {
    /// 能量最高频率（Hz），经抛物线插值精化。
    pub freq: f32,
    /// 该频率的响度（dBFS），0 dB 为满 Scale。
    pub db: f32,
    /// 音名 "C".."B"。
    pub note: &'static str,
    /// 八度数字（C4=4 起）。
    pub octave: u8,
    /// 音分偏移，显示前已钳制到 ±50。
    pub cents: f32,
}

/// 衰减保持逻辑的状态：只记录上一时刻显示的频率与响度，无历史记忆。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HoldState {
    /// 上一时刻显示的频率（Hz）。
    pub last_shown_freq: f32,
    /// 上一时刻显示的响度（dBFS）。
    pub last_shown_db: f32,
}

/// 由频率计算音名、八度与音分偏移（DESIGN.md 6.3）。
///
/// 返回 `(音名, 八度, 音分偏移)`，音分为相对最近半音的偏移（未钳制，正负均可）。
///
/// # Examples
///
/// ```
/// use pitch_meter::dsp::note_from_freq;
///
/// // A4 = 440 Hz，0 音分
/// let (note, octave, cents) = note_from_freq(440.0, 440.0);
/// assert_eq!(note, "A");
/// assert_eq!(octave, 4);
/// assert!(cents.abs() < 0.01);
///
/// // 吉他低音 E2 ≈ 82.4 Hz
/// let (note, octave, cents) = note_from_freq(82.4, 440.0);
/// assert_eq!(note, "E");
/// assert_eq!(octave, 2);
/// assert!(cents.abs() < 3.0);
/// ```
pub fn note_from_freq(freq: f32, ref_freq: f32) -> (&'static str, u8, f32) {
    // n_semitones = 12 × log2(f / ref)，相对 A4 的半音数（浮点）
    let n_semitones = 12.0 * (freq / ref_freq).log2();
    let nearest = n_semitones.round() as i32;

    // note_index = (9 + nearest) mod 12（处理负数，A4 对应 index 9）
    let note_index = (((9 + nearest) % 12 + 12) % 12) as usize;
    // octave = 4 + floor((9 + nearest) / 12)
    let octave = 4 + (9 + nearest).div_euclid(12);

    // cents = 100 × (n_semitones - nearest)，1 半音 = 100 音分
    let cents = 100.0 * (n_semitones - nearest as f32);

    (NOTE_NAMES[note_index], octave as u8, cents)
}

/// 标准音高计算（FR-9，DESIGN.md 6.3）：最接近半音的理想频率（Hz）。
///
/// 把 freq 换算成相对 ref_freq 的半音数，四舍五入到最近半音，
/// 再代回十二平均律得到该音「应该是多少 Hz」，作为调音靶子。
///
/// # Examples
///
/// ```
/// use pitch_meter::dsp::standard_freq;
///
/// // A4 = 440 Hz，标准音就是 440.0
/// assert!((standard_freq(440.0, 440.0) - 440.0).abs() < 0.01);
/// // A5 = 880 Hz
/// assert!((standard_freq(880.0, 440.0) - 880.0).abs() < 0.01);
/// // C4 ≈ 261.6 Hz，标准音约 261.63
/// assert!((standard_freq(261.6, 440.0) - 261.63).abs() < 0.1);
/// ```
pub fn standard_freq(freq: f32, ref_freq: f32) -> f32 {
    // n_semitones = 12 × log2(f / ref)，nearest = round(n_semitones)
    let n_semitones = 12.0 * (freq / ref_freq).log2();
    let nearest = n_semitones.round();
    // standard_freq = ref × 2^(nearest / 12)
    ref_freq * (nearest / 12.0).exp2()
}

/// 衰减保持逻辑（DESIGN.md 6.4，核心交互）。
///
/// 每帧计算 `effective_prev_db = last_shown_db - decay_rate × dt`：
/// - 若旧响度（按速率衰减后）仍不低于当前响度，继续显示旧频率，并把旧响度衰减；
/// - 否则切换到当前频率，并把状态更新为当前频率与响度。
///
/// 返回本帧应显示的频率（Hz）。
pub fn apply_hold(
    state: &mut HoldState,
    current: &AnalysisResult,
    dt: f32,
    decay_rate: f32,
) -> f32 {
    // 初始状态（尚无历史显示）：直接切换到当前频率。
    // 频率恒 > 0（峰值检测下限 freq_min），0.0 只可能是 HoldState::default()，
    // 可安全作为「无历史」哨兵，避免第一帧就"保持"无意义的 0 Hz。
    if state.last_shown_freq <= 0.0 {
        state.last_shown_freq = current.freq;
        state.last_shown_db = current.db;
        return current.freq;
    }

    let effective_prev_db = state.last_shown_db - decay_rate * dt;

    if effective_prev_db >= current.db {
        // 继续显示之前的频率，响度按速率继续衰减
        state.last_shown_db = effective_prev_db;
        state.last_shown_freq
    } else {
        // 切换到当前频率，状态更新为当前值
        state.last_shown_freq = current.freq;
        state.last_shown_db = current.db;
        current.freq
    }
}

/// 分析一帧样本：Hann 加窗 → FFT → 峰值检测（抛物线插值）→ 音名/音分。
///
/// 样本不足 [`DspConfig::fft_size`] 时返回 `None`；帧内没有高于搜索下限的
/// 有效峰值（全零或 DC）时也返回 `None`。
///
/// # Examples
///
/// ```
/// use pitch_meter::dsp::{analyze_frame, DspConfig};
///
/// let cfg = DspConfig::default();
/// // 合成 440 Hz 正弦波
/// let samples: Vec<f32> = (0..cfg.fft_size)
///     .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48000.0).sin())
///     .collect();
///
/// let result = analyze_frame(&samples, &cfg).expect("应有峰值");
/// assert!((result.freq - 440.0).abs() < 440.0 * 0.01);
/// assert_eq!(result.note, "A");
/// assert_eq!(result.octave, 4);
/// ```
pub fn analyze_frame(samples: &[f32], cfg: &DspConfig) -> Option<AnalysisResult> {
    if samples.len() < cfg.fft_size {
        return None;
    }

    let n = cfg.fft_size;
    let frame = &samples[..n];

    // Hann 窗加窗：w[i] = 0.5 × (1 - cos(2πi / (N-1)))
    let mut buffer: Vec<Complex<f32>> = Vec::with_capacity(n);
    for (i, &sample) in frame.iter().enumerate() {
        let window =
            0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / (n - 1) as f32).cos());
        buffer.push(Complex::new(sample * window, 0.0));
    }

    // FFT（rustfft RealFft 路径：f32 输入 → 复数谱）
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n);
    fft.process(&mut buffer);

    // 幅度谱 |X[k]| × 2 / N，排除 DC，在 [freq_min, freq_max] 内找最大 bin
    let bin_hz = cfg.sample_rate as f32 / n as f32;
    let min_bin = (cfg.freq_min / bin_hz).ceil().max(1.0) as usize;
    let max_bin = ((cfg.freq_max / bin_hz).floor() as usize).min(n / 2 - 1);

    let mut peak_amp = 0.0f32;
    let mut peak_bin = 0usize;
    for (offset, bin) in buffer[min_bin..=max_bin].iter().enumerate() {
        // 单边谱补偿 ×2/N，再乘 Hann 窗相干增益补偿 ×2（窗内均值 ≈ 0.5），
        // 使满幅正弦在峰值处幅度 ≈ 1.0（0 dBFS = 满 Scale）
        let amp = bin.norm() * 4.0 / n as f32;
        if amp > peak_amp {
            peak_amp = amp;
            peak_bin = min_bin + offset;
        }
    }

    if peak_bin == 0 || peak_amp <= 0.0 {
        // 没有有效峰值（全零帧或仅 DC）
        return None;
    }

    // 抛物线插值：用峰值 bin 及左右相邻 bin 的幅度拟合，精化到亚 bin 级
    let freq = parabolic_frequency(&buffer, peak_bin, bin_hz);
    // dBFS：peak_amp 已归一化到全 Scale，0 dB = 满 Scale
    let db = 20.0 * peak_amp.max(1e-9).log10();

    let (note, octave, cents) = note_from_freq(freq, cfg.ref_freq);

    Some(AnalysisResult {
        freq,
        db,
        note,
        octave,
        cents: cents.clamp(-50.0, 50.0),
    })
}

/// 用峰值 bin 及左右相邻 bin 的幅度做抛物线拟合，返回精化后的频率（Hz）。
///
/// 标准公式：顶点偏移 `p = 0.5 × (α - γ) / (α - 2β + γ)`，
/// 其中 α、β、γ 分别是峰值 bin 左、中、右相邻 bin 的幅度；
/// 频率 = (peak + p) × bin_hz。边界处退化为原始 bin 频率。
fn parabolic_frequency(buffer: &[Complex<f32>], peak: usize, bin_hz: f32) -> f32 {
    let (alpha, beta, gamma) = if peak > 0 && peak + 1 < buffer.len() {
        (buffer[peak - 1].norm(), buffer[peak].norm(), buffer[peak + 1].norm())
    } else {
        let amp = buffer[peak].norm();
        (amp, amp, amp)
    };

    let denom = alpha - 2.0 * beta + gamma;
    let delta = if denom.abs() > f32::EPSILON {
        // 峰值处二阶导为负，p 理论范围 (-0.5, 0.5)，钳制防意外
        (0.5 * (alpha - gamma) / denom).clamp(-0.5, 0.5)
    } else {
        0.0
    };

    (peak as f32 + delta) * bin_hz
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 合成正弦波样本。
    fn sine(freq: f32, sample_rate: u32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate as f32).sin())
            .collect()
    }

    #[test]
    fn note_from_freq_a4() {
        let (note, octave, cents) = note_from_freq(440.0, 440.0);
        assert_eq!(note, "A");
        assert_eq!(octave, 4);
        assert!(cents.abs() < 0.01, "cents 应接近 0，实际 {cents}");
    }

    #[test]
    fn note_from_freq_e2() {
        // 吉他低音 E2 ≈ 82.4 Hz
        let (note, octave, cents) = note_from_freq(82.4, 440.0);
        assert_eq!(note, "E");
        assert_eq!(octave, 2);
        assert!(cents.abs() < 3.0, "cents 应接近 0，实际 {cents}");
    }

    #[test]
    fn note_from_freq_c4() {
        // 中央 C ≈ 261.6 Hz
        let (note, octave, cents) = note_from_freq(261.6, 440.0);
        assert_eq!(note, "C");
        assert_eq!(octave, 4);
        assert!(cents.abs() < 3.0, "cents 应接近 0，实际 {cents}");
    }

    #[test]
    fn note_from_freq_sharp() {
        // 443 Hz 相对 440 Hz 约 +11.7 音分
        let (note, octave, cents) = note_from_freq(443.0, 440.0);
        assert_eq!(note, "A");
        assert_eq!(octave, 4);
        assert!(cents > 11.0 && cents < 12.5, "cents 应约 +11.7，实际 {cents}");
    }

    #[test]
    fn note_from_freq_octave_boundaries() {
        // A5 = 880 Hz
        let (note, octave, _) = note_from_freq(880.0, 440.0);
        assert_eq!(note, "A");
        assert_eq!(octave, 5);

        // A3 = 220 Hz
        let (note, octave, _) = note_from_freq(220.0, 440.0);
        assert_eq!(note, "A");
        assert_eq!(octave, 3);
    }

    #[test]
    fn analyze_frame_sine_440() {
        let cfg = DspConfig::default();
        let samples = sine(440.0, cfg.sample_rate, cfg.fft_size);
        let result = analyze_frame(&samples, &cfg).expect("应有峰值");
        // 抛物线插值后误差应 < 1%
        assert!(
            (result.freq - 440.0).abs() < 440.0 * 0.01,
            "频率误差过大：{}",
            result.freq
        );
        assert_eq!(result.note, "A");
        assert_eq!(result.octave, 4);
        // 满幅正弦波 dB 应接近 0
        assert!(result.db > -3.0, "dB 应接近 0，实际 {}", result.db);
    }

    #[test]
    fn analyze_frame_sine_82() {
        let cfg = DspConfig::default();
        let samples = sine(82.0, cfg.sample_rate, cfg.fft_size);
        let result = analyze_frame(&samples, &cfg).expect("应有峰值");
        // 82 Hz 在 40~2000 Hz 搜索范围内，误差应 < 1%
        assert!(
            (result.freq - 82.0).abs() < 82.0 * 0.01,
            "频率误差过大：{}",
            result.freq
        );
        assert_eq!(result.note, "E");
        assert_eq!(result.octave, 2);
    }

    #[test]
    fn analyze_frame_too_short() {
        let cfg = DspConfig::default();
        let samples = sine(440.0, cfg.sample_rate, cfg.fft_size - 1);
        assert!(analyze_frame(&samples, &cfg).is_none());
    }

    #[test]
    fn analyze_frame_silence() {
        let cfg = DspConfig::default();
        let samples = vec![0.0; cfg.fft_size];
        assert!(analyze_frame(&samples, &cfg).is_none());
    }

    #[test]
    fn apply_hold_keeps_then_switches() {
        let mut state = HoldState::default();

        // 第一帧：初始 db=0，任何正常响度都会切换
        let current = AnalysisResult {
            freq: 440.0,
            db: -10.0,
            note: "A",
            octave: 4,
            cents: 0.0,
        };
        let shown = apply_hold(&mut state, &current, 0.1, 1.0);
        assert_eq!(shown, 440.0);
        assert_eq!(state.last_shown_freq, 440.0);
        assert!((state.last_shown_db - (-10.0)).abs() < 1e-6);

        // 信号消失（当前响度大幅下降）：衰减保持，仍显示旧频率
        let quiet = AnalysisResult {
            freq: 880.0,
            db: -60.0,
            note: "A",
            octave: 5,
            cents: 0.0,
        };
        let shown = apply_hold(&mut state, &quiet, 0.1, 1.0);
        assert_eq!(shown, 440.0, "旧响度未衰减到当前响度以下，应保持");
        assert_eq!(state.last_shown_freq, 440.0);
        // 衰减后 db = -10 - 1.0×0.1 = -10.1
        assert!((state.last_shown_db - (-10.1)).abs() < 1e-6);

        // 当前响度恢复超过衰减后的旧响度：切换
        let loud = AnalysisResult {
            freq: 880.0,
            db: -5.0,
            note: "A",
            octave: 5,
            cents: 0.0,
        };
        let shown = apply_hold(&mut state, &loud, 0.1, 1.0);
        assert_eq!(shown, 880.0, "当前响度超过旧响度，应切换");
        assert_eq!(state.last_shown_freq, 880.0);
    }

    #[test]
    fn apply_hold_decay_rate_scales() {
        let mut state = HoldState::default();
        state.last_shown_freq = 440.0;
        state.last_shown_db = -10.0;

        let quiet = AnalysisResult {
            freq: 880.0,
            db: -60.0,
            note: "A",
            octave: 5,
            cents: 0.0,
        };

        // decay_rate = 2.0：dt=0.1 后旧响度衰减到 -10.2，仍高于 -60，保持
        let shown = apply_hold(&mut state, &quiet, 0.1, 2.0);
        assert_eq!(shown, 440.0);
        assert!((state.last_shown_db - (-10.2)).abs() < 1e-6);

        // decay_rate = 500.0：dt=0.1 后旧响度衰减到 -60，等于当前响度 → 切换
        let shown = apply_hold(&mut state, &quiet, 0.1, 500.0);
        assert_eq!(shown, 880.0, "高衰减率下旧响度应立即低于当前响度");
    }
}