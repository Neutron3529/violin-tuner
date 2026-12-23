# 音高采集与显示调音器（pitch-meter）— 设计文档

> 本文档由 lead agent 维护，描述需求、架构与算法细节。实现 agent 以此文为唯一需求来源。

## 1. 项目概述

一个桌面调音器应用：读取麦克风声音，实时分析**能量最高的频率**，以图形化方式显示音名、音分偏移、频率（Hz）与响度（dB）。界面参考夹式调音器 ET-05V 的布局（见第 4 节）。仅支持 Wayland。

## 2. 功能需求（FR）

| 编号 | 需求 |
|------|------|
| FR-1 | 通过默认输入设备（麦克风）采集单声道 f32 音频流 |
| FR-2 | 对音频帧做 FFT，找出能量最高的频率（峰值检测） |
| FR-3 | 以可配置基准频率 ref（默认 A4=440Hz）计算当前音名、八度、音分偏移（cents） |
| FR-4 | 音分计显示：-50 ~ +50 刻度条 + 彩色指针（绿→黄→白→红渐变，中央 0 为白） |
| FR-5 | 信息增强显示：当前音高频率（Hz，1 位小数）+ 当前能量最高频率的分贝数（dBFS） |
| FR-6 | **衰减保持逻辑**（核心交互，见 6.4）：维护「上一时刻显示的频率与响度」，用「上次响度 × 衰减」与「当前响度」比较，决定继续显示旧频率还是切换到新频率 |
| FR-7 | 基准频率可修改：UI 提供输入框修改 ref（A4 基准） |
| FR-8 | 仅 Wayland：不编译、不依赖 X11 后端 |
| FR-9 | 标准音高显示：根据 ref（A4=440Hz）算出当前频率最接近的标准音频率（Hz），辅助精准调音 |

## 3. 非功能需求（NFR）

| 编号 | 需求 |
|------|------|
| NFR-1 | 分析延迟可接受（帧长 8192 @ 48kHz ≈ 171ms；调音器场景无需极低延迟） |
| NFR-2 | UI 流畅：渲染由 iced 驱动，分析数据更新 ~10Hz |
| NFR-3 | 无 GPU 时可软件渲染（保留 tiny-skia 后备） |
| NFR-4 | 错误友好：无麦克风 / 无设备 / 打开流失败时显示明确错误信息，不 panic |
| NFR-5 | 代码质量：`cargo build` 无 error，`cargo test` 通过，`cargo clippy` 尽量无 warning |

## 4. UI 设计规格

参考 ET-05V 截图布局（深色背景）：

```
┌───────────────────────────────┐
│    -50         0        +50   │  ← 刻度标签
│   ▂▂▂▂▂▂▂▂▂▂█▂▂▂▂▂▂▂▂▂▂       │  ← 彩色音分计（绿→黄→白→红）+ 指针
│                               │
│          2  A                 │  ← 八度数字（小）+ 音名（大）
│                               │
│   440.7 Hz      -12.3 dB      │  ← 频率 + 分贝
│      标准 A4 440.0 Hz         │  ← 标准音高（FR-9）
│          Violin               │  ← 模式标签（预设选择，纯显示）
├───────────────────────────────┤
│  A4 基准: [440.0] Hz          │  ← 控制区
│  衰减速率: [1.0] dB/s         │
│  [暂停 / 继续]                │
└───────────────────────────────┘
```

- 背景 `#1a1a1a`，文字白色
- 音名大号（~100px），八度小号（~40px）
- 音分计：自定义 widget（canvas 或 Shape 组合）绘制刻度 + 渐变条 + 指针
- 模式标签：预设下拉（Violin / Guitar / Ukulele / Bass / Chromatic），目前为纯显示，不影响分析算法
- 控制区：基准频率输入框、衰减速率输入框、暂停/继续按钮

## 5. 架构设计

### 5.1 模块图

```
src/
├── main.rs          # 入口：启动 iced 应用，初始化共享状态
├── audio.rs         # 麦克风采集（cpal）→ 写入共享样本缓冲
├── dsp.rs           # FFT、峰值检测、音名/cents 计算、衰减保持逻辑（纯函数为主）
├── app.rs           # iced Application：Message / update / view / subscription
└── ui/
    └── meter.rs     # 音分计自定义 widget
```

### 5.2 数据流

