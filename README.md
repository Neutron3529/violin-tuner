# recorder — 实时调音器（Rust + iced，Wayland）

从麦克风读取音频，实时找出当前窗口中能量最高的频率，在 iced 图形界面上显示音名、音分偏移、频率（Hz）与分贝数（dB）。
界面灵感来自夹式调音器：深色面板、顶部 `-50 … 0 … +50` 彩色刻度、中央七段数码管大数字和蓝色音名/频率小字。

- 需求/设计真源：[DESIGN.md](DESIGN.md)
- 组织结构与分工：[AGENTS.md](AGENTS.md)

## 功能概览

- 麦克风采集（cpal / ALSA → PulseAudio / PipeWire 路由）；任意声道数下混为单声道。
- FFT 峰值检测（rustfft，Hann 窗，对数功率抛物线插值，默认窗口 16384、hop 4096）：频率分辨率约 `fs / 16384`，插值后可达亚 Hz 精度。
- 以可配置的 A4 基准（默认 440 Hz）计算 MIDI 音高、音名（`A4`、`C#4` 等）与 cents 偏移（范围 `[-50, +50]`）。
- **峰值保持 + 无记忆指数衰减**：把「上一时刻显示的频率能量 × 衰减」与本帧最高峰能量比较，更大者决定保持旧频率还是刷新为当前频率；衰减率可调，默认每秒 10 dB（`--decay`）。
- 界面显示：
  - 顶部 40 段彩色刻度（绿 → 黄 → 红）与游标；左右端 `-50` / `+50`；
  - 七段数码管显示带符号的 cents 偏移（`+7`、`-12`、`0`），按偏差大小变色（近准浅绿、正常浅蓝白、偏大暖橙）；
  - 音名（蓝色大字，如 `A4`）；
  - 当前显示（保持后）音高的 Hz 数，如 `440.3 Hz`；
  - 本帧能量最高峰的 dB 数（dBFS，含 Hann 窗相干增益归一化），如 `-18.4 dB`；
  - 底部状态行：A4 基准、保持能量 dB、衰减率，以及 `LIVE`（本帧刷新）/`HOLD`（保持旧峰）/ `Waiting for sound...`；
  - 交互控制行：音源切换 `<` / `>` 按钮与当前设备名（`Device i/n: ...`）；A4 基准的 `-1` / `+1` 按钮与 `A4 = 440.0 Hz` 值区（点击值区可手工输入小数，如 `432.5`）。
- **只支持 Wayland**：iced 以 `default-features = false` 编译，只启用 `wayland` 相关 feature，不启用 `x11` 后端。
- 不录音、不写音频文件，也不做泛音/音色识别。

## 构建

前置条件：

- Linux，Wayland 会话（`WAYLAND_DISPLAY` 与 `XDG_RUNTIME_DIR` 可用），有可用的 GPU/Vulkan 或 GL 驱动（iced 使用 wgpu 渲染）。
- Rust（edition 2024，需要 Rust 1.85+；本仓库在 nightly 1.103 上验证）。
- 系统开发库：`alsa`（`pkg-config --modversion alsa` 能查到，例如 `libasound2-dev`）及 `pkg-config`；Wayland 会话本身。winit 的 wayland 后端会通过 `wayland-dlopen` 运行时加载系统 Wayland 客户端库。

```sh
cargo build --release --workspace
```

产物：`target/release/recorder-tuner`。

## 运行

在 Wayland 会话内：

```sh
./target/release/recorder-tuner
# 或
cargo run --release -p tuner-app -- --reference 442 --decay 15
```

窗口固定 420×560，标题 `Recorder Tuner`。关闭窗口即退出并停止采集线程。

### 命令行参数

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `-r, --reference <HZ>` | `440` | A4 基准频率，合法范围 `[400, 480]` |
| `-d, --decay <DB_PER_SEC>` | `10` | 峰值保持衰减率 dB/秒，合法范围 `[0, 120]`（0 = 永不衰减） |
| `--device <NAME>` | 系统默认输入设备 | 输入设备名（精确名优先，其次大小写不敏感的子串匹配；`default` 或 `Default Audio Device` 指向系统默认输入设备） |
| `--fft-size <N>` | `16384` | FFT 窗口长度：2 的幂，范围 `[4096, 65536]` |
| `--hop-size <H>` | `4096` | hop：`> 0` 且 `<= fft-size`；决定刷新率（如 4096 @ 48 kHz ≈ 11.7 次/秒） |
| `--min-freq <HZ>` | `60` | 峰搜索下限（`>= 20`） |
| `--max-freq <HZ>` | `4200` | 峰搜索上限（`> min-freq`，`<= 20000`） |
| `--silence-db <DB>` | `-90` | 静音阈值 dBFS，范围 `[-120, -30]` |
| `--list-devices` | — | 列出可用输入设备（除默认设备外只列出能查询到采样率提示的设备）后退出 |
| `--version` / `--help` | — | 版本 / 英文帮助 |

