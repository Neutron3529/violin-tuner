# 麦克风调音器 (Tuner) — 设计文档

## 1. 目标与需求

- 用 Rust 读取麦克风声音，实时计算**能量最高的频率**并显示。
- 图形界面用 **Tauri** 完成，**只支持 Wayland**，不做 X11 fallback。
- 显示内容参考商品图（见附件 `ET-05V` 小提琴调音器）：
  - 当前音高（Hz）
  - 音名（如 `A4`）与相对目标音高的偏移（cents，-50..+50）
  - 当前累积能量最高频率对应的**分贝数**（dB）
  - `-50 / 0 / +50` 偏移刻度条，中间绿色、两侧由黄渐红
- **基准音**：A4 = 440 Hz，可在界面修改。
- **累积能量指数衰减**：每帧更新时，新累积能量 = 本帧各频率能量 + 之前累积能量 × 衰减因子；
  衰减速率默认 **10.0 dB/s**，是 `f64` 参数，可在图形界面调整（范围 0.0..=100.0）。

## 2. 总体架构

```
麦克风 → cpal(ALSA, 经 PipeWire 兼容层) → 音频线程
        → 定长 chunk → 按 hop 切帧(50% 重叠) → tuner-core::SpectrumAnalyzer
        → TunerReading → AppHandle.emit("tuner:reading") (节流 20 Hz)
        → 前端(Vite + TypeScript, vanilla DOM) 渲染

参数修改：前端 invoke → Tauri command → 指令 channel → 音频线程内 analyzer
```

- `crates/tuner-core`：纯逻辑库，零 Tauri / 零音频依赖，可独立单测。
  负责 Hann 窗 + FFT（rustfft）、能量累积、峰值插值、音名 / cents 计算。
- `src-tauri`：Tauri v2 应用。负责 cpal 采集线程、command、事件推送、Wayland 检查。
- `frontend`：Vite + TypeScript 前端，只通过 `@tauri-apps/api` 的 `invoke` / `listen` 与后端通信。

## 3. 目录结构

```
Cargo.toml                  # workspace 根，成员: crates/tuner-core, src-tauri
crates/tuner-core/
  Cargo.toml
  src/lib.rs                # 全部纯逻辑 + 单测
src-tauri/
  Cargo.toml
  build.rs
  tauri.conf.json
  src/main.rs               # 薄入口，调用 tuner_lib::run()
  src/lib.rs                # run()、AppState、命令注册、Wayland 检查
  src/audio.rs              # cpal 采集线程、帧切分、事件推送
  src/commands.rs           # #[tauri::command] 函数
frontend/
  package.json
  vite.config.ts            # port 1420, strictPort, host 127.0.0.1
  tsconfig.json
  index.html
  src/main.ts               # UI 逻辑
  src/style.css             # 样式
```

## 4. tuner-core API 契约（签名定死，子 agent 不得擅改）

```rust
pub struct TunerConfig {
    pub sample_rate: u32,        // 默认 48000
    pub frame_size: usize,       // FFT 点数，默认 4096
    pub hop_size: usize,         // 帧间隔，默认 2048（50% 重叠）
    pub reference_a4_hz: f64,    // 默认 440.0
    pub decay_db_per_sec: f64,   // 默认 10.0
    pub search_range_hz: (f64, f64), // 默认 (60.0, 2000.0)
}

pub struct PeakInfo {
    pub frequency_hz: f64,  // 抛物线插值后的峰值频率
    pub power_db: f64,      // 10*log10(累积能量)，相对满量程 dBFS
}

pub struct NoteInfo {
    pub name: String,                  // 如 "A4"
    pub midi: i32,                     // MIDI 音高号
    pub cents: f64,                    // 相对目标音高偏移，钳制到 [-50, 50]
    pub target_frequency_hz: f64,      // 最近目标音高的频率
}

pub struct TunerReading {
    pub peak: PeakInfo,
    pub note: Option<NoteInfo>,  // 频率 < 20 Hz / 非法时为 None
    pub rms_db: f64,             // 本帧 RMS，dBFS（辅助显示）
    pub timestamp_ms: u64,       // SystemTime 毫秒
}

pub struct SpectrumAnalyzer {
    pub fn new(config: TunerConfig) -> Self;
    pub fn process(&mut self, frame: &[f32], now: std::time::Instant) -> TunerReading;
    pub fn set_reference_a4_hz(&mut self, hz: f64);
    pub fn set_decay_db_per_sec(&mut self, db_per_sec: f64);
    pub fn reset(&mut self);
}

pub fn frequency_to_note(frequency_hz: f64, reference_a4_hz: f64) -> Option<NoteInfo>;
```