```
[cpal 音频线程] --写入--> [共享环形缓冲 (Mutex<Vec<f32>>)]
                                 |
[iced subscription (~100ms)] <--拉取最近 N 样本--> [dsp::analyze_frame]
                                 |
                     [AnalysisResult { freq, db, note, octave, cents }]
                                 |
                     [衰减保持逻辑 apply_hold(HoldState, ...)]
                                 |
                     [Message::AnalysisUpdate] --> app::update --> view
```

### 5.3 线程模型

- **主线程**：iced 运行时（winit 事件循环 + 渲染）
- **音频线程**：cpal stream callback，把采样写入共享缓冲（只写不算）
- **分析**：由 iced subscription 定时触发，从共享缓冲拉取一帧做 FFT 与衰减逻辑
- **共享状态**：`Arc<Mutex<...>>` 包裹样本缓冲与 `HoldState`；音频线程写入频繁，分析线程按帧读取，锁竞争可控

### 5.4 关键类型约定

```rust
// dsp.rs
/// 标准音高计算（FR-9）：最接近半音的理想频率（Hz）
pub fn standard_freq(freq: f32, ref_freq: f32) -> f32;

pub struct AnalysisResult {
    pub freq: f32,        // 能量最高频率 (Hz)
    pub db: f32,          // 该频率的响度 (dBFS)
    pub note: &'static str, // 音名 "C".."B"
    pub octave: u8,       // 八度数字
    pub cents: f32,       // 音分偏移 (-50..+50，已钳制用于显示)
}

pub struct HoldState {
    pub last_shown_freq: f32, // 上一时刻显示的频率
    pub last_shown_db: f32,   // 上一时刻显示的响度
}

pub struct DspConfig {
    pub sample_rate: u32,
    pub fft_size: usize,
    pub ref_freq: f32,     // A4 基准，默认 440.0
    pub decay_rate: f32,   // 衰减保持速率 dB/s，默认 1.0
    pub freq_min: f32,     // 峰值搜索下限，默认 40.0
    pub freq_max: f32,     // 峰值搜索上限，默认 2000.0
}
```

## 6. 算法细节

### 6.1 FFT 与峰值检测

- 采样率：48000 Hz（设备默认），单声道 f32
- 帧长 N：默认 8192（≈171ms @48k，bin ≈ 5.86Hz），可配置 4096 / 8192 / 16384
  - 权衡：N 越大低频分辨率越好但延迟越高；8192 对吉他低音 E2(82Hz) 配合抛物线插值可接受
- 窗函数：Hann
- FFT：rustfft 6.x 无 `RealFft`，改用复数 FFT：实数样本填 `Complex::new(sample, 0.0)`，用 `FftPlanner::plan_fft_forward(N)` 处理
- 幅度谱：`|X[k]|`，bin 频率 = `k × sample_rate / N`
- 峰值检测：在 `[freq_min, freq_max]`（默认 40~2000Hz）内找最大 bin，排除 DC
- **抛物线插值**：用峰值 bin 及左右相邻 bin 的幅度做抛物线拟合，把频率精度提升到亚 bin 级

### 6.2 分贝计算

```
peak_amp = max(|X[k]|) × 4 / N        // 归一化到全 Scale
db = 20 × log10(max(peak_amp, 1e-9))  // dBFS，0 dB = 满 Scale
```

幅度按单边谱补偿（×2）与 Hann 窗相干增益补偿（×2）合并为 ×4/N：
Hann 窗的相干增益为 0.5，归一化时需再除以 0.5（即乘 2），
故总补偿为 2 × 2 = 4。这样正弦稳态信号的 dB 读数接近 0 dB。
显示形如 `-12.3 dB`。

### 6.3 音名与音分计算

```
n_semitones = 12 × log2(f / ref)      // 相对 A4 的半音数（浮点）
nearest     = round(n_semitones)      // 最近半音
note_index  = (9 + nearest) mod 12    // C=0 音名表，A4 对应 index 9
octave      = 4 + floor((9 + nearest) / 12)
cents       = 100 × (n_semitones - nearest)   // 显示前钳制到 ±50
```

标准音高（最近半音的理想频率，FR-9）：
```
standard_freq = ref × 2^(nearest / 12)
```
把最近半音数 nearest 代回十二平均律，得到该音「应该是多少 Hz」，
作为调音靶子（A4=440.0、C4≈261.6）。对应纯函数 `dsp::standard_freq(freq, ref)`。

音名表：`["C","C#","D","D#","E","F","F#","G","G#","A","A#","B"]`

