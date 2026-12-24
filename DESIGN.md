# DESIGN.md — 实时调音器（recorder）架构设计

本文件是项目的唯一需求/设计真源（single source of truth）。所有实现与测试以本文件为准；若实现过程中发现设计缺陷，先修改本文件并通知 lead，再继续。

## 1. 目标

一个用 Rust 编写的 Linux 实时调音器图形程序：

- 从麦克风（任意可用音频输入设备）读取音频；
- 用 FFT 找出当前窗口中能量最高的频率；
- 在 iced 图形界面中显示调音信息：
  - 以可配置的基准音（默认 A4 = 440 Hz）计算音名与音分（cents）偏移；
  - 以「-50 … 0 … +50 cents」的彩色刻度条显示偏移；
  - 用七段数码管风格的大数字显示当前音分偏移；
  - 显示当前音名（如 `A4`）；
  - 显示当前（保持后）音高的 Hz 数；
  - 显示当前能量最高频率的分贝数（dB）；
  - 可选显示衰减保持能量的 dB，便于观察 hold 行为。
- 交互式在界面内切换输入音源（不必每次启动都用 `--device`）；
- 交互式在界面内增减 A4 基准频率（步长 1 Hz，合法范围 `[400, 480]`，如 440 → 432）。
- 显示频率采用「峰值保持 + 指数衰减」：比较「上一时刻显示的频率能量 × 衰减」与「当前窗口最高能量峰的能量」，两者中更大者决定显示保持旧频率还是刷新为当前频率；衰减率可调，默认每秒 10 dB。
- 图形层只支持 Wayland（不启用 X11 后端）。
- 所有代码相关工作由子 agent 完成（见 AGENTS.md）。

### 1.1 非目标

- 不支持 X11 / XWayland 后端（编译时关闭 iced 的 `x11` feature）。
- 不录音、不保存音频文件、不做频谱瀑布图。
- 不做音色/乐器拟合、不做谐波（泛音）识别：直接取能量最高峰。
- 不跨平台：仅 Linux + Wayland + cpal（ALSA/ PulseAudio/ PipeWire 都可经其路由）。

## 2. 参考图与视觉意图

参考截图是一台 `ET-05V` 夹式调音器：

- 深色圆角外壳，黑色面板；
- 顶部一条弧形/条形的彩色刻度：左侧 `-50`，中间 `0`，右侧 `+50`，从绿 → 黄 → 红分段；
- 中间一个超大的浅蓝白色七段数码管数字（显示 offset）；
- 左下小字（频率数字，蓝色），右下音名（如 `Violin`）；
- 底部型号字样（我们可以替换成自己的标题或状态文字）。

我们的界面保留这种气质（深色面板、七段数字、彩色刻度、蓝色信息字），但额外显示 Hz 与 dB，并简化弧形刻度为水平刻度条（实现更稳、更易读）。

## 3. 总体架构

```
┌─────────────────────── tuner-core（纯逻辑库 + 音频采集）───────────────────────┐
│  audio.rs   cpal 设备枚举与输入流；把 f32 交错帧下混为单声道推入 SPSC 环形队列  │
│  dsp.rs     窗函数、FFT、功率谱、峰值搜索、抛物线插值、dBFS 归一化             │
│  pitch.rs   频率 → MIDI 音高 / 音名 / 八度 / cents（以 A4 基准可配）           │
│  hold.rs    HoldState：峰值保持 + 无记忆指数衰减（默认 10 dB/秒）              │
│  pipeline.rs TunerEngine：环形窗口滑窗、hop 触发、整合上面三者 → DisplayState  │
│  config.rs  TunerConfig（带校验的默认值）                                      │
└──────────────────────────────────────────────────────────────────────────────┘
                 ▲ 依赖                                         ▲ 依赖
┌──────────────────────── tuner-app（iced 可执行文件，仅 Wayland）───────────────┐
│  main.rs     CLI 参数解析（clap）、日志、iced boot                              │
│  app.rs      iced Application：状态、Subscription、update、view                │
│  bridge.rs   后台线程（音频回调 → TunerEngine → 有界 channel → 订阅）          │
│  theme.rs    配色/尺寸常量                                                     │
│  widgets/    纯 canvas 绘制（七段数码管、刻度条、文字）；无外部字体依赖         │
└──────────────────────────────────────────────────────────────────────────────┘
```

### 3.1 Workspace 布局

```
/me/recorder
├── Cargo.toml                  # workspace，resolver = "3"，edition 2024
├── DESIGN.md
├── AGENTS.md
├── README.md                   # 构建/运行/参数速查（可选，由 lead 或 app agent 写）
├── crates/
│   ├── tuner-core/
│   │   ├── Cargo.toml
│   │   └── src/{lib.rs, config.rs, dsp.rs, pitch.rs, hold.rs, audio.rs, pipeline.rs}
│   └── tuner-app/
│       ├── Cargo.toml
│       └── src/{main.rs, app.rs, bridge.rs, theme.rs}
│           └── widgets/{mod.rs, seven_seg.rs, meter.rs, ...}
└── docs/
    └── research.md             # 依赖/API 调研结果（research agent 产出）
```

workspace 根 `Cargo.toml` 使用 `members = ["crates/*"]`（glob，便于 tuner-app 后建），统一 `[workspace.package]`（edition = "2024", version = "0.1.0", license = "MIT"）与 `[workspace.dependencies]` 的版本锁定；子 crate 用 `xxx.workspace = true` 继承。已锁定：`rustfft = "6.4"`、`cpal = "0.18"`、`thiserror = "2"`、`crossbeam-channel = "0.5"`。

### 3.2 依赖候选（最终版本/feature 由 research agent 查证后锁定，见 docs/research.md）

- `iced = "0.14"`：`default-features = false`，启用 `wayland`、`canvas`、渲染所需（`wgpu` +/或 `tiny-skia`）、`crisp`、`thread-pool`、`fira-sans`；**绝不启用 `x11`**。
- `cpal = "0.18"`：音频输入。
- `rustfft = "6.4"`：FFT。
- `rtrb` 或等价无锁 SPSC 队列（研究后二选一；要求音频回调里不分配/不阻塞）——如果 API 不可用，退路是 `crossbeam-channel` 有界队列。
- `clap = "4"`（derive feature）：CLI。
- `anyhow` / `thiserror`（错误模型，二选一或只用一个）、`log` + `env_logger`（可选）。
- 测试：无需额外依赖（`std`）。

