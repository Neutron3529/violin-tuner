//! Tauri 命令（`DESIGN.md` §6 契约，签名定死）。
//!
//! 参数校验归本层：`hz ∈ [415.0, 466.0]`、`db_per_sec ∈ [0.0, 100.0]`，
//! 越界返回 `Err(String)`；`tuner-core` 的 setter 不做范围校验。
//! 参数修改同步更新 `Settings` 镜像，并通过指令 channel 转发给音频线程
//! （未采集时只更新镜像，下次 `start_capture` 生效）。

use std::sync::{Mutex, MutexGuard};

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::audio::{self, AudioCommand};
use crate::AppState;

/// 输入设备信息（前端设备下拉用）。
#[derive(Debug, Clone, Serialize)]
pub struct InputDeviceInfo {
    /// 稳定设备 id（`DeviceId` 的 `Display`，如 `"alsa:hw:0,0"`）。
    pub id: String,
    /// 设备显示名。
    pub name: String,
    /// 是否为系统默认输入设备。
    pub is_default: bool,
}

/// 应用设置镜像（`get_settings` 返回；`capturing` 反映当前采集状态）。
#[derive(Debug, Clone, Serialize)]
pub struct Settings {
    /// 基准音 A4（Hz），默认 440.0。
    pub reference_a4_hz: f64,
    /// 累积能量衰减速率（dB/s），默认 10.0。
    pub decay_db_per_sec: f64,
    /// 当前（或默认期望）采样率（Hz）；采集后反映设备实际值。
    pub sample_rate: u32,
    /// FFT 点数，固定 4096。
    pub frame_size: usize,
    /// 是否正在采集。
    pub capturing: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            reference_a4_hz: 440.0,
            decay_db_per_sec: 10.0,
            sample_rate: 48000,
            frame_size: 4096,
            capturing: false,
        }
    }
}

/// 锁定 `Mutex`，锁损坏（poisoned）时返回 `Err` 而非 panic。
fn lock_or_err<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, String> {
    mutex.lock().map_err(|_| "状态锁已损坏".to_string())
}

/// 列出本机输入设备。
#[tauri::command]
pub fn list_input_devices() -> Result<Vec<InputDeviceInfo>, String> {
    audio::enumerate_input_devices()
}

/// 开始采集：已在采集时返回 `Err`；设备打开 / 启动失败时返回 `Err` 且不改动镜像。
#[tauri::command]
pub fn start_capture(
    app: AppHandle,
    state: State<'_, AppState>,
    device_id: Option<String>,
) -> Result<(), String> {
    {
        let guard = lock_or_err(&state.capture)?;
        if guard.is_some() {
            return Err("已在采集中".to_string());
        }
    }
    let (reference_a4_hz, decay_db_per_sec) = {
        let settings = lock_or_err(&state.settings)?;
        (settings.reference_a4_hz, settings.decay_db_per_sec)
    };

    let (control, sample_rate) =
        audio::start_capture(app, device_id, reference_a4_hz, decay_db_per_sec)?;

    // 竞态兜底：启动期间另一线程已占位，停掉刚建的采集再报错。
    {
        let mut guard = lock_or_err(&state.capture)?;
        if guard.is_some() {
            control.stop();
            return Err("已在采集中".to_string());
        }
        *guard = Some(control);
    }
    if let Ok(mut settings) = state.settings.lock() {
        settings.sample_rate = sample_rate;
        settings.capturing = true;
    }
    Ok(())
}

/// 停止采集：未采集时幂等返回 `Ok`；已采集时发 `Stop` 并 join 音频线程。
#[tauri::command]
pub fn stop_capture(state: State<'_, AppState>) -> Result<(), String> {
    let control = lock_or_err(&state.capture)?.take();
    if let Some(control) = control {
        control.stop();
    }
    if let Ok(mut settings) = state.settings.lock() {
        settings.capturing = false;
    }
    Ok(())
}

/// 设置基准音 A4（Hz），范围 `[415.0, 466.0]`，越界返回 `Err`。
#[tauri::command]
pub fn set_reference_a4(state: State<'_, AppState>, hz: f64) -> Result<(), String> {
    if !(415.0..=466.0).contains(&hz) {
        return Err(format!("基准音 A4 必须在 415.0..=466.0 Hz 之间，收到 {hz}"));
    }
    lock_or_err(&state.settings)?.reference_a4_hz = hz;
    if let Ok(guard) = state.capture.lock() {
        if let Some(control) = guard.as_ref() {
            control.send_command(AudioCommand::SetA4(hz));
        }
    }
    Ok(())
}

/// 设置累积能量衰减速率（dB/s），范围 `[0.0, 100.0]`，越界返回 `Err`。
#[tauri::command]
pub fn set_decay_db_per_sec(state: State<'_, AppState>, db_per_sec: f64) -> Result<(), String> {
    if !(0.0..=100.0).contains(&db_per_sec) {
        return Err(format!(
            "衰减速率必须在 0.0..=100.0 dB/s 之间，收到 {db_per_sec}"
        ));
    }
    lock_or_err(&state.settings)?.decay_db_per_sec = db_per_sec;
    if let Ok(guard) = state.capture.lock() {
        if let Some(control) = guard.as_ref() {
            control.send_command(AudioCommand::SetDecay(db_per_sec));
        }
    }
    Ok(())
}

/// 读取设置镜像。
#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    match state.settings.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}