`process` 收到一帧 `frame_size` 个单声道 `f32` 样本（后端负责重叠切帧）。
`frame.len() != frame_size` 时 panic 之前的处理：直接返回上一帧的 reading？不——
**契约**：长度不符时 `process` 返回 `TunerReading` 的静默占位（peak 频率 0.0、
power_db -120.0、note None、rms_db -120.0），不 panic；后端保证只传满帧，
此分支仅为防御。

## 5. 音频与能量模型（数学）

单帧：`x[n]`（n = 0..N-1，N = frame_size）先乘 Hann 窗 `w[n]`，再 FFT 得 `X[k]`。

- 单帧能量：`E[k] = |X[k]|² / N²`（归一化幅度平方，满量程正弦峰值能量约 0.25）。
- 累积能量（每频点一个 `f64`，初值 0）：

  ```
  A[k] ← E[k] + A[k] * 10^(-decay_db_per_sec * dt / 10)
  ```

  其中 `dt` = 本帧 `now` 与上一帧 `now` 的秒数差；首帧用 `hop_size / sample_rate` 兜底。
  衰减在**能量域**用 `10^(-dB/10)`（不是幅度域的 20 分贝制）。
  默认 10 dB/s ⇒ 每秒累积能量乘 0.1。
- 峰值：在 `search_range_hz` 对应的 bin 区间内取 `argmax A[k]`（排除 DC）。
- 亚 bin 插值：在 `10*log10(A[k])` 域对 k-1, k, k+1 三点做抛物线插值，
  得偏移 `delta ∈ [-1, 1]`；`frequency_hz = (k + delta) * sample_rate / N`，
  `power_db = 10*log10(A[k])`（插值顶点高度亦可，但契约取 bin 处 dB，简单可复现）。
- `rms_db = 20*log10(sqrt(mean(x²)))`，静默时钳制到 -120.0；`power_db` 同样钳制下限 -120.0。
- 音名：`midi = round(12*log2(f / a4) + 69)`；目标频率 `a4 * 2^((midi-69)/12)`；
  `cents = 1200*log2(f / target)`，钳制 `[-50, 50]`；
  音名表 `["C","C#","D","D#","E","F","F#","G","G#","A","A#","B"]`，
  八度 = `midi.div_euclid(12) - 1`，`name = 表[midi.rem_euclid(12)] + 八度`。
  `f <= 0`、NaN 或 `f < 20.0` 时返回 `None`。

## 6. Tauri 后端契约

### 命令（`src-tauri/src/commands.rs`，签名定死）

```rust
pub struct InputDeviceInfo { pub id: String, pub name: String, pub is_default: bool }
pub struct Settings {
    pub reference_a4_hz: f64,
    pub decay_db_per_sec: f64,
    pub sample_rate: u32,
    pub frame_size: usize,
    pub capturing: bool,
}

#[tauri::command] pub fn list_input_devices() -> Result<Vec<InputDeviceInfo>, String>
#[tauri::command] pub fn start_capture(app: AppHandle, state: State<'_, AppState>, device_id: Option<String>) -> Result<(), String>
#[tauri::command] pub fn stop_capture(state: State<'_, AppState>) -> Result<(), String>
#[tauri::command] pub fn set_reference_a4(state: State<'_, AppState>, hz: f64) -> Result<(), String>
#[tauri::command] pub fn set_decay_db_per_sec(state: State<'_, AppState>, db_per_sec: f64) -> Result<(), String>
#[tauri::command] pub fn get_settings(state: State<'_, AppState>) -> Settings
```

参数校验：`hz ∈ [415.0, 466.0]`，`db_per_sec ∈ [0.0, 100.0]`，越界返回 `Err(String)`。
`start_capture` 已在采集时返回 `Err`；`stop_capture` 未采集时幂等返回 `Ok`。