非法参数会打印清晰的 `error: ...` 到 stderr 并以退出码 2 结束，不会 panic。

`--list-devices` 示例：

```sh
./target/release/recorder-tuner --list-devices
# Available audio input devices:
#   Discard all samples (playback) or generate zero samples (capture)  48000 Hz
#   ...
#   HD-Audio Generic, ALC274 Analog  48000 Hz
#   Default Audio Device (default)  48000 Hz
```

列表来自 cpal 对 ALSA PCM 的枚举，并经过过滤：除系统默认设备外，只保留能查询到默认采样率提示的条目（采样率未知的 ALSA 插件/虚拟设备会被隐藏）；默认设备条目即使查询不到采样率也会保留（若它不在枚举结果中会自动补一条，标注 `(default)`）。列表仍可能包含可查询采样率的插件/虚拟设备以及重复条目。界面内的设备切换同样使用过滤后的列表。指定设备名请从该列表选取，或传 `default` 使用默认输入。

> ALSA 探测阶段（包括 `--list-devices` 和窗口启动时的设备枚举/打开）可能由底层库直接向 stderr 打印 `/dev/dsp`、`pcm_dsnoop` 或设备插孔相关的提示，这属于系统库噪声，不代表程序失败，不影响采集。

## 界面操作

窗口内用鼠标即可完成两项常用调整，无需重启或改命令行：

- **切换输入音源**：信息行下方的设备行显示 `Device i/n: <设备名>`；点击左侧 `<` 或右侧 `>` 按钮在过滤后的 `--list-devices` 设备列表里前后轮转（含默认设备条目，不显示除 default 外采样率未知的设备），程序会立即停止旧采集流并打开新设备的流。只有 1 个设备时箭头禁用。切换失败会显示红色错误（瞬态失败同时打印到 stderr），但仍可继续点击箭头尝试其它设备。
- **调整 A4 基准**：A4 行提供 `-1` / `+1` 两个按钮，每点一次按 1 Hz 步进，合法范围 `[400, 480]`，到达 400 或 480 后不再变化（点击 8 次可把 440 调到 432）。也可以点击中间的 `A4 = 440.0 Hz` 值区进入手工输入：输入小数（最多 1 位小数，逗号会规范为小数点，总长 ≤ 5 字符），按 Enter 提交，Esc 或点击编辑区外取消；非法输入（格式不对或超出 400–480）会留在编辑态并显示红色提示。确认后界面立即显示新基准，已保持的频率会在下一个分析 hop（约 85 ms）以新基准重新计算音名与 cents。
- 手工输入示例：点击 `A4 = 440.0 Hz` → 输入 `432.5` → Enter；再按 `-1` 即到 `431.5`。
- A4 调整只影响音高映射，不重启音频流、不清空峰值保持状态；该改动通过 bridge 的命令通道实时送达 pipeline 线程。

## 显示与算法要点

### 频率与能量（tuner-core/src/dsp.rs）

- Hann 窗 `w[i] = 0.5 * (1 - cos(2π i / (N-1)))`，`S1 = Σ w[i]`。
- 单边功率谱（主 bin 音高幅度平方）：`P[k] = |X[k]|² / (S1/2)²`；`dBFS = 10·log10(P_peak)` 钳到 `[-120, +6]`。
- 峰值 bin 用对数功率三点抛物线插值得到亚 bin 精度，输出 `freq_hz`、`power`、`dbfs`、`bin`。
- 低于静音阈值 `silence_dbfs` 的帧视为无信号（`Peak = None`，UI 显示 `--` / `Waiting for sound...`）。

### 音名与偏移（tuner-core/src/pitch.rs）

- `midi = 69 + 12·log2(f / a4_hz)`；最近音高 `m = round(midi)`；
- `cents = (midi - m)·100 ∈ [-50, +50]`；
- 音名索引 `m mod 12` 映射 `C C# D D# E F F# G G# A A# B`，八度 `floor(m/12) - 1`。
- 例：440 Hz（A4=440）→ `A4`、`0` cents；442 Hz → `A4`、`+7.85` cents；261.63 Hz → `C4`、`0` cents。