只允许在子 crate 的 `Cargo.toml` 里追加经过 research 确认的依赖；新增未知 crate 前先用 `cargo add --dry-run` / `cargo doc` 确认版本和 API。

## 4. 线程与数据流

```
cpal 回调线程（实时）
  └─ 交错 f32 → Σ(左右声道)/channels 下混
     └─ SPSC producer.push(f32)        （不分配、不打印、不阻塞）
pipeline 线程（std::thread）
  └─ SPSC consumer 批量取样本
     └─ 维护滑动窗口（默认 N=16384）+ hop 计数（默认 hop=4096）
        └─ hop 满 → 分析一次 → TunerEngine::process(hop_audio)
           └─ 更新 HoldState → DisplayState
              └─ 通过 channel 发给 GUI（无界会积压，用有界 + latest-wins，或 GUI 侧丢弃旧值）
iced 事件循环线程
  └─ Subscription 收到 DisplayState → Message → update 存状态 → view 重绘
```

- 实时回调只做「读交错帧、下混、push」。任何分配/系统调用错误通过预先约定的方式上报（例如原子标志 / 一次性构造的错误发送端）。
- 采集与处理分离：若 cpal 回调给的帧长度不定，直接推入队列即可，多声道下混在回调内完成（保序）。
- 设备流采样率未知：`start_capture` 返回实际使用的 `sample_rate`，`TunerEngine` 必须用实际采样率构造。
- 队列溢出：SPSC 满时丢弃新样本并计数（显示/日志可在退出时报告），不允许阻塞回调。

## 5. 数学定义（必须严格一致）

### 5.1 窗口与窗口函数

- 窗口长度 `N = fft_size`，默认 `16384`，必须为 2 的幂，范围 `[4096, 65536]`。
- hop 长度 `H = hop_size`，默认 `4096`。
- 应用 Hann 窗：`w[i] = 0.5 * (1 - cos(2π i / (N - 1)))`，`i = 0..N-1`。
- 窗口是**最近 N 个单声道样本**；每收集 H 个新样本，窗口左移 H，做一次分析。
- 采样率 `fs` 取自音频设备实际配置（默认 48000 Hz）。

### 5.2 功率谱与 dBFS

- 对加窗样本做实数 FFT（长度 N），只取 `k = 0..=N/2`（单边谱）。
- `X[k] = Σ x[i]·w[i]·e^{-2πi ki/N}`；功率 `P[k] = |X[k]|² / (S₁/2)²`，其中 `S₁ = Σ w[i]`（Hann 窗的相干增益；分母取 `N-1` 的 Hann 时 `S₁ = (N-1)/2`；实现已按真实 `S₁` 归一化）。
  - 这样 `P[k]` 的量纲是「如果把该 bin 当作纯正弦，振幅平方」；振幅 `a[k] = |X[k]| / (S₁/2)`，满刻度正弦（振幅 1.0）→ `P≈1.0` → 0 dBFS。
- 频率 `f[k] = k · fs / N`。仅搜索 `min_freq_hz ≤ f[k] ≤ max_freq_hz` 的 bin（默认 60 Hz … 4200 Hz），且 `k ≥ 2`。
- 峰值 bin `k*` = 该范围内 `P[k]` 最大的 bin。
- 峰值插值（抛物线、对数功率）：令 `k ∈ {k*-1, k*, k*+1}`，对 `y = ln P` 做三点插值：
  - `δ = 0.5 · (y[k-1] - y[k+1]) / (y[k-1] - 2y[k] + y[k+1])`，`δ ∈ [-0.5, 0.5]`；
  - 峰值频率 `f_peak = (k* + δ) · fs / N`；
  - 若 `k* = 2` 或边界处无法插值，则 `δ = 0`（或退化为只用可用邻居；必须保证 `f_peak` 在范围内）。
  - 插值后等效功率：`P_peak = P[k*]`（不凭空放大功率；以主 bin 功率为准）。
- 峰值 dBFS：`dbfs = 10 · log10(max(P_peak, 1e-12))`，钳制到 `[-120.0, 0.0]`？上界不钳（可能 >0 时按实际显示，但输入 f32 归一化后通常 ≤0；为显示稳定，钳到 ≤ +6.0 即可，由实现取 `[-120.0, +6.0]`）。
- 有效峰判定：若 `dbfs < silence_dbfs`（默认 `-90.0`），视为「无有效信号」，当前帧 `peak = None`。

### 5.3 音高计算（pitch.rs）

以基准 `A4 = a4_hz`（默认 440.0，范围 400..480 Hz，必须 > 0）：

- `midi = 69 + 12 · log2(f / a4_hz)`
- 最近的整数音高 `m = round(midi)`（四舍五入取整；当 `.5` 时取远离零？统一约定：用 `(midi).round()`，Rust 的 ties-away-from-zero 即可）
- cents 偏移 `cents = (midi - m) · 100 ∈ [-50, 50]`
- 音名索引 `idx = m.rem_euclid(12)`，映射 `["C","C#","D","D#","E","F","F#","G","G#","A","A#","B"]`
- 八度 `octave = m.div_euclid(12) - 1`（MIDI 60 = C4，69 = A4）
- 输出结构：
  ```rust
  pub struct PitchInfo {
      pub freq_hz: f64,      // 输入频率
      pub midi: f64,
      pub note: Note,        // 枚举 (C, Cs, D, ... ) 或名字 &'static str
      pub octave: i32,
      pub cents: f64,        // [-50, 50]
      pub name: String,      // 如 "A4" / "C#4"（由 note + octave 生成）
  }
  ```
- 对 `f <= 0` 或非有限值返回 `Result` 错误（或 `Option`），不得 panic。
- 测试必须覆盖：440→A4, 0 cents；220→A3, 0；880→A5, 0；442 (+7.85 cents，A4)；261.63→C4 0；A4 基准改成 442 时 442→A4 0。

### 5.4 峰值保持 + 无记忆指数衰减（hold.rs）

状态只保留「上一时刻显示的频率与能量」（无记忆）：

```rust
pub struct HoldState {
    held: Option<HeldPeak>,      // 上一次显示的频率与能量
}
struct HeldPeak { freq_hz: f64, power: f64 } // power 为线性功率（振幅²）
```

每帧调用 `hold.update(current: Option<Peak>, dt_secs: f64, decay_db_per_sec: f64) -> HoldResult`：

