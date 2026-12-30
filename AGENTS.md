# AGENTS.md — 麦克风调音器仓库协作说明

## 项目一句话

Rust + Tauri v2 麦克风调音器：读麦克风 → FFT 能量累积 → 显示能量最高频率、音名、
cents 偏移与累积峰值 dB。**只支持 Wayland**。需求与全部 API 契约见 `DESIGN.md`，
动手前先读它；契约（函数签名、事件名、参数范围）以 `DESIGN.md` 为准，不得擅改。

## 环境事实（已实测，不要重新摸索）

- Arch Linux，Wayland 会话（`WAYLAND_DISPLAY=wayland-1`），PipeWire 1.6.12，
  麦克风源 `alsa_input.pci-0000_05_00.6.analog-stereo`。
- Rust nightly 1.103、Node 26、pnpm 11、gcc/cc、pkg-config 俱全。
- **没有 sudo**：系统库只能用已装的。`webkit2gtk-4.1` 已装，`webkit2gtk-6.0` 未装，
  故 Tauri / wry 必须锁 4.1 feature（feature 名用 `cargo doc` 查实）。
- `alsa`、`libpulse`、`libpipewire-0.3`、`gtk+-3.0`、`gdk-wayland-3.0` 开发文件俱全。

## 组织结构与文件所有权

| 目录 / 文件 | 负责人 | 说明 |
|---|---|---|
| `DESIGN.md`、`AGENTS.md` | lead（根 agent） | 架构与协作约定，子 agent 只读 |
| `Cargo.toml`（workspace 根） | scaffold | 成员声明：`crates/tuner-core`、`src-tauri` |
| `src-tauri/Cargo.toml`、`build.rs`、`tauri.conf.json` | scaffold | 依赖与窗口配置；webkit2gtk-4.1 feature 在此锁死 |
| `src-tauri/src/main.rs`、`src/lib.rs` 骨架 | scaffold | `run()` 骨架、Wayland 检查、空 `AppState`；backend 接管时可改 |
| `src-tauri/src/audio.rs`、`commands.rs` | backend | cpal 线程、命令实现；`lib.rs` 的命令注册由 backend 补全 |
| `crates/tuner-core/` | core | 纯逻辑库 + 单测；不依赖 Tauri / cpal |
| `frontend/package.json`、`vite.config.ts`、`tsconfig.json` | scaffold | Vite 工程骨架，`@tauri-apps/api` 依赖在此 |
| `frontend/index.html`、`src/main.ts`、`src/style.css` | frontend | UI 实现；只调 `@tauri-apps/api` |

**并行规则**：四个子 agent（scaffold / core / backend / frontend）可同时开工，
各写各的目录。backend 与 frontend 写代码时按 `DESIGN.md` 契约写，
不等待对方的实际文件；集成问题由 lead 在最后统一验证与修复。

## 依赖规则（强制）

- 陌生 crate **一律 `cargo add`** 加入依赖，禁止手写版本号猜测。
- API 不确定时用 `cargo doc --package <crate>`（或 `cargo doc -p`）生成文档后查，
  尤其是：`tauri` / `wry` 的 webkit2gtk-4.1 feature 名、`cpal` 的 Stream / 格式 API、
  `rustfft` 的规划器 API。
- 前端依赖用 `pnpm add`，`@tauri-apps/api` 版本与 Tauri 主版本对齐。

## 代码规范

- `cargo fmt` 格式化，`cargo clippy -- -D warnings` 必须干净。
- `tuner-core` 的 `process` 等热路径不 panic、不分配（除首帧初始化外）；
  防御性分支按 `DESIGN.md` §4 处理。
- 音频回调内不做阻塞操作（只往有界 channel 推 chunk，满则丢弃）。
- 注释与文档用中文；标识符、命令名、事件名、crate 名保留英文。

## 验证（各自负责自己的部分，lead 做集成验证）

- core：`cargo test -p tuner-core`（覆盖 `DESIGN.md` §9 列出的用例）。
- backend：`cargo check -p tuner`、`cargo clippy -p tuner -- -D warnings`。
- frontend：`pnpm build`（含 `tsc` 类型检查）。
- 集成：`cargo test --workspace`、`cargo clippy --workspace -- -D warnings`、
  Wayland 会话下 `cargo run --release -p tuner` smoke test。

## 提交

所有改动在轮次结束前由 lead 用 git 提交，提交信息写清各模块做了什么。
