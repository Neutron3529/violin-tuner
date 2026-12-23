//! iced Application：状态、消息、订阅与视图（对应 AGENTS.md 第 3 节 app.rs）。
//!
//! 数据流（DESIGN.md 5.2）：
//! subscription（~100ms 定时）→ [`Message::Tick`] → update 里从共享缓冲拉帧 →
//! [`dsp::analyze_frame`]（锁外 FFT）→ [`dsp::apply_hold`]（衰减保持）→ 更新显示状态 → view。
//!
//! 说明：分析在 update 的 Tick 分支里执行，而不是 subscription 内部——
//! iced 0.14 的 `Subscription::run_with` 要求 builder 为 fn 指针且 data 需 Hash，
//! 无法直接捕获 `Arc<Mutex<Vec<f32>>>` 共享缓冲；10Hz × 一次 8192 点 FFT 的开销
//! 完全在 UI 线程可接受范围内（NFR-2）。

use std::time::{Duration, Instant};

use iced::futures::channel::mpsc;
use iced::widget::{button, canvas, column, container, pick_list, row, text, text_input};
use iced::{Alignment, Background, Color, Element, Length, Subscription};

use crate::audio::{self, SharedSamples};
use crate::dsp::{self, AnalysisResult, DspConfig, HoldState};
use crate::ui::meter::Meter;

/// 分析更新间隔（~10Hz，NFR-2 / DESIGN.md 第 7 节）。
const ANALYSIS_INTERVAL: Duration = Duration::from_millis(100);

/// 预设列表（Violin / Guitar / Ukulele / Bass / Chromatic，纯显示）。
const PRESETS: [&str; 5] = ["Violin", "Guitar", "Ukulele", "Bass", "Chromatic"];

/// 应用消息（对应 AGENTS.md 第 3 节）。
#[derive(Debug, Clone)]
pub enum Message {
    /// 定时分析 tick（subscription 触发，间隔 ~100ms）。
    Tick(Instant),
    /// 分析结果更新。
    AnalysisUpdate(AnalysisResult),
    /// 显示频率更新（衰减保持后的频率）。
    ShownFreq(f32),
    /// 基准频率输入变化。
    RefFreqChanged(String),
    /// 衰减速率输入变化。
    DecayRateChanged(String),
    /// 暂停 / 继续切换。
    TogglePause,
    /// 预设切换。
    PresetChanged(String),
    /// 音频错误（无设备 / 打开流失败等，NFR-4）。
    AudioError(String),
}

/// 应用状态。
pub struct App {
    /// DSP 配置（ref_freq / decay_rate / fft_size 等）。
    pub dsp_cfg: DspConfig,
    /// 共享样本缓冲（音频线程写入，分析线程读取）。
    pub samples: SharedSamples,
    /// 衰减保持状态。
    pub hold_state: HoldState,
    /// 最近一次分析结果（None 表示尚未分析出有效峰值）。
    pub analysis: Option<AnalysisResult>,
    /// 衰减保持后应显示的频率（Hz）。
    pub shown_freq: f32,
    /// 是否暂停采集分析。
    pub paused: bool,
    /// 当前预设（Violin / Guitar / ...）。
    pub preset: String,
    /// 基准频率输入框文本。
    pub ref_freq_input: String,
    /// 衰减速率输入框文本。
    pub decay_rate_input: String,
    /// 音频错误信息（启动失败时显示，NFR-4）。
    pub audio_error: Option<String>,
    /// 上次 tick 时间（用于 dt 计算）。
    pub last_tick: Option<Instant>,
}

/// 初始化应用状态（由 main.rs 调用）。
///
/// `sample_rate` 为音频设备实际采集采样率（Hz），写入 DSP 配置用于 bin→Hz 换算，
/// 避免采样率错配导致频率显示偏差（如 44100Hz 设备被当成 48000Hz 分析）；
/// 采集启动失败时由调用方传入默认值 48000 兜底。
pub fn boot(samples: SharedSamples, sample_rate: u32, audio_error: Option<String>) -> App {
    App {
        dsp_cfg: DspConfig {
            sample_rate,
            ..Default::default()
        },
        samples,
        hold_state: HoldState::default(),
        analysis: None,
        shown_freq: 0.0,
        paused: false,
        preset: PRESETS[0].to_string(),
        ref_freq_input: "440.0".to_string(),
        decay_rate_input: "1.0".to_string(),
        audio_error,
        last_tick: None,
    }
}

