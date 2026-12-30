//! tuner 应用库入口：`run()` 负责 Wayland 检查与 Tauri 应用构建。
//!
//! 命令注册与 `AppState` 见 `DESIGN.md` §6：`AppState` 持有 `Mutex<Settings>`
//! 镜像值（供 `get_settings`）与 `Mutex<Option<CaptureControl>>`（音频线程的
//! 指令发送端与 JoinHandle）。

pub mod audio;
pub mod commands;

use std::sync::Mutex;

use commands::Settings;

/// 应用全局状态。
pub struct AppState {
    /// 设置镜像值：参数修改先更新镜像，再转发给音频线程。
    pub settings: Mutex<Settings>,
    /// 当前采集的控制句柄；未采集时为 `None`。
    pub capture: Mutex<Option<audio::CaptureControl>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            settings: Mutex::new(Settings::default()),
            capture: Mutex::new(None),
        }
    }
}

/// 构建并运行 Tauri 应用。
///
/// 仅支持 Wayland：未设置 `WAYLAND_DISPLAY` 时明确报错并退出，
/// 不回退到 X11。
pub fn run() {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!(
            "错误：未检测到 WAYLAND_DISPLAY 环境变量，本应用仅支持 Wayland 会话，无法启动（不回退到 X11）。"
        );
        std::process::exit(1);
    }

    tauri::Builder::default()
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            commands::list_input_devices,
            commands::start_capture,
            commands::stop_capture,
            commands::set_reference_a4,
            commands::set_decay_db_per_sec,
            commands::get_settings,
        ])
        .run(tauri::generate_context!())
        .expect("运行 Tauri 应用失败");
}