### 峰值保持 + 衰减（tuner-core/src/hold.rs）

状态只记录上一次显示的频率与线性功率（无记忆）：

1. 衰减系数 `k = 10^(-decay_db_per_sec · dt / 10)`，`dt = hop_size / sample_rate`（用音频时钟，确定性强）。
2. 衰减后保持能量 `decayed = held_power · k`。
3. 若本帧有有效峰且 `current_power > decayed`（严格大于）：刷新为当前峰（`accepted_current = true`）。
4. 否则保持旧频率，能量取 `decayed`；当前帧无有效峰或能量低于静音阈值时只衰减，衰减到 `floor_power = 10^(silence_dbfs/10)` 以下后清空。
5. `--decay 0` 时 `k = 1`，即永不衰减的 peak-hold。

界面据此把「保持后频率」用于音名/七段数字/游标/Hz，把「本帧原始最高峰」的 dB（`current_dbfs`）单独显示在信息行右侧；底部同时显示保持能量（衰减后）供观察 hold 行为。

## 项目结构

```
Cargo.toml                     # workspace（members = ["crates/*"], edition 2024）
DESIGN.md / AGENTS.md / README.md
crates/
  tuner-core/                  # 纯逻辑库 + 采集
    src/config.rs              # TunerConfig（默认值与 validate）
    src/dsp.rs                 # Hann 窗、FFT、峰值、插值、dBFS
    src/pitch.rs               # MIDI / Note / cents
    src/hold.rs                # HoldState 峰值保持与衰减
    src/pipeline.rs            # TunerEngine：滑窗 + hop + 产出 DisplayState
    src/audio.rs               # cpal 采集、下混、无锁/有界队列、设备枚举
  tuner-app/                   # iced 可执行文件（Wayland only）
    src/main.rs                # clap CLI、窗口与 iced 启动
    src/app.rs                 # iced App、Message、Subscription、view
    src/bridge.rs              # 采集线程 → TunerEngine → latest-wins 发布
    src/fmt.rs                 # format_cents / format_hz / format_db
    src/theme.rs               # 配色与尺寸常量
    src/widgets/mod.rs         # TunerPanel：canvas Program、布局、文字与状态
    src/widgets/meter.rs       # -50..+50 刻度条与游标
    src/widgets/seven_seg.rs   # 七段数码管（三格：符号、十位、个位）
docs/qa-report.md              # 验收记录
```

线程与数据流：

```
cpal 回调（实时，仅下混 + try_send，不分配不阻塞）
  → crossbeam 有界队列 → bridge 线程（drain_into + TunerEngine::push_samples）
  → latest-wins 发布（Condvar）→ iced Subscription（stream::channel）
  → App::update → TunerView → canvas 重绘
```

## 测试与验证

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo doc --workspace --no-deps
cargo fmt --all -- --check
```

- tuner-core 覆盖 pitch / hold / dsp / pipeline 的合成正弦、谐波次峰、静音、边界与衰减可乘性等；另有带 `#[ignore]` 的真实采集冒烟：
  `cargo test -p tuner-core --lib audio::tests::live_capture_smoke -- --ignored --nocapture`
- tuner-app 覆盖 `format_cents/hz/db`、七段映射、刻度位置与颜色、TunerView 辅助逻辑。
- `cargo tree -p tuner-app -i x11` 应无匹配（未启用 x11 后端；winit 的 wayland 特性不拉入 x11 crate）。
- 详细验收命令、退出码与风险记录见 [docs/qa-report.md](docs/qa-report.md)。

## 限制与说明

- 仅在 Wayland 下运行；不启用 X11 后端，不保证在 X11/XWayland 下工作。
- 画面只使用 iced 内嵌字体（Fira Sans）绘制 ASCII 文本；不支持中文界面文字，避免缺失字形。
- 只取能量最高峰，不做泛音/音色判别；强泛音或环境噪声可能影响调音器读数，可用 `--min-freq` / `--max-freq` 缩小搜索范围。
- 默认刷新率由 `--hop-size` 决定，显示更新受 iced 事件循环驱动；衰减与保持按音频时间（hop/sample_rate）计算，不依赖墙上时钟。
- 启动阶段若系统默认输入瞬时不可用（如 PipeWire/ALSA 默认节点正在切换或被占用），程序会对瞬态设备错误最多尝试 5 次（每次间隔 250ms），仍失败则在界面显示红色错误并打印到 stderr；此时重启程序或从 `--list-devices` 选用其它 `--device` 即可。程序不做自动设备回退，界面内暂不提供手动重试按钮。
