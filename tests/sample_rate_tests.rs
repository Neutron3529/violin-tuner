//! 采样率错配回归测试（对应 bug：440Hz 音叉显示 481.0 Hz）。
//!
//! 根因：采集设备实际采样率可能是 44100Hz（如回退到 Realtek ALC274 hw 设备时），
//! 而 DSP 一直按默认 48000Hz 换算 bin→Hz，频率被放大 48000/44100 ≈ 1.0884 倍
//! （440 × 1.0884 ≈ 478.9，加上插值误差 ≈ 481）。
//! 修复：main.rs 把设备实际采样率写入 [`DspConfig::sample_rate`]。
//!
//! 覆盖：
//! 1. 440Hz 信号在 44100Hz 采样率下分析，应输出 ≈440Hz（误差 < 1%）；
//! 2. 440Hz 信号在 48000Hz 默认配置下分析，仍正常（默认配置回归）；
//! 3. 复现根因：44100Hz 采集的 440Hz 信号被默认 48000Hz 配置分析，
//!    结果应明显偏高（≈479Hz），证明错配确实存在且修复方向正确。

use pitch_meter::dsp::{analyze_frame, DspConfig};

/// 合成正弦波样本（与 tests/dsp_tests.rs 顶部的 sine 辅助函数实现一致）。
fn sine(freq: f32, sample_rate: u32, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate as f32).sin()
        })
        .collect()
}

/// 440Hz 信号 @ 44100Hz 采集：DSP 显式配置 sample_rate = 44100 后应输出 ≈440Hz。
#[test]
fn analyze_440hz_captured_at_44100() {
    let cfg = DspConfig {
        sample_rate: 44100,
        ..Default::default()
    };
    let samples = sine(440.0, cfg.sample_rate, cfg.fft_size);
    let result = analyze_frame(&samples, &cfg).expect("应有峰值");
    assert!(
        (result.freq - 440.0).abs() < 440.0 * 0.01,
        "44100Hz 下 440Hz 频率误差应 < 1%，实际 {}",
        result.freq
    );
    assert_eq!(result.note, "A");
    assert_eq!(result.octave, 4);
}

/// 440Hz 信号 @ 48000Hz 采集：默认配置仍正常（回归测试）。
#[test]
fn analyze_440hz_captured_at_48000() {
    let cfg = DspConfig::default();
    let samples = sine(440.0, cfg.sample_rate, cfg.fft_size);
    let result = analyze_frame(&samples, &cfg).expect("应有峰值");
    assert!(
        (result.freq - 440.0).abs() < 440.0 * 0.01,
        "48000Hz 下 440Hz 频率误差应 < 1%，实际 {}",
        result.freq
    );
    assert_eq!(result.note, "A");
    assert_eq!(result.octave, 4);
}

/// 复现根因：44100Hz 采集的 440Hz 信号若被默认 48000Hz 配置分析，
/// 频率会被放大 48000/44100 ≈ 1.0884 倍（440 × 1.0884 ≈ 478.9），明显高于 440Hz。
/// 这是修复前 440Hz 音叉显示 481.0 Hz 的直接原因。
#[test]
fn mismatched_sample_rate_inflates_frequency() {
    // 44100Hz 采集的 440Hz 正弦
    let samples = sine(440.0, 44100, DspConfig::default().fft_size);
    // 用默认 48000Hz 配置分析（模拟修复前的错配行为）
    let cfg_wrong = DspConfig::default();
    let result = analyze_frame(&samples, &cfg_wrong).expect("应有峰值");
    assert!(
        result.freq > 460.0,
        "错配频率应明显高于真实频率 440Hz，实际 {}",
        result.freq
    );
    // 理论值 440 × 48000/44100 ≈ 478.9，允许 ±5Hz 波动（插值误差）
    assert!(
        (result.freq - 478.9).abs() < 5.0,
        "错配时应输出 ≈479Hz（根因复现），实际 {}",
        result.freq
    );
}