### 事件

- `tuner:reading`：payload 为 `TunerReading`（serde，snake_case 字段名），节流 ≥ 50 ms 一次。
- `tuner:error`：payload 为 `String`，采集线程异常退出时发送。

### 线程模型

- 音频线程独占 `cpal::Stream` 与 `SpectrumAnalyzer`。`cpal` 回调把定长 chunk
  （1024 样本，声道混为单声道）推入 `sync_channel(128)`，满则丢弃。
- 音频线程循环：消费 chunk → 按 hop 切帧 → `analyzer.process` → 节流 emit。
- 参数修改与停止走指令 channel：`SetA4(f64)` / `SetDecay(f64)` / `Stop`。
- `AppState` 持有 `Mutex<Settings>`（镜像值，供 `get_settings`）与
  `Mutex<Option<CaptureControl>>`（含指令发送端与线程 JoinHandle）。
- 多声道输入取各声道样本平均；输入格式只接受 f32 / i16 / u16，见 `audio.rs`。
  采样率取设备默认（期望 48000），`Settings.sample_rate` 反映实际值。

### Wayland only

- `lib.rs::run()` 在构建 Tauri 应用前检查 `WAYLAND_DISPLAY`：未设置则
  `eprintln!` 明确报错并 `std::process::exit(1)`，不 fallback 到 X11。
- 本机仅安装 **webkit2gtk-4.1**（无 sudo、装不了 6.0），`tauri` / `wry` 必须锁定
  4.1 feature；具体 feature 名由脚手架子 agent 用 `cargo doc` 查实后写入 `Cargo.toml`。

## 7. 前端契约

- `pnpm add @tauri-apps/api`，只用 `invoke` 与 `listen`。
- 界面元素：大号频率 Hz、音名 + cents 偏移条（-50..+50，绿/黄/红渐变）、
  累积峰值 dB、帧 RMS dB（小字）、A4 输入（默认 440）、衰减输入（默认 10.0 dB/s）、
  设备下拉、开始 / 停止按钮、状态行与错误 banner。
- 参数输入失焦或回车时 invoke 对应命令；返回 `Err` 时在状态行显示错误。
- `tuner:reading` 到达时更新显示；`tuner:error` 时显示 banner 并把按钮复位为未采集。
- 样式参考截图：深色底、青色发光数字。

## 8. 构建与运行

```bash
# 前端
cd frontend && pnpm install && pnpm build   # 产物 frontend/dist
# 后端（tauri.conf.json 的 frontendDist 指向 ../frontend/dist）
cargo build --release -p tuner
cargo run --release -p tuner                 # 需 Wayland 会话
```

陌生 crate 一律 `cargo add` 加入依赖，API 以 `cargo doc` 查实为准，禁止凭记忆猜版本。

## 9. 测试与验证

- `crates/tuner-core`：`cargo test -p tuner-core`
  - `frequency_to_note`：440→A4/0 cents、466.16→A#4、220→A3、半音边界 ±50 cents、非法频率 None。
  - 衰减数学：静音帧 dt=1.0 s 后累积能量 ×0.1（10 dB/s）；decay=0 时不衰减。
  - 峰值：纯正弦 440 Hz 帧 → peak ≈ 440 Hz（±1 Hz）、power_db 合理。
- 后端：`cargo check -p tuner`、`cargo clippy -p tuner -- -D warnings`、`cargo fmt --check`。
- 前端：`pnpm build`（含 `tsc` 类型检查）。
- Smoke test：Wayland 会话下 `cargo run`，点「开始」，敲击 / 发声后界面数字更新、无 panic。
  无麦克风权限或无设备时应给出明确错误而非崩溃。

## 10. 已知限制

- cpal 在 Linux 走 ALSA 后端，经 PipeWire 的 ALSA 兼容层工作，不是原生 PipeWire API。
- dB 为相对满量程的 dBFS，不是校准后的声压级（SPL）。
- webkit2gtk-4.1 较旧（本机环境限制），Wayland 下可用。
- 峰值搜索范围默认 60..2000 Hz，覆盖小提琴 / 吉他常用音域；不在范围内不显示音名。
