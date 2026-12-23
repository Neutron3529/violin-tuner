//! DSP 单元测试（对应 DESIGN.md 第 9 节）。
//!
//! 覆盖：音名计算、衰减保持逻辑、峰值检测（合成正弦波，误差 < 1%）。

use pitch_meter::dsp::{
    analyze_frame, apply_hold, note_from_freq, standard_freq, AnalysisResult, DspConfig, HoldState,
};

/// 合成正弦波样本。
fn sine(freq: f32, sample_rate: u32, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate as f32).sin()
        })
        .collect()
}

/// 构造一个带音名的分析结果（用于衰减逻辑测试）。
fn result(freq: f32, db: f32) -> AnalysisResult {
    let (note, octave, cents) = note_from_freq(freq, 440.0);
    AnalysisResult {
        freq,
        db,
        note,
        octave,
        cents,
    }
}

// ── 音名计算 ──

#[test]
fn a4_is_440hz() {
    let (note, octave, cents) = note_from_freq(440.0, 440.0);
    assert_eq!(note, "A");
    assert_eq!(octave, 4);
    assert!(cents.abs() < 0.01, "cents 应接近 0，实际 {cents}");
}

#[test]
fn e2_guitar_low() {
    // 吉他低音 E2 ≈ 82.4 Hz
    let (note, octave, cents) = note_from_freq(82.4, 440.0);
    assert_eq!(note, "E");
    assert_eq!(octave, 2);
    assert!(cents.abs() < 3.0, "cents 应接近 0，实际 {cents}");
}

#[test]
fn c4_middle_c() {
    // 中央 C ≈ 261.6 Hz
    let (note, octave, cents) = note_from_freq(261.6, 440.0);
    assert_eq!(note, "C");
    assert_eq!(octave, 4);
    assert!(cents.abs() < 3.0, "cents 应接近 0，实际 {cents}");
}

#[test]
fn a4_sharp_cents() {
    // 443 Hz 相对 440 Hz 约 +11.7 音分
    let (note, octave, cents) = note_from_freq(443.0, 440.0);
    assert_eq!(note, "A");
    assert_eq!(octave, 4);
    assert!(cents > 11.0 && cents < 12.5, "cents 应约 +11.7，实际 {cents}");
}

#[test]
fn octave_boundaries() {
    // A5 = 880 Hz
    let (note, octave, _) = note_from_freq(880.0, 440.0);
    assert_eq!(note, "A");
    assert_eq!(octave, 5);

    // A3 = 220 Hz
    let (note, octave, _) = note_from_freq(220.0, 440.0);
    assert_eq!(note, "A");
    assert_eq!(octave, 3);
}

// ── 标准音高（FR-9）──

#[test]
fn standard_freq_a4() {
    // A4 = 440 Hz，标准音就是 440.0
    assert!((standard_freq(440.0, 440.0) - 440.0).abs() < 0.01);
}

#[test]
fn standard_freq_a5() {
    // A5 = 880 Hz
    assert!((standard_freq(880.0, 440.0) - 880.0).abs() < 0.01);
}

#[test]
fn standard_freq_c4() {
    // C4 约 261.6 Hz，标准音约 261.63（440 * 2^(-9/12)）
    assert!((standard_freq(261.6, 440.0) - 261.63).abs() < 0.1);
}

#[test]
fn standard_freq_slightly_sharp_stays_on_a4() {
    // 443 Hz 略高于 A4 但不足半音，最近半音仍是 A4，标准音应是 440.0
    assert!((standard_freq(443.0, 440.0) - 440.0).abs() < 0.01);
}

// ── 衰减保持逻辑 ──

#[test]
fn hold_keeps_old_then_switches() {
    let mut state = HoldState::default();

    // 第一帧：初始 db=0，正常响度立即切换
    let loud = result(440.0, -10.0);
    let shown = apply_hold(&mut state, &loud, 0.1, 1.0);
    assert_eq!(shown, 440.0);

    // 信号消失：旧响度仍高于当前，保持旧频率
    let quiet = result(880.0, -60.0);
    let shown = apply_hold(&mut state, &quiet, 0.1, 1.0);
    assert_eq!(shown, 440.0, "旧响度未衰减到当前响度以下，应保持");
    // 衰减后 db = -10 - 1.0×0.1 = -10.1
    assert!((state.last_shown_db - (-10.1)).abs() < 1e-6);

    // 当前响度恢复超过旧响度：切换
    let loud2 = result(880.0, -5.0);
    let shown = apply_hold(&mut state, &loud2, 0.1, 1.0);
    assert_eq!(shown, 880.0, "当前响度超过旧响度，应切换");
}

#[test]
fn hold_decay_rate_scales() {
    let mut state = HoldState::default();
    state.last_shown_freq = 440.0;
    state.last_shown_db = -10.0;

    let quiet = result(880.0, -60.0);

    // decay_rate=2.0：dt=0.1 → 旧响度衰减到 -10.2，仍高于 -60 → 保持
    let shown = apply_hold(&mut state, &quiet, 0.1, 2.0);
    assert_eq!(shown, 440.0);
    assert!((state.last_shown_db - (-10.2)).abs() < 1e-6);

    // decay_rate=500.0：dt=0.1 → 旧响度衰减到 -60，不高于当前 → 切换
    let shown = apply_hold(&mut state, &quiet, 0.1, 500.0);
    assert_eq!(shown, 880.0, "高衰减率下旧响度应立即低于当前响度");
}

// ── 峰值检测 ──

#[test]
fn peak_detects_440hz() {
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
}

#[test]
fn peak_detects_82hz() {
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
fn frame_too_short_returns_none() {
    let cfg = DspConfig::default();
    let samples = sine(440.0, cfg.sample_rate, cfg.fft_size - 1);
    assert!(analyze_frame(&samples, &cfg).is_none());
}

#[test]
fn silence_returns_none() {
    let cfg = DspConfig::default();
    let samples = vec![0.0; cfg.fft_size];
    assert!(analyze_frame(&samples, &cfg).is_none());
}