/// 更新逻辑：处理消息并更新状态。
pub fn update(app: &mut App, message: Message) {
    match message {
        Message::Tick(now) => {
            // 暂停时仍记录时间，避免恢复后 dt 跨越暂停区间导致衰减异常
            if app.paused {
                app.last_tick = Some(now);
                return;
            }

            let dt = app
                .last_tick
                .map(|t| now.saturating_duration_since(t).as_secs_f32())
                .unwrap_or(ANALYSIS_INTERVAL.as_secs_f32());
            app.last_tick = Some(now);

            // 锁内只拷贝最近一帧样本，FFT 在锁外做（AGENTS.md 第 5 节）
            if let Some(frame) = audio::take_recent(&app.samples, app.dsp_cfg.fft_size)
                && let Some(result) = dsp::analyze_frame(&frame, &app.dsp_cfg)
            {
                // 衰减保持逻辑：决定本帧显示旧频率还是新频率
                app.shown_freq =
                    dsp::apply_hold(&mut app.hold_state, &result, dt, app.dsp_cfg.decay_rate);
                app.analysis = Some(result);
            }
        }
        Message::AnalysisUpdate(result) => {
            // 预留：若未来改为 subscription 内分析，可直接由该消息更新结果
            app.analysis = Some(result);
        }
        Message::ShownFreq(freq) => {
            app.shown_freq = freq;
        }
        Message::RefFreqChanged(value) => {
            app.ref_freq_input = value.clone();
            if let Ok(v) = value.trim().parse::<f32>() {
                // DESIGN.md 第 7 节：ref_freq 范围 400~480
                if (400.0..=480.0).contains(&v) {
                    app.dsp_cfg.ref_freq = v;
                }
            }
        }
        Message::DecayRateChanged(value) => {
            app.decay_rate_input = value.clone();
            if let Ok(v) = value.trim().parse::<f32>() {
                // DESIGN.md 第 7 节：decay_rate 范围 0.5~10
                if (0.5..=10.0).contains(&v) {
                    app.dsp_cfg.decay_rate = v;
                }
            }
        }
        Message::TogglePause => {
            app.paused = !app.paused;
        }
        Message::PresetChanged(value) => {
            app.preset = value;
        }
        Message::AudioError(err) => {
            app.audio_error = Some(err);
        }
    }
}

/// 订阅：定时触发分析（后台线程 + mpsc，不依赖 backend 的 time 模块）。
///
/// 每 `ANALYSIS_INTERVAL` 发送一个 [`Instant`]，update 收到后执行分析。
pub fn subscription(_app: &App) -> Subscription<Message> {
    Subscription::run_with(ANALYSIS_INTERVAL, tick_stream).map(Message::Tick)
}

/// 后台定时线程：每 interval 向 channel 发送一个 Instant。
///
/// 接收端（stream）被 drop 后 `try_send` 失败，线程自然退出，无泄漏。
fn tick_stream(interval: &Duration) -> mpsc::Receiver<Instant> {
    // 先把引用复制成 owned 值（Duration: Copy），闭包才能跨 thread::spawn 的 'static 要求
    let interval = *interval;
    let (mut tx, rx) = mpsc::channel(1);
    std::thread::spawn(move || loop {
        std::thread::sleep(interval);
        if tx.try_send(Instant::now()).is_err() {
            break;
        }
    });
    rx
}

/// 视图（DESIGN.md 第 4 节布局）：
/// 音分计 → 八度 + 音名 → Hz + dB → 模式标签 → 控制区（基准 / 衰减 / 暂停）。
pub fn view(app: &App) -> Element<'_, Message> {
    // 显示内容：衰减保持后的频率 + 当前帧响度；未分析时显示占位符
    let (note, octave, cents, db_text, freq_text, std_text) = match &app.analysis {
        Some(result) => {
            let (note, octave, cents) =
                dsp::note_from_freq(app.shown_freq, app.dsp_cfg.ref_freq);
            let std_freq = dsp::standard_freq(app.shown_freq, app.dsp_cfg.ref_freq);
            (
                note,
                octave.to_string(),
                cents,
                format!("{:.1} dB", result.db),
                format!("{:.1} Hz", app.shown_freq),
                format!("标准 {}{} {:.1} Hz", note, octave, std_freq),
            )
        }
        None => (
            "—",
            String::new(),
            0.0,
            "--.- dB".to_string(),
            "--.- Hz".to_string(),
            String::new(),
        ),
    };

    let error_banner = app.audio_error.as_ref().map(|err| {
        text(err)
            .size(14.0)
            .color(Color::from_rgb(0.95, 0.35, 0.35))
    });

    let content = column![
        error_banner,
        canvas(Meter::new(cents))
            .width(Length::Fill)
            .height(Length::Fixed(120.0)),
        row![
            text(octave).size(40.0),
            text(note).size(100.0),
        ]
        .spacing(12),
        row![text(freq_text).size(18.0), text(db_text).size(18.0)].spacing(24),
        text(std_text).size(14.0),
        pick_list(
            PRESETS.iter().map(|&s| s.to_string()).collect::<Vec<String>>(),
            Some(app.preset.clone()),
            Message::PresetChanged,
        ),
        row![
            text("A4 基准:").size(14.0),
            text_input("440.0", &app.ref_freq_input)
                .on_input(Message::RefFreqChanged)
                .size(14.0)
                .width(80.0),
            text("Hz").size(14.0),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        row![
            text("衰减速率:").size(14.0),
            text_input("1.0", &app.decay_rate_input)
                .on_input(Message::DecayRateChanged)
                .size(14.0)
                .width(80.0),
            text("dB/s").size(14.0),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        button(if app.paused { "继续" } else { "暂停" })
            .on_press(Message::TogglePause),
    ]
    .spacing(14)
    .padding(20)
    .align_x(Alignment::Center);

    container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb(0.1, 0.1, 0.1))),
            ..container::Style::default()
        })
        .into()
}