1. 衰减系数 `k = 10^(-decay_db_per_sec · dt / 10)`（能量按 dB 线性衰减：每 `t` 秒能量乘 `10^(-r·t/10)`）。
2. `decayed_power = held.power · k`（若 `held` 为 `None`，则无衰减项）。
3. `current_power = current.power`（线性功率，已由 dBFS 定义换算：`power = P_peak` 或同一套「振幅²」量纲；**必须与 held.power 同一量纲**，约定统一用 `P_peak`）。
   若当前帧存在但 `current_power < floor_power`，视同无有效当前峰（`current = None`），不刷新、不报告 `accepted_current = true`（消除 `accepted_current=true` 却无 held 频率的不自洽；正常配置下与原文等价）。
4. 比较 `decayed_power` 与 `current_power`：严格 `current_power > decayed_power` 才刷新（相等视为保持旧峰；保持当前频率优先? 约定：相等时保持旧频率，除非 `held` 为 `None`）。
   - 刷新：`held = current (freq, power)`；
   - 保持：`held = (旧 freq, decayed_power)`。
   - 当前帧 `current = None` 时，只能衰减保持；衰减后功率低于静音阈值 `floor_power = 10^(silence_dbfs/10)` 时清空 `held = None`。
5. `dt_secs`：等于本次 hop 对应的音频时长 `hop_size / sample_rate`（音频时钟，确定性强）。调用方保证 `dt > 0`。
6. 衰减率 `decay_db_per_sec`：默认 10.0，合法范围 `[0.0, 120.0]`（0 = 永不衰减的 peak-hold；>0 时限幅）。
7. 输出：
   ```rust
   pub struct HoldResult {
       pub held_freq_hz: Option<f64>,
       pub held_power: f64,        // 衰减/刷新后的保持能量（线性）
       pub held_dbfs: f64,         // 10*log10(held_power)，钳到 [-120, +6]
       pub accepted_current: bool, // 本次是否刷新为当前峰
   }
   ```
8. 边界：`held` 存在但 `freq_hz` 非有限 → 清空。`decay_db_per_sec = 0` 时 k=1。

测试必须覆盖：
- 强峰、随后弱峰：保持旧频率，能量按 k 衰减，`accepted_current=false`；
- 弱于衰减后能量相等：保持旧频率；
- 后续出现更强峰：刷新，`accepted_current=true`；
- 长时间无信号：衰减到阈值以下清空；
- dt 累积衰减：两帧各 dt 等于一帧 2·dt（能量相等，`10^(-r·dt/10)` 可乘性）；
- `decay=0`：永不衰减。

### 5.5 显示状态（pipeline.rs）

每 hop 输出一个 `DisplayState`（或 `Option<DisplayState>`，无声音时可仍输出 `None` 状态供 UI 显示等待）：

```rust
pub struct DisplayState {
    pub held_freq_hz: Option<f64>,   // 当前显示频率（保持峰）
    pub held_dbfs: f64,              // 保持能量（衰减后）dB
    pub current_freq_hz: Option<f64>,// 本帧最高能量峰频率（原始）
    pub current_dbfs: f64,           // 本帧最高能量峰 dBFS（钳到 [-120,+6]）
    pub accepted_current: bool,      // 本帧是否刷新
    pub pitch: Option<PitchInfo>,    // held_freq_hz 对应的音高信息（无声音时为 None）
}
```

- `current_dbfs` 用于 UI 显示的「当前能量最高频率的分贝数」，**无论是否刷新**都报告本帧原始当前峰的 dB；无有效信号时为最低值（如 `-120.0`）并让 UI 以 `current_freq_hz=None` 判定显示 `-- dB`。
- `held_freq_hz` 对应的 `pitch` 由 `pitch::analyze(held_freq_hz, a4_hz)` 得到。
- 对外主入口：
  ```rust
  pub struct TunerEngine { /* config, sample_rate, analyzer, hold, meter... */ }
  impl TunerEngine {
      pub fn new(config: TunerConfig, sample_rate: u32) -> Result<Self, ConfigError>;
      pub fn set_a4_hz(&mut self, a4_hz: f64) -> Result<(), ConfigError>; // 仅更新音高参考（不重开音频、不清空 hold）
      pub fn push_samples(&mut self, mono: &[f32]) -> Vec<DisplayState>; // 每满 hop 产出一个
      // 也接受单声道块；内部分窗、加窗、FFT、hold、pitch
  }
  ```
  （`Analyzer` 和 `hold` 细节可以内部拆分，不强制暴露。）

## 6. tuner-core 模块接口（契约）

所有接口为 `pub`，结构体字段 `pub`，派生 `Debug, Clone, PartialEq`（能派生的都派生）。错误类型 `AudioError`（`thiserror` 可选，或手写 `Display + Error` 实现）。

- `config.rs`
  ```rust
  #[derive(Debug, Clone, PartialEq)]
  pub struct TunerConfig {
      pub a4_hz: f64,            // 默认 440.0，合法 [400, 480]
      pub decay_db_per_sec: f64, // 默认 10.0，合法 [0, 120]
      pub min_freq_hz: f64,      // 默认 60.0，>= 20
      pub max_freq_hz: f64,      // 默认 4200.0，> min_freq_hz，<= 20000
      pub silence_dbfs: f64,     // 默认 -90.0，合法 [-120, -30]
      pub fft_size: usize,       // 默认 16384，2 的幂，[4096, 65536]
      pub hop_size: usize,       // 默认 4096，> 0 且 <= fft_size
  }
  impl Default for TunerConfig { ... }
  impl TunerConfig { pub fn validate(&self) -> Result<(), ConfigError>; pub fn from_cli(...)? 不放 clap }
  ```
  CLI 参数object放在 tuner-app，用 clap 解析后构造 `TunerConfig` 并校验，错误友好退出（非零退出码）。