示例：
- f=440 → n=0 → nearest=0 → A4, 0 cents
- f=443 → n≈0.117 → nearest=0 → A4, +11.7 cents
- f=82.4 → n≈-29.3 → nearest=-29 → E2, ~-3 cents（吉他低音 E）

### 6.4 衰减保持逻辑（主人指定，核心）

状态只记录「上一时刻显示的频率与响度」，**无记忆**（不保留历史序列）。

每帧（`dt` = 距上一帧的秒数）：

```
effective_prev_db = last_shown_db - decay_rate × dt

if effective_prev_db >= current_db:
    shown_freq = last_shown_freq          # 继续显示之前的频率
    last_shown_db = effective_prev_db     # 响度按速率继续衰减
else:
    shown_freq = current_freq             # 切换到当前频率
    last_shown_freq = current_freq
    last_shown_db   = current_db
```

- 初始状态：以 `last_shown_freq <= 0.0` 作为「无历史」哨兵，
  首帧检测到音高时直接切换显示，不经过衰减。
- `decay_rate` 默认 1.0 dB/s（可配置 0.5~10）；速率越大切换越灵敏
- 含义：信号消失后，显示频率会"保持"一段时间（旧响度线性衰减），直到当前能量超过衰减后的旧响度才切换
- 可选：对 `shown_freq` 做轻度 EMA 平滑（α≈0.3）避免数字乱跳（实现 agent 自行决定）

## 7. 配置项与默认值

| 配置 | 默认 | 范围 | 说明 |
|------|------|------|------|
| ref_freq | 440.0 | 400~480 | A4 基准频率（UI 可改） |
| decay_rate | 1.0 | 0.5~10 | 衰减保持速率 dB/s（UI 可改） |
| fft_size | 8192 | 4096/8192/16384 | FFT 帧长 |
| analysis_interval | 100ms | 40~200ms | 分析更新间隔 |
| freq_min / freq_max | 40 / 2000 Hz | — | 峰值搜索范围 |

## 8. 技术选型与依赖

| crate | 版本 | 用途 | feature 要点 |
|-------|------|------|--------------|
| iced | 0.14 | GUI（Elm 架构） | `default-features = false`，显式启用 `wayland`，**不启用 `x11`**；保留 `wgpu` + `tiny-skia` 渲染 |
| cpal | 0.18 | 麦克风采集 | Linux 默认 ALSA 后端（`alsa` 非 optional）；如设备枚举失败可加 `pipewire` feature |
| rustfft | 6.4 | FFT | — |
| num-complex | 0.4 | rustfft 依赖 | — |

### 8.1 Wayland-only 策略（FR-8）

iced 0.14 提供独立 `x11` / `wayland` feature：

```toml
[dependencies]
iced = { version = "0.14", default-features = false, features = [
    "wgpu", "tiny-skia", "wayland", "crisp", "web-colors", "thread-pool",
] }
```

- 不列入 `x11`，则 winit 不编译 X11 后端
- 验证：`cargo tree | grep -iE "x11|xcb"` 应无 X11 相关 crate（wayland 相关除外）
- 运行时依赖 `WAYLAND_DISPLAY` 环境变量（本环境为 `wayland-1`）

### 8.2 依赖管理

- 用 `cargo add` 添加依赖，版本以拉取到的最新稳定版为准（上表为参考）
- 陌生 API 用 `cargo doc --open` 或 docs.rs 查文档
- 不引入本表未列出的依赖；确需新增先在报告中说明理由

## 9. 测试策略

- **单元测试**（`tests/dsp_tests.rs`，针对 dsp 纯函数）：
  - 音名计算：440→A4/0c、82.4→E2、261.6→C4、443→A4/+11.7c、边界八度
  - 衰减逻辑：构造帧序列，验证「保持→切换」行为与衰减速率正确
  - 峰值检测：合成 440Hz / 82Hz 正弦波，验证识别频率误差 < 1%
- **集成测试**：音频采集依赖真实设备，难以无头测试，跳过或 mock
- **编译验证**：`cargo build`、`cargo clippy`
- **运行验证**（lead 负责）：`cargo run` 确认 GUI 启动、麦克风采集工作

## 10. 已知限制与未来工作

- 仅支持默认输入设备（无多设备选择 UI）
- 无录音 / 波形历史显示
- 模式标签（Violin 等）目前为纯显示，不影响分析
- 未来可扩展：多设备选择、波形图、按乐器加谐波权重、配置文件持久化、Headless 测试模式