# TODO NOW — pitch-meter 待修复事项交接

> 本文档由 lead agent 整理，供后续 agent 继续修复。整理时间：2026-12-23。
> 项目规范见 AGENTS.md / DESIGN.md，请先阅读再动手。

## 1. 项目当前状态

- 仓库：/me/recorder（Rust + iced + cpal + rustfft，仅 Wayland 调音器，edition 2024）
- git 提交历史（最新在前）：
  - 6ed10c3 fix: 音频采集回退到可用输入设备（src/audio.rs 140 → 250 行）
  - a15491c chore: 忽略根目录构建产物 pitch-meter
  - d970e37 feat: 新增标准音高计算与显示（FR-9）
  - d1ee506 docs: DESIGN.md 增加 FR-9 标准音高设计与 standard_freq 公式
  - 71cf6a0 docs: 同步实现决策到 DESIGN.md 与 AGENTS.md
- 工作区干净（git status 无未提交修改）
- 验收基线（6ed10c3 之后复测）：
  - cargo build 无 error
  - cargo test 全过：lib 11 + dsp_tests 15 + doctest 3，0 failed
  - cargo clippy --all-targets 无 error（剩 2 个既有 warning，见第 3 节）
  - cargo tree | grep -iE "x11|xcb" 无匹配（FR-8 通过）

## 2. 高优先级：采样率 bug（440Hz 音叉显示 481.0 Hz）

### 现象
- 用 440Hz 音叉测试，GUI 显示 481.0 Hz（期望 440.0 Hz）
- 主人怀疑：实际采样率被算错（44100Hz 当成 48000Hz）

### 初步分析（lead 已查到的线索）
- 440 × 48000/44100 ≈ 478.9 Hz，与 481 Hz 接近（差值来自 FFT 抛物线插值 / Hann 窗误差），
  采样率错配方向基本吻合
- 线索链：
  1. src/app.rs:78 — `dsp_cfg: DspConfig::default()`，DspConfig 用默认值构造，
     未把实际采集采样率传入
  2. src/app.rs:109-110 — `audio::take_recent(&app.samples, app.dsp_cfg.fft_size)`
     → `dsp::analyze_frame(&frame, &app.dsp_cfg)`，分析只依赖 DspConfig
  3. src/audio.rs（6ed10c3 已改）— `pick_input_config()` 采样率选择：
     优先 48kHz（SAMPLE_RATE_48K）→ 44.1kHz（SAMPLE_RATE_CD）→ 最大采样率
  4. 原版 audio.rs 曾有 `let _sample_rate = config.sample_rate();`
     （采样率被丢弃，从未传递给分析端）

### 待确认（后续 agent 先查这些再改）
- src/dsp.rs 中 DspConfig 是否有 sample_rate 字段？默认值是多少？
- analyze_frame 的频率换算（bin → Hz）是否使用 DspConfig.sample_rate？
- 实际运行时采集到的采样率是多少？
  - 可用临时 eprintln!(config.sample_rate()) 或 cpal 日志确认
  - 注意：fallback 到 ALSA hw:2 时 Realtek ALC274 原生采样率可能是 44100，
    而 PipeWire source（alsa_input.pci-0000_05_00.6.analog-stereo）是 48000，
    两条路径采样率可能不同

### 修复方向（供参考，以实际代码为准）
- 让 start_capture 把实际采样率传出来（返回值或输出参数），
  app.rs 构造 DspConfig 时写入真实采样率
- 或 DSP 内部频率计算改用真实采样率
- 修完后用合成信号验证：440Hz @ 44100 采样率的样本经过 analyze_frame
  应输出 ≈440 Hz（现有 dsp_tests 的合成波测试可参考 sintal/sine 辅助函数）

## 3. 低优先级：clippy 既有 warning（2 个，非 audio.rs 引入）

- src/dsp.rs:428 — field_reassign_with_default（lib test 触发）
- tests/dsp_tests.rs:131-134 — field_reassign_with_default：
  ```rust
  let mut state = HoldState::default();
  state.last_shown_freq = 440.0;
  state.last_shown_db = -10.0;
  ```
- 修复：改用结构体字面量初始化（先确认 HoldState 全部字段再改）
- 注意：这两个文件不属于 audio.rs 任务范围，改动前确认不破坏现有测试

## 4. 环境信息（排查音频问题用）

- Arch Linux，PipeWire 1.6.12（pipewire + pipewire-pulse 均运行中）
- 声卡布局：
  - card0 NVidia HDA（HDMI 音频，仅 playback）
  - card1 Generic HDA（HDMI 音频，仅 playback）
  - card2 Realtek ALC274（playback + capture，麦克风所在；
    ALSA 名 alsa_input.pci-0000_05_00.6.analog-stereo，48kHz 立体声）
- /etc/alsa/conf.d/ 缺少 99-pipewire-default.conf 等符号链接：
  无 ~/.asoundrc 时 ALSA default 解析到 card0（无 capture）→
  dsnoop 报 "unable to open slave" → cpal 报 DeviceNotAvailable
- 6ed10c3 已修复启动失败：audio.rs fallback 枚举 input_devices()，
  物理设备（hw: / plughw:）优先于虚拟设备
- 冒烟验证（WAYLAND_DISPLAY=wayland-1）：
  - HOME=/tmp（无 .asoundrc）：default 失败 → 打印"回退到枚举输入设备…"
    → fallback 成功打开物理设备，无"音频采集启动失败"
  - HOME=/me/fakehome（有 .asoundrc，default→pipewire）：default 直接成功，0 输出

## 5. 工具故障注意事项（重要！）

- impl-audio 子 agent 报告：write / apply_patch 工具"返回成功但实际不落盘"
  （mtime 不变、git status 无变化），最终改用 bash heredoc 写入并逐次验证
  （wc -l / grep / mtime）才生效
- lead 会话也出现过：bash 输出被截断或乱序、read/grep 结果偶发不显示、
  git 提交命令输出与实际操作不一致（提交实际成功但显示"无文件要提交"）
- 建议后续 agent：
  1. 每次文件写入后立即用 wc -l / grep / git status 验证落盘
  2. git 提交后核对 git log 确认提交存在，再决定下一步
  3. 输出异常时重跑验证命令确认，不要盲目相信单次输出

## 6. 验收标准（AGENTS.md 第 6 节，全部满足才算完成）

1. cargo build 无 error
2. cargo test 全部通过
3. cargo clippy 无 error（warning 尽量清零）
4. cargo tree | grep -iE "x11|xcb" 无 X11 后端 crate（FR-8）
5. 代码符合 AGENTS.md 与 DESIGN.md 接口约定

## 7. 提交规范

- git commit 身份用 -c 覆盖：user.name=qwen4-35b-a3b. / user.email=basalt@dsh.meow
- 示例：git -c user.name=qwen4-35b-a3b. -c user.email=basalt@dsh.meow commit -m "..."
- 不要提交 target/ 与根目录 pitch-meter（均已在 .gitignore）