- `dsp.rs`
  ```rust
  pub struct Peak { pub freq_hz: f64, pub power: f64, pub dbfs: f64, pub bin: usize }
  pub fn window_function(n: usize) -> Vec<f64>;   // Hann
  pub struct SpectrumAnalyzer { /* ... precomputed */ }
  impl SpectrumAnalyzer {
      pub fn new(fft_size: usize, sample_rate: u32, min_freq_hz: f64, max_freq_hz: f64) -> Result<Self, ConfigError>;
      pub fn analyze(&mut self, windowed_samples: &[f64]) -> Option<Peak>; // 长度必须 == fft_size，否则错误/panic? 约定 assert 或 debug_assert + 返回 Option
  }
  pub fn silence_dbfs() -> f64; // -120.0
  ```
  峰值频率用上述对数抛物线插值；结果 `freq_hz` 限制在合法范围。若本帧无有效信号（`dbfs < silence_dbfs`）由 pipeline 判断，`analyze` 返回 `Option<Peak>`（无峰或全是零/NaN → None）。

- `pitch.rs`
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum Note { C, Cs, D, Ds, E, F, Fs, G, Gs, A, As, B }
  impl Note { pub fn symbol(self) -> &'static str; }
  #[derive(Debug, Clone, PartialEq)]
  pub struct PitchInfo { pub freq_hz: f64, pub midi: f64, pub note: Note, pub octave: i32, pub cents: f64, pub name: String }
  pub fn analyze(freq_hz: f64, a4_hz: f64) -> Result<PitchInfo, PitchError>;
  pub fn cents_offset(freq_hz: f64, reference_hz: f64) -> f64; // 1200*log2(f/ref)
  ```
  `name` 生成规则：`format!("{}{}", note.symbol(), octave)`。

- `hold.rs` 见 5.4。
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq)]
  pub struct PeakInput { pub freq_hz: f64, pub power: f64 }
  #[derive(Debug, Clone, Copy, PartialEq)]
  pub struct HoldResult { ... }
  #[derive(Debug, Clone, Copy, PartialEq)]
  pub struct HoldState { held: Option<HeldPeak> }
  impl HoldState {
      pub fn new() -> Self;
      pub fn update(&mut self, current: Option<PeakInput>, dt_secs: f64, decay_db_per_sec: f64, floor_power: f64) -> HoldResult;
      pub fn decay_factor(decay_db_per_sec: f64, dt_secs: f64) -> f64; // 10^(-r*dt/10)
  }
  ```

- `audio.rs`（已实现并测试，签名以实现为准）
  ```rust
  pub const CAPTURE_QUEUE_CAPACITY: usize = 8_192;
  #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
  pub enum AudioError { NoInputDevice(String), DeviceNotFound(String), Stream(String), UnsupportedConfig(String), Thread(String) }
  pub fn input_devices() -> Result<Vec<DeviceInfo>, AudioError>; // DeviceInfo { name, is_default, sample_rate_hint: Option<u32> }
  pub fn default_input_device_name() -> Result<Option<String>, AudioError>;
  pub fn start_capture(device_name: Option<&str>) -> Result<(CaptureHandle, u32 /*sample_rate*/), AudioError>;
  impl CaptureHandle {
      pub fn sample_rate(&self) -> u32;
      pub fn reader(&self) -> CaptureReader;      // Clone + Send + Sync
      pub fn dropped_samples(&self) -> u64;
      pub fn take_error(&self) -> Option<AudioError>;
      pub fn stop(&mut self);                     // 幂等；Drop 自动 stop + join
  }
  impl CaptureReader {
      pub fn drain_into(&mut self, out: &mut Vec<f32>) -> usize; // 非阻塞，追加全部可用 mono f32，返回追加数
      pub fn is_disconnected(&self) -> bool;
  }
  ```
  设计抉择：**音频回调不直接持有 pipeline**，而是 crossbeam-channel 有界队列 `try_send`（满则丢弃并计数，回调无分配/打印/阻塞）；`CaptureHandle::reader()` 交给 `bridge.rs` 的 pipeline 线程；`CaptureHandle` 留在 bridge 持有，Drop 停止并 join worker（worker 线程持有 !Send 的 cpal::Stream）。设备匹配：先判忽略大小写的 `default` / 默认设备名 → 系统默认输入设备（cpal ALSA 的默认设备描述名为 `Default Audio Device`，通常不在枚举结果中）；否则精确名优先、其次大小写不敏感的包含匹配；找不到返回 `DeviceNotFound`（附可用设备名）。`input_devices()` 会把默认设备并入列表（同 id 条目原地标 `is_default=true`，否则追加一条），保证列表有且仅有一个 `(default)`；随后用 `retain_listable_devices` 过滤：只保留 `is_default` 或 `sample_rate_hint.is_some()` 的条目（除默认设备外，拿不到采样率提示的设备从列表隐藏；默认设备即使 hint=None 也保留；保持相对顺序）。显式 `--device <名字>` 的解析行为不变。打开失败返回清晰错误，且在 GUI 启动失败时同时打印到 stderr。

- `pipeline.rs`
  ```rust
  pub struct TunerEngine { ... }
  pub struct DisplayState { ... } // 见 5.5，PitchInfo 引用 tuner-core::pitch::PitchInfo
  impl TunerEngine {
      pub fn new(config: TunerConfig, sample_rate: u32) -> Result<Self, ConfigError>;
      pub fn set_a4_hz(&mut self, a4_hz: f64) -> Result<(), ConfigError>;
      pub fn push_samples(&mut self, mono: &[f32]) -> Vec<DisplayState>;
      pub fn sample_rate(&self) -> u32;
  }
  ```
  内部：环形窗口 Vec<f64> 长度 N，每 hop 新样本填满触发 analyze（注意填满第一窗需 N 样本，之后每 H 样本一次）；Hop 计数用样本数累计；最初始窗口不足时分析也只能在收集满 N 后进行（首帧延迟 N/fs ≈ 0.34s）。
  - 为了测试可加 `pub fn process_frame_test...`? 不必；测试用 `push_samples` 流式喂正弦波。

- `lib.rs` re-export 常用类型：`pub use config::TunerConfig; pub use pipeline::{TunerEngine, DisplayState}; ...`

## 7. tuner-app（iced GUI）

### 7.1 依赖与特性

- `iced = { version = "0.14", default-features = false, features = ["wayland", "canvas", "wgpu"|"tiny-skia", "crisp", "thread-pool", "fira-sans"] }`（最终 feature 见 research.md；务必不含 `x11`）。
- 只用 `iced::widget::canvas` 自绘全部 UI（不用需要图像/字体文件的资源）；文字用 canvas 内 `Text` 绘制（iced 默认 Fira Sans；若只有 canvas 特性，见 research 核对 canvas 文本 API）。
- 启动：`iced::application(App::new, App::title, App::update, App::view).subscription(App::subscription).theme(App::theme).window(...)`（按 iced 0.14 实际 API；research 确认，例如 0.14 是否用 `iced::application` builder、`window::Settings`）。
- 窗口：固定大小约 `420 × 560`（逻辑像素，`window::Settings { size: Size::new(420.0, 560.0), resizable: false, ... }`；若 API 不同做等价物），标题 `Recorder Tuner`，`platform_specific` 不强制设置；WAYLAND 专用（编译 feature 已限定）。
- 无 X11：不得打开 `iced/x11`，不得依赖 `winit/x11`；在 wayland 会话下运行。

### 7.2 app 状态与消息

```rust
enum Message {
    Sample(DisplayState),  // bridge 发来
    ...
}
struct App {
    state: UiState,        // 显示状态（无信号时 None/Idle）
    error: Option<String>, // 音频初始化错误（UI 顶部/底部红字显示）
    config: TunerConfig,   // 显示用（a4, decay 等）
    ...
}
```
- `boot`（`App::new` -> `(App, Task<Message>)`）：解析 CLI（clap），校验；启动 `bridge::spawn(config)` 后台线程；返回订阅与初始状态。若音频启动失败，UI 不崩，显示清晰错误与提示。
- 订阅：`iced::Subscription` 转发 bridge 的 DisplayState receiver（使用 `iced::stream::channel` 或 `Subscription::run_with_id`，以 research 的 0.14 API 为准）。每次收到值即发 `Message::Sample`；GUI 可做节流（丢弃过旧值，保留最新：bridge/UI 都保留最新）。
- `view` 用 `canvas::Canvas` 以固定布局绘制，不做复杂 layout；用 `canvas::Program::draw` 里 `Frame` 画：背景、外壳、面板、刻度、七段数字、信息文字。`theme` 使用深色主题。

### 7.3 UI 布局（逻辑坐标基于 420×560，居中）

- 背景：#0B0D0F。外壳圆角矩形：x=30..390, y=30..530，圆角 36，填充 #15181C，描边 #2A3037。内面板：x=55..365, y=55..505，圆角 18，填充 #050607，描边 #1E242B。
- 刻度条：在面板上部 y≈110 附近，宽 280（x=70..350），高 46：
  - 40 个竖向小条（每个宽 3.5、间距 3、高按中心朝两侧渐短形成弧形/扇形感，或等高矩形带颜色渐变；实现选简单清楚者）；
  - 颜色映射：cents=-50 → 绿 #6EE86E；-25 → 黄绿 #B9E84D；0 → 黄 #FFE066；+25 → 橙 #FF9E4A；+50 → 红 #FF5B4D（线性插值得到的 40 段色）；
  - 左右端标签 `-50` / `+50`（白色小字 12px），顶部中心 `0`（白色 12px）；
  - 游标：当前显示 cents（钳到 [-50,50]）对应 x 上的一条亮白竖线（宽 3、高 50）+ 上下小三角；若居中 (±5 cents) 时颜色 #EAF6FF。
- 大数字：七段数码管，显示格式化后的 cents：
  - 取 `cents_rounded = cents.round()`，钳制到 [-50, 50]（原值可能在 ±50 内，约等于直接取整）。但四舍五入后可能 -50..50。
  - 格式：符号位 + 最多两位十进制数：`0` 显示 `+0`（或 `0`？定：`0` 显示 `0`，正数 `+` 前缀，负数 `-` 前缀；空格放符号位左边），如 `+7`、`-12`、`0`。显示 3 个 glyph：符号位（`+`/`-`/空）、十位（空或数字）、个位（数字）。例：`7` -> 空, 空, `7`? 为了像截图大数字饱满，规则：`0..9` 显示为 `+0`/`-3`? 不：`7` -> `+` `7`（两位）。统一宽度 3 个 glyph：符号、十位、个位；十位空时留右对齐。这样一位数显示 `+7` 靠右？可。
  - glyph 尺寸：宽 46、高 88，间距 12；三格总宽 46*3+12*2=162，居中 x≈210 起点 129；y≈165..253。
  - 段填充色 #DFF1FF（微蓝白）；未亮段 #1B2026；当 |cents| ≤ 5（近似准）：亮段颜色 #C9FFD2（浅绿），5<|cents|≤15 用浅蓝，>15 用 #FFD9A6（暖橙）；超范围（插值后仍 clamp）保持原色。可加外发光矩形（半透明同色描边）。
  - 七段坐标规则按标准：a=上横, b=右上竖, c=右下竖, d=下横, e=左下竖, f=左上竖, g=中横；每段留 6px 间隙并略带斜边（绘制梯形/圆角矩形即可）。符号 `+` 画成十字（横+竖两条），`-` 画成中间横条，都是短段（同色）。数字 0-9 段映射按标准 7-seg。
- 音名：大数字下方居中对齐，蓝色 #6FC7FF，24px，`A4` / `C#4` 等；面板左下角小字（对齐截图左下"444Hz"蓝色）显示 Hz：`440.3 Hz`（保留 1 位小数，字号 15px，颜色 #6FC7FF）。面板右下角显示当前峰 dB：`-18.3 dB`（15px，颜色 #7FB7E8）。为防拥挤：信息区域 y≈270..300：左 Hz、中音名（或音名放中间大字）、右 dB。布局定：
  - 中部音名大字在数码管正下方 y≈275，居中；
  - 信息行 y≈315：左 `440.3 Hz`、右 `-18.3 dB`。
- 底部状态行（内面板底部 y≈470）：小字 12px 颜色 #5E6B79：
  - 正常情况下：`A4=440 Hz · hold -21.4 dB · 10 dB/s`（显示保持能量与配置）；当 `accepted_current=true` 时，可加小圆点/文字 `LIVE` 颜色 #6FC7FF 或状态颜色。
  - 无信号时：顶部大数字熄灭（全部段暗），刻度游标居中或隐藏，音名 `--`，Hz `---.- Hz`，dB `--.- dB`；状态行 `waiting for sound...`；若音频错误则显示红字错误详情。
  - 保持生效（`held_freq_hz != current_freq_hz` 近似）时可显示 `HOLD` 标记（小字/颜色 #FFB454），提升可解释性。
- 交互控制行（新增，详情见 §7.6）：信息行下方 y≈338..392 放两行可点击控件，不与错误文本（y=420）和状态行（y=472）冲突：
  - 音源切换行：左按钮 `<` 命中区 x∈[70,102)、y∈[338,362)；右按钮 `>` 命中区 x∈[318,350)、y∈[338,362)；中间 11px COL_TEXT 文字居中于 (210, 345)，内容 `Device i/n: <设备名>`（i 为 1 起始；`device_index=None` 时显示 `Device -/n`），名字超过约 26 个 ASCII 字符时截断并加 `...`；
  - A4 基准行：左按钮 `-1` 命中区 x∈[70,116)、y∈[368,392)；右按钮 `+1` 命中区 x∈[304,350)、y∈[368,392)；中间 13px COL_TEXT 文字居中于 (210, 376)，内容 `A4 = 440.0 Hz`（格式 `{:.1}`）。该文字值区命中矩形为 x∈[116,304)、y∈[368,392)，点击进入手工输入编辑态（见 §7.6）：编辑态在值区画带边框输入框并显示 `A4 = {值}_` 光标；非法提交时在 (210, 402) 附近以 9px COL_ERROR 显示 ASCII 提示（高于 y=420 错误区，不覆盖），例：`invalid A4; e.g. 432.5` / `A4 must be 400-480 Hz`；
  - 按钮为圆角小矩形（圆角 6，填充 COL_SHELL、描边 COL_SHELL_STROKE，文字 COL_TEXT）；`device_count <= 1` 时设备箭头禁用（文字 COL_TEXT_DIM，点击不产生动作）；悬停按钮时 `mouse_interaction` 可返回指针手型（可选）。
- 整体可选：外壳底部中央刻字 `RECORD-01` 或 `TUNER`（灰色 12px）。别用参考商品的型号避免混淆；写 `recorder · tuner` 也行。

- **所有 canvas 文本只用英文/ASCII**（iced 默认 Fira Sans 不含中文字形，避免豆腐块）；仅命令行帮助/错误说明可中文。
- 画布只用稳定的 iced 0.14 canvas API：`Frame::fill_rectangle`? research 确认 0.14 实际 API（`canvas::Frame` 方法、`Path`, `Text`, `PlainText` 等）。widget agent 先读 cargo doc / docs.rs 确认。

### 7.4 bridge 与 app 的健壮性

- bridge 线程：`start_capture(None or specified device)` -> 得到 sample_rate 与 CaptureHandle（`handle.reader()` 得到 CaptureReader）；`TunerEngine::new(config, sr)` 返回 `Result`；循环 `reader.drain_into(&mut buf)` 非阻塞取样本（空则短暂 sleep），调用 `push_samples`，每次得到 DisplayState 就发送；`handle.take_error()` 转发错误；`reader.is_disconnected()` 则退出。`CaptureHandle` 留在 bridge 持有/Drop 时自动 stop+join。channel 可用 std::sync::mpsc 或 crossbeam-channel（GUI 采用 latest-wins，不积压）。
- 启动稳健性：仅当 `start_capture` 返回 `AudioError::Stream` 且错误文案含瞬态设备关键字（`not available` / `disconnected` / `temporarily busy` / `busy` / `no usable input configuration`）时，按 5 次尝试、间隔 250ms 重试（最多额外等待约 1s）；`DeviceNotFound` / `NoInputDevice` / `UnsupportedConfig` 等非瞬态错误立即返回；重试用尽返回最后一次错误。不做自动设备回退（避免选到虚拟/静音捕获设备）。瞬态失败时 UI 错误文案追加“retry by restarting or choose another --device from --list-devices”提示，stderr 文案保持原样（见 bridge.rs `retry_transient`）。
- 订阅流不阻塞；若 channel 关闭（capture 线程退出）→ 流结束，UI 显示错误/离线。
- 命令行参数：
  - `--reference <Hz>`（默认 440；alias `-r`）；`--decay <dB/s>`（默认 10；alias `-d`）；`--device <name>`（默认系统默认输入）；`--fft-size <N>`（默认 16384）；`--hop-size <H>`（默认 4096）；`--min-freq`（默认 60）；`--max-freq`（默认 4200）；`--silence-db`（默认 -90）；`--list-devices`（打印可用输入设备后退出 0）；`--version`；`--help`。
  - clap derive；`--list-devices` 时不用初始化 GUI。
- 错误提示中文或英文？UI 文字英文挺好（A4 / Hz / dB 通用），错误文本中文可以。README 中文。

### 7.5 tuner-app 共享模块契约（多 agent 并行写入时必须一致）

- `theme.rs`（ui-app 所有）：
  - `pub fn hex(rgb: u32) -> iced::Color`（`0xRRGGBB` → `Color::from_rgb(r/255, g/255, b/255)`）；
  - u32 颜色常量：`COL_BG=0x0B0D0F, COL_SHELL=0x15181C, COL_SHELL_STROKE=0x2A3037, COL_PANEL=0x050607, COL_PANEL_STROKE=0x1E242B, COL_LED_ON=0xDFF1FF, COL_LED_OFF=0x1B2026, COL_TEXT=0xE8F1F8, COL_TEXT_DIM=0x5E6B79, COL_NOTE=0x6FC7FF, COL_OK=0xC9FFD2, COL_WARN=0xFFD9A6, COL_ERROR=0xFF5B4D, COL_HOLD=0xFFB454, COL_METER_GREEN=0x6EE86E, COL_METER_YELLOW=0xFFE066, COL_METER_ORANGE=0xFF9E4A, COL_METER_RED=0xFF5B4D, COL_CURSOR=0xEAF6FF`；
  - `WIN_W: f32 = 420.0`, `WIN_H: f32 = 560.0`。
- `fmt.rs`（ui-app 所有）：`format_cents(f64)->String`（非有限→"0"；round 后钳 [-50,50]；0→"0"；正→"+7"；负→"-12"）、`format_hz(f64)->String`（"440.0 Hz"）、`format_db(f64)->String`（"-18.3 dB"）。
- `app.rs`（ui-app 所有）：`#[derive(Debug, Clone)] pub enum Message { Sample(DisplayState), Error(String), DevicePrev, DeviceNext, ReferenceStep(i32), ReferenceSet(f64) }`（ReferenceStep 的 i32 为 ±1 步进；ReferenceSet 为手工输入且已在 widgets 校验的基准值，App 收到后防御性忽略非有限/越界值，合法则更新 config 并通知 bridge）。
- `widgets/`（ui-widgets 所有）：
  ```rust
  #[derive(Debug, Clone)]
  pub struct TunerView {
      pub display: Option<tuner_core::DisplayState>,
      pub error: Option<String>,
      pub config: tuner_core::TunerConfig, // a4_hz 等来自 App 实时配置
      pub device_label: String,            // 当前音源显示名（如 Default Audio Device / HD-Audio Generic...）
      pub device_index: Option<usize>,     // 当前在设备列表中的下标；None=未能对应列举条目
      pub device_count: usize,             // 可用设备总数（<=1 时禁用箭头）
  }
  pub fn tuner_canvas(view: TunerView) -> iced::Element<'static, crate::app::Message>;
  ```
  `app.rs` 的 `view` 构造完整 `TunerView`（含 device 字段）后调用 `widgets::tuner_canvas(...)`；widgets 可用 `crate::theme` / `crate::fmt` / `crate::app::Message`。widgets 内部须有可单元测试的命中函数：`action_at(point: Point, view: &TunerView) -> Option<Message>`，与绘制按钮的坐标一致。三格七段解析规则：`'+7'`→['+',' ','7']、`'-12'`→['-','1','2']、`'0'`→[' ',' ','0']、`'+44'`→['+','4','4']。

-  `widgets` 的 `Program::State = TunerControlState`（`#[derive(Debug, Clone, Default)]`，持久保存 A4 手工编辑态 `edit: Option<ReferenceEdit { buffer, replace_all, error }>`）；`draw(&self, state: &Self::State, ...)` 接收持久 State 以渲染输入框与错误提示（`TunerView` 每次 `view` 新建时不会丢失编辑草稿）。

### 7.6 交互：音源切换与 A4 基准实时微调

**事件机制（iced 0.14 已核对源码 `iced_widget-0.14.2/src/canvas.rs` 与 `program.rs`）**：`canvas::Event = iced_core::event::Event`；仅 `Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))` 触发点击；`mouse::Cursor::position_in(bounds)` 返回画布内本地坐标（0..420 / 0..560）。`Program` trait 的 `update(&self, state: &mut Self::State, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<Message>>`——**注意 `state` 是 `&mut Self::State`，且 `canvas::Action<Message>` 是 iced_widget 的 `Action` 结构体（不是 `iced_runtime::Action`；`Action::Output(Message)` 不适用于 canvas）**。可用构造：`canvas::Action::publish(message)` 发送消息；`canvas::Action::request_redraw()` 仅重绘；`.and_capture()` 标记事件已处理/吞掉事件。命中按钮返回 `Some(canvas::Action::publish(msg))`，未命中返回 `None`。点击位置先经 `action_at(point, view)`（本地坐标 Point）判定，按钮坐标必须与 §7.3 的绘制坐标同源。键盘：`canvas::Event::Keyboard(keyboard::Event::KeyPressed { key, text, .. })`，`key: Key` 用 `Key::Named(Named::Backspace / Enter / Escape)`，`text: Option<SmolStr>` 取可打印字符（`text.as_deref()`）；编辑态动作以 `canvas::Action::request_redraw().and_capture()` 消费按键，提交用 `publish(Message::ReferenceSet(v)).and_capture()`。

**音源切换（App/bridge 侧）**：
- App 启动时读取 `tuner_core::input_devices()`（失败时 `devices = vec![]`，不阻断，仍尝试默认采集）；保存 `devices: Vec<DeviceInfo>`、`device_index: Option<usize>`、`device_label: String`。
  - 若 `--device Some(name)`：在 `devices` 中先忽略大小写精确匹配，再忽略大小写包含匹配；找到 → `device_index=Some(idx)`、`device_label=规范设备名`；找不到 → `None`、label=用户请求名（采集本就会失败并显示错误）。
  - 若 `--device None`：若存在 `is_default=true` 条目 → `Some(该下标)`、label 取其名（如 `Default Audio Device`）；否则 `None`、label=`Default Input`。
  - `device_count = devices.len()`；列表来自已过滤的 `input_devices()`（除 default 外只保留可查询到采样率提示的设备；仍可能含可查询采样率的 ALSA 插件/虚拟设备与重复条目），切换照过滤后的列表轮转（含默认条目）。
- `Message::DevicePrev/DeviceNext`：若 `devices.len() <= 1` 直接忽略；否则下一索引：`None` + Next → `Some(0)`；`None` + Prev → `Some(len-1)`；`Some(i)` → `Some((i+1)%len)` / `Some((i+len-1)%len)`。切换设备：先停止并丢弃旧 Bridge（`stop()` 再 drop；旧订阅流随之结束），再用新设备名 `Some(name)` 与当前 `self.config` 调用 `bridge::spawn`；成功则 `bridge=Some(new)`、清空 `error`、`display=None`、更新 `device_index/device_label`；失败则 `bridge=None`、`display=None`、`error=Some("Audio initialization failed: …")`（沿用瞬态提示规则）。新 `BridgeSource` 身份改变，`Subscription::run_with` 自动重建订阅。该切换在 `update` 中同步执行可接受（正常切换毫秒级；遇瞬态失败最多约 1.1s 等待），无需额外任务 API。失败后箭头仍可继续切换其它设备。
- `update` 中同步 `stop` 旧 Bridge 必须在 `spawn` 之前，确保旧音频线程/流释放后再打开新流，避免设备占用。

**A4 基准实时微调（core/bridge/App 侧）**：
- `TunerEngine::set_a4_hz(&mut self, a4_hz: f64) -> Result<(), ConfigError>`：校验有限且在 `[400, 480]`；仅更新 `self.config.a4_hz`，不重建 `SpectrumAnalyzer`、不清空 `HoldState`；之后每个 hop 的 `pitch::analyze(held_freq_hz, new_a4)` 使用新基准（已保持中的频率也在下一 hop 用新基准重算）。
- bridge 控制通道：Bridge 持有 crossbeam channel 命令发送端（容量 ≥ 8 均可），命令 `BridgeCommand::SetA4(f64)`；pipeline 线程每轮 `try_recv()` 处理，`SetA4` 调 `engine.set_a4_hz`，校验失败则发布 `Message::Error(error.to_string())`。`Bridge::set_reference(&self, a4_hz: f64) -> Result<(), String>` 发送命令（通道断开返回错误字符串）；不重开音频、不清空保持状态。
- `Message::ReferenceStep(delta: i32)`：忽略 delta=0；`new = (config.a4_hz + delta as f64)` 钳到 `[400.0, 480.0]`；若与旧值相同不做动作；否则 `self.config.a4_hz = new`，控制行/状态行立即显示新值，若存在 Bridge 则 `set_reference(new)`；下个 hop 的 pitch 反映新基准（最多约一个 hop 间隔）。步长 1 Hz，点击 8 次 440 → 432；边界 400/480 点击保持原值不报错。
- 手工输入小数（点击 A4 值区）：点击 x∈[116,304)、y∈[368,392) 进入编辑态；`Program::State` 的 `TunerControlState` 保存 `ReferenceEdit { buffer, replace_all, error }`。初始 buffer 为当前 `config.a4_hz` 的 `{:.1}` 且首字符全替换；仅接受 ASCII 数字与小数点（逗号规范成点，其余字符忽略），最多 1 位小数、总字符数 ≤ 5；Backspace 删除；Enter 解析（trim、允许尾部小数点如 `432.`→432.0，范围 [400,480]，最多 1 位小数）成功且与当前不同则发布 `Message::ReferenceSet(value)`，相同则仅重绘；解析失败保留编辑态并显示红字提示（Empty/Format → `invalid A4; e.g. 432.5`，Range → `A4 must be 400-480 Hz`）。Esc 或点击编辑区外（含按钮）取消草稿；点到按钮时按钮动作照常生效。App 收到 `ReferenceSet`：finite 且在 [400,480] 且与当前不同才更新 config 并 `bridge.set_reference`，否则静默忽略；UI 立即显示新基准，pitch 在下一 hop 生效。
- 注意：`DisplayState` 的 pitch 是上一 hop 以旧/新基准计算的混合过渡期，UI 显示以下一帧为准；控制行显示的是 App 当前配置值（立即）。

**可测纯函数与测试（实现必须包含）**：
- App 侧：设备轮转索引（`None`、`Some(i)`、len=0/1/3、正反向回绕）、A4 Step 的钳制与边界不变（440→441/439、400-1→400、480+1→480）；`TunerEngine::set_a4_hz` 由 core 测试（拒绝非法值；同一音频流 440→432 后 440 Hz 对应约 +31.8 cents、432 Hz 对应 0；既有 hold 状态不被清空）。
- widgets 侧：`action_at` 命中四个按钮返回正确 Message（DevicePrev/DeviceNext/ReferenceStep(-1)/ReferenceStep(1)）、点按钮外返回 None；`device_count <= 1` 时设备箭头不产生动作而 Reference 按钮仍生效；绘制与命中坐标同源。

## 8. 测试与验收（完成定义）

每项都必须可复现（命令与退出码）。

1. `cargo build --workspace`（debug 与 release 至少各一次；release 验证产物运行）。
2. `cargo test --workspace` 全绿，含：
   - tuner-core 单元测试：pitch 用例（5.3 列）；hold 用例（5.4 列）；dsp 合成正弦波（精确频率 440、220、1234.5、方波/谐波较小峰、全零、静音、边界）验证频率误差、dBFS 合理；pipeline 端到端：合成正弦流经 `TunerEngine` 输出 DisplayState 验证；`set_a4_hz` 拒绝非法基准、实时切到 432 后 440 Hz 对应约 +31.8 cents 且 432 Hz 为 0、且不清空既有 hold；`input_devices()` 过滤：默认 hint=None 保留、非默认 hint=None 剔除、已知 hint 保留且顺序不变、merge 后仍最多一个 default。
   - tuner-app 中纯函数测试：cents 格式化、格式化 Hz/dB 字符串（如 `format_cents`, `format_hz`, `format_db`）；设备轮转索引（None/Some、len=0/1/3、回绕）；ReferenceStep 的钳制与边界不变；ReferenceSet 合法小数与越界/非有限忽略；`parse_reference_input`（432.5 / 432. / 400 / 480 接受；空、2 位小数、越界拒绝）；编辑态键入（逗号规范化、1 位小数上限、≤5 字符）、Backspace 首字符全替换、Enter 提交/非法保留提示、Esc/点外取消、编辑中点击按钮取消草稿并派发按钮；`action_at` 命中四个按钮返回各自 Message、按钮外返回 None、`device_count<=1` 时设备箭头禁用而 Reference 仍有效；canvas 绘制可在测试里不崩溃（能测则测）。
3. `cargo doc --workspace --no-deps` 无 warning（陌生的 crate API 通过 `cargo doc` 打开确认）。
4. `cargo clippy --workspace --all-targets -- -D warnings` 全绿（或给出无法避免的允许列表理由）。
5. 运行验证（如果环境有 Wayland 显示与音频源）：
   - `cargo run -p tuner-app -- --list-devices` 输出设备列表；
   - 构建 release 后实际启动 GUI 一段时间（在有 wayland session 下），确认收到音频帧/无 panic；如果无可用显示器/GPU，记录限制并做 headless 管道测试替代（例如额外写一个 `--headless-dry-run`? 不必；可用测试代替）。**不要求必须开 GUI**，但尽量验证。若使用 PipeWire null-sink 生成正弦测试信号可做端到端验证（`pactl load-module module-null-sink` + `paplay` 正弦文件；谨慎，不破坏用户设置，验证后卸载模块）。
6. 确认依赖树里没有 x11 后端：`cargo tree -p tuner-app -e features`/`cargo tree -i x11` 中无 `x11`/`x11-dl` 依赖（iced-winit 的 wayland feature 不应引入）；如果 wayland feature 强制依赖 x11，则报告并把方案调整写回 DESIGN.md。
7. 文档：README.md（构建、运行、参数、限制）；DESIGN.md/AGENTS.md 与实现同步。

## 9. 里程碑

- M0（lead）：DESIGN.md + AGENTS.md；环境探测。
- M1（并行）：core agent → `crates/tuner-core` 全实现 + 测试；research agent → `docs/research.md`（iced 0.14 / cpal 0.18 / rustfft / SPSC / clap API，含最小可编译示例与 feature 结论）。
- M2：ui agent → `crates/tuner-app` 全实现（依赖 M1 产物与 research 文档）。
- M3：qa agent → 构建、测试、clippy、doc、headless/真实运行冒烟、依赖树检查，产出 `docs/qa-report.md`；lead 审阅修复与集成。
- M4：README、最终提交（identity 按系统规则）。
