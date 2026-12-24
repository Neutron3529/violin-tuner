# AGENTS.md — 组织结构与协作规则

本文件规定本项目的人类（主人）与 agent 团队如何分工。需求与接口以 `DESIGN.md` 为准；两者冲突时以 DESIGN.md 为准，并由 lead 同步修订另一份。

## 1. 角色

| 角色 | agent 名 | 职责 | 产出 |
|------|----------|------|------|
| 架构负责 | `lead` | 需求、架构设计、接口契约、文档（DESIGN.md / AGENTS.md / README.md）、审阅、集成、最终提交 | 文档 + 集成结果 |
| 调研 | `research` | 查证陌生 crate（iced 0.14、cpal 0.18、rustfft、SPSC 队列、clap）的实际 API 与 feature，产出带最小示例的调研笔记；用 `cargo doc` 或 docs.rs 核对，禁止凭记忆编造 API | `docs/research.md` |
| 核心实现 | `core` | 实现 `crates/tuner-core` 全部代码与单元测试；建 workspace 根 Cargo.toml（依赖由 research 结论锁定或先用候选版本）；`cargo test -p tuner-core` 必须全绿 | `crates/tuner-core/**`、根 `Cargo.toml` |
| 界面实现 | `ui` | 实现 `crates/tuner-app`（iced 仅 Wayland）、CLI、bridge、canvas 自绘 UI、`main.rs`；`cargo build -p tuner-app` 必须成功，不得启用 x11 | `crates/tuner-app/**`、README.md（如需，与 lead 协调） |
| 质量验证 | `qa` | 独立验证：`cargo build`（debug/release）、`cargo test --workspace`、`cargo clippy -- -D warnings`、`cargo doc`、依赖树 x11 检查、headless/真实运行冒烟；发现问题回报 lead 并由对应实现 agent 修复（qa 不直接大改业务代码） | `docs/qa-report.md` |
| 增量功能 | `feature`（按需派生） | 应用 lead 指定的一组跨 crate 文件（如 tuner-core 的 pipeline.rs + tuner-app 的 bridge.rs/app.rs/widgets/mod.rs），按 DESIGN.md 新增需求实现并测试；并发名额受限时允许单 agent 跨边界写入，由 lead 审阅 | 见 lead 派发说明 |

代码相关的文件（Cargo.toml、*.rs、依赖、构建脚本）**只由子 agent 写**；lead 只写/改 `DESIGN.md`、`AGENTS.md`、`README.md`、`docs/research.md` 的审阅意见以及做集成判断/最终 git 提交。（research/qa 也写 `docs/` 下的笔记与报告。）

## 2. 所有权与写入边界

| 路径 | 写入者 |
|------|--------|
| `DESIGN.md`, `AGENTS.md`, `README.md` | lead（README 若由 ui 起草，需 lead 审阅后合并） |
| `docs/research.md` | research |
| `docs/qa-report.md` | qa |
| `Cargo.toml`（根）, `Cargo.lock`（gitignore 忽略, 不提交） | core（ui 若需追加依赖，只改 `crates/tuner-app/Cargo.toml`，不要动根文件） |
| `crates/tuner-core/**` | core |
| `crates/tuner-app/**` | ui |

- 增量功能（界面内切换音源、实时 A4 基准等）由 lead 派发 `feature` agent：其写入范围以派发说明为准，可同时包含 `crates/tuner-core/src/pipeline.rs` 与 `crates/tuner-app/src/{bridge,app,widgets/mod}.rs` 等指定文件；并发名额受限时允许单 agent 跨边界写入，lead 负责审阅集成。其余所有权规则不变。
- 子 agent **不要**执行 `git commit` / `git checkout` / 改历史；提交由 lead 统一做。工作区 `target/` 与 `**/Cargo.lock` 已在 `.gitignore`，不要提交。
- 不删除/覆盖不属于自己边界的文件；发现他人文件有缺陷 → 回报 lead（附文件、行号、现象），不要越界直接改。
- 不要修改仓库或全局 git 配置。

## 3. 接口契约（核心）

以 DESIGN.md §5、§6 的 Rust 签名为准（模块名、结构体字段、函数名、数值公式）。要求：

- 数值单位与量纲必须严格按 DESIGN.md：`power` 全链路统一用 FFT 峰值主 bin 的归一化功率（振幅²），`dbfs = 10 log10(power)`；hold 比较的是线性功率。
- `TunerConfig::default()` 值见 DESIGN.md §6。
- `core` 实现完成后由 lead 审阅签名是否与契约一致；不一致则改 DESIGN.md 或让 core 修。
- `ui` 不得复制/重写核心算法（pitch/cents、hold、FFT 峰值等），必须用 `tuner_core` 的公开 API；UI 层只做格式化、颜色、绘制。

## 4. 工作流程

1. **lead** 先写 DESIGN.md、AGENTS.md（已做）。
2. **并行派发**：core 与 research 同时开始（research 先查依赖，core 可先用候选版本开始写纯逻辑；若 research 发现候选 API 不适用，core 按通知调整）。
3. core 完成后 → lead 审阅 → 派 ui（ui 依赖 research 的 iced/canvas API 结论与 core 的签名）。
4. ui 完成后 → 派 qa 做独立验证。
5. qa 报告的缺陷由 lead 派回对应 agent 修复；直至验收项（DESIGN.md §8）满足。
6. lead 写 README.md（或审阅 ui 起草的），执行最终 `git commit`（身份按系统规则、本机默认 `deepseek-v4.1-flash-1214.low <basalt@dsh.meow>`，用 `-c` 一次性覆盖）。

## 5. 验收关卡（每个 agent 自测 + qa 复核）

- 编译：`cargo build --workspace` 与 `cargo build --release --workspace` 成功。
- 测试：`cargo test --workspace` 全绿。
- 静态：`cargo clippy --workspace --all-targets -- -D warnings` 无警告。
- 文档：`cargo doc --workspace --no-deps` 无 warning；新 crate API 必须用 `cargo doc`（本地源码）或 docs.rs 核对，不猜 API。
- 依赖：`cargo tree` 中不出现 x11 后端（`iced_winit` 的 wayland-only 特性、不启用 `x11` / `x11-dl` / `xkbcommon-x11` 等）。若 iced 0.14 的 wayland 特性客观上不得不拉入 x11 依赖，research 必须如实报告，由 lead 调整 DESIGN.md 的方案（例如替换 winit 后端或接受依赖但关闭开启；不得假装成功）。
- 运行冒烟：若环境允许（Wayland session + GPU + 音频源），启动 GUI 确认运行且收到样本；若无 GPU/显示，记录并执行 headless 等价测试。不破坏用户的 PipeWire 设置（加载的 null-sink 模块用完必须卸载）。
- 安全：音频实时回调里不分配、不阻塞、不打印（仅 push）；任何解析/CLI 非法值都有清晰错误而非 panic。

## 6. 沟通与回报格式

- 每个 agent 最终回报给 lead：改动文件清单（相对路径 + 行号）、执行的命令与退出码摘要、未完成/风险、与契约的偏差。
- 发现设计缺陷/API 与预期不一致时：写清事实证据（命令输出、docs.rs/cargo doc 位置 + 版本），提出最小调整建议，由 lead 改 DESIGN.md 后再实现。
- 语言：面向 lead 的汇报用中文；代码、注释可英文/中文皆可，但标识符与日志需稳定可复制。
- 不做超出需求的「顺手重构」；遵守 DESIGN.md 的非目标。
