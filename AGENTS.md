# AGENTS.md — 项目组织与协作规范

> 本文档由 lead agent 维护。描述项目组织结构、模块职责、编码规范与子 agent 工作规则。
> 完整需求与算法细节见 [DESIGN.md](./DESIGN.md)。

## 1. 项目概述

音高采集与显示调音器（pitch-meter）：Rust + iced + cpal + rustfft，仅 Wayland。
读取麦克风 → FFT 峰值检测 → 音名/音分/Hz/dB 显示 + 衰减保持逻辑。

## 2. 目录结构

```
/me/recorder/
├── DESIGN.md          # 需求与架构设计（lead 维护，实现 agent 只读）
├── AGENTS.md          # 本文件：组织结构与工作规范（lead 维护）
├── .gitignore         # 已忽略 target/ 与 Cargo.lock
├── Cargo.toml         # 依赖与 feature 配置
├── src/
│   ├── main.rs        # 入口：初始化共享状态，启动 iced 应用
│   ├── audio.rs       # 麦克风采集（cpal）→ 写入共享缓冲
│   ├── dsp.rs         # FFT / 峰值 / 音名 / cents / 衰减保持（纯函数为主）
│   ├── app.rs         # iced Application：Message / update / view / subscription
│   └── ui/
│       └── meter.rs   # 音分计自定义 widget（canvas 或 Shape）
└── tests/
    └── dsp_tests.rs   # DSP 单元测试
```

## 3. 模块职责与接口约定

接口签名以 DESIGN.md 第 5.4 节为准。要点：

### audio.rs
- 职责：用 cpal 打开默认输入设备，启动采集流，把 f32 采样写入共享缓冲
- 不做任何分析计算
- 错误类型：定义 `AudioError`（无设备 / 打开流失败等），用 `thiserror` 或枚举表达
- 共享缓冲建议：`Arc<Mutex<Vec<f32>>>`（环形或截断保留最近 N 样本）

### dsp.rs（纯函数，必须可单元测试）
- `pub fn analyze_frame(samples: &[f32], cfg: &DspConfig) -> Option<AnalysisResult>`
  - 样本不足一帧时返回 `None`
- `pub fn note_from_freq(freq: f32, ref_freq: f32) -> (&'static str, u8, f32)`（音名、八度、cents）
- `pub struct HoldState { last_shown_freq, last_shown_db }`
- `pub fn apply_hold(state: &mut HoldState, current: &AnalysisResult, dt: f32, decay_rate: f32) -> f32`
  - 返回本帧应显示的频率，并按 DESIGN.md 6.4 更新 state
- Hann 窗、FFT、抛物线插值均为内部函数，但峰值检测与音名计算需可测

### app.rs
- 实现 `iced::Application`
- `Message`：`AnalysisUpdate(AnalysisResult)`、`ShownFreq(f32)`、`RefFreqChanged(String)`、`DecayRateChanged(String)`、`TogglePause`、`PresetChanged(...)` 等
- subscription：定时（~100ms）从共享缓冲拉帧 → `analyze_frame` → `apply_hold` → 发 `Message`
- view：按 DESIGN.md 第 4 节布局组织 widget

### ui/meter.rs
- 自定义 widget 绘制音分计：-50/0/+50 刻度标签 + 绿黄红渐变条 + 指针
- 输入：cents（-50..+50）
- 可用 iced canvas（需启用 `canvas` feature）或 Shape/rectangle 组合

## 4. 构建 / 测试 / lint 命令

```bash
cargo build                    # 编译（首次较慢，iced+wgpu 依赖多）
cargo test                     # 运行单元测试
cargo clippy                   # lint，尽量无 warning
cargo doc --no-deps --open     # 生成本 crate 文档
cargo run                      # 运行 GUI（需 Wayland + 麦克风）
cargo tree | grep -iE "x11|xcb"  # 验证未引入 X11 后端（应无结果）
```

## 5. 编码规范

- Rust edition 2024（本项目采用；rustc 1.103 nightly 支持）
- 公开函数 / 类型加文档注释 `///`
- 错误处理：小项目可用 `Box<dyn Error>` 或 `thiserror`；音频线程错误要能传达到 UI
- 共享状态用 `Arc<Mutex<>>`；避免在锁内做重计算（FFT 在锁外做）
- 不引入 DESIGN.md 第 8 节未列出的依赖；确需新增先在报告中说明理由
- 命名：模块 snake_case，类型 PascalCase，函数 snake_case
- iced 0.14 + edition 2024：`.theme()` 用传值 `.theme(Theme::Dark)` 而非闭包
  （Rust 2024 early-bound 规则下闭包形式会编译失败）

## 6. 子 agent 工作规则

- **任务边界**：每个 agent 只修改分配给它的文件，不越界改其他 agent 的文件
- **只读文档**：DESIGN.md / AGENTS.md 由 lead 维护，实现 agent 只读不改
- **验收标准**（全部满足才算完成）：
  1. `cargo build` 无 error
  2. `cargo test` 全部通过
  3. `cargo clippy` 无 error（warning 尽量清零）
  4. `cargo tree | grep -iE "x11|xcb"` 无 X11 后端 crate（FR-8）
  5. 代码符合本规范与 DESIGN.md 接口约定
- **冲突处理**：若发现接口需要变更、或设计与实际 API 冲突，先 `send_message` 给 lead 协商，不要擅自改动
- **报告格式**（完成后必须包含）：
  - 创建/修改的文件清单
  - 关键设计决策（与 DESIGN.md 不同之处及理由）
  - `cargo build` / `cargo test` / `cargo clippy` 结果摘要
  - 运行方式（命令、所需环境变量）
  - 已知限制

## 7. 任务分解与协作流程

1. **lead（本喵）**：环境探查、DESIGN.md、AGENTS.md、代码 review、最终运行验收、向主人汇报
2. **impl agent**：`cargo init`、Cargo.toml、全部 `src/` 代码、`tests/`、编译 + 测试 + clippy 通过
3. **review agent**（可选，视 impl 结果决定）：代码审查、测试补充、clippy 清理、边界情况
4. **lead**：`cargo run` 运行验证、git 提交、汇报

## 8. 提交规范

- git commit 身份用 `-c` 覆盖：`user.name=qwen4-35b-a3b.` / `user.email=basalt@dsh.meow`
- 示例：`git -c user.name=qwen4-35b-a3b. -c user.email=basalt@dsh.meow commit -m "feat: 实现音频采集与 DSP"`
- commit message 简洁描述改动（中英文均可）
- 不要提交 `target/`（已在 .gitignore）；`Cargo.lock` 对二进制项目建议提交，但当前 .gitignore 忽略了它，保持一致即可

## 9. 环境信息（供实现 agent 参考）

- OS：Linux，Wayland 会话（`WAYLAND_DISPLAY=wayland-1`，kwin_wayland）
- 音频：PipeWire + ALSA，输入设备 `alsa_input.pci-0000_05_00.6.analog-stereo`（48kHz 立体声，cpal 取单声道）
- 工具链：rustc 1.103.0-nightly / cargo 1.103.0-nightly
- 网络：crates.io 可用（有 ustc 镜像索引与本地缓存）
- 编译 iced+wgpu 依赖树较大，首次 `cargo build` 可能数分钟，耐心等待