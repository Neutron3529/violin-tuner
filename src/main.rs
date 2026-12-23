//! pitch-meter 入口：初始化共享状态，启动音频采集与 iced 应用。

use std::sync::{Arc, Mutex};

use iced::{window, Size, Theme};

use pitch_meter::{app, audio};

/// 共享缓冲上限：fft_size(8192) + 分析周期余量（100ms @ 48kHz ≈ 4800，取整）。
const MAX_SAMPLES: usize = 16384;

fn main() -> iced::Result {
    // 共享样本缓冲：音频线程写入，分析线程读取
    let samples: audio::SharedSamples = Arc::new(Mutex::new(Vec::new()));

    // 启动音频采集；失败不 panic，错误显示在 UI（NFR-4）
    let audio_error = match audio::start_capture(samples.clone(), MAX_SAMPLES) {
        Ok(stream) => {
            // stream 必须保持存活才能持续采集：泄漏到进程结束
            // （GUI 关闭时进程退出，ALSA 资源由 OS 回收）
            std::mem::forget(stream);
            None
        }
        Err(e) => {
            eprintln!("音频采集启动失败: {e}");
            Some(e.to_string())
        }
    };

    iced::application(
        move || app::boot(samples.clone(), audio_error.clone()),
        app::update,
        app::view,
    )
    .title("Pitch Meter")
    .subscription(app::subscription)
    .theme(Theme::Dark)
    .window(window::Settings {
        size: Size::new(420.0, 640.0),
        ..Default::default()
    })
    .run()
}
