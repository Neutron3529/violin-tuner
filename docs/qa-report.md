# QA 验收报告 — recorder / 实时调音器

- 日期：2026-12-24
- 工作目录：`/me/recorder`
- 环境：Linux；`WAYLAND_DISPLAY=wayland-1`、`XDG_RUNTIME_DIR=/run/user/1000`、`DISPLAY=:0`（存在 Xwayland，但程序不得启用 x11 后端）；合成器 `kwin_wayland`；GPU：NVIDIA + Mesa（`/dev/nvidia0`、`/dev/dri/renderD129`）；PulseAudio/PipeWire 默认输入源 `alsa_input.pci-0000_05_00.6.analog-stereo`；`cargo` nightly 1.103。
- 范围：独立验证实现是否满足 DESIGN.md 与 AGENTS.md；qa 只写本文件，未改源码 / Cargo.toml / DESIGN.md / README.md，未执行 git commit。
- 实测说明：本次验证全部由 qa 在当前工作区重新执行，命令与退出码如下。所有命令均在 `/me/recorder` 下运行。

## 1. 构建

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `cargo build --workspace` | 0 | `Finished dev profile ... in 1.59s`；编译 `tuner-app v0.1.0`、`tuner-core v0.1.0` |
| `cargo build --release --workspace` | 0 | `Finished release profile [optimized] target(s) in 50.15s` |

构建产物：`target/release/recorder-tuner` 存在并可执行。

## 2. 测试

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `cargo test --workspace` | 0 | tuner-app：`18 passed; 0 failed; 0 ignored`；tuner-core：`53 passed; 0 failed; 1 ignored`（`audio::tests::live_capture_smoke`）；doc-tests 0。合计 71 passed / 0 failed / 1 ignored。 |
| `cargo test -p tuner-core --lib audio::tests::live_capture_smoke -- --ignored --nocapture` | 0 | `1 passed`，耗时 0.17s，真实输入设备打开成功（stderr 有 ALSA `/dev/dsp` 噪声，无 panic）。 |

说明：`cargo test --workspace` 的 stderr 中有系统库噪声 `snd_pcm_jack_open: WARNING ...` 与 `ALSA lib pcm_oss.c:404 ... Cannot open device /dev/dsp`，不影响测试结果。

## 3. 静态检查与文档

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 | 无 warning；`Finished dev profile ... in 0.36s` |
| `cargo fmt --all -- --check` | 0 | 无输出（格式一致） |
| `cargo doc --workspace --no-deps` | 0 | `Documenting tuner-core v0.1.0`，`Generated /me/recorder/target/doc/recorder_tuner/index.html and 1 other file`；stderr 无 warning。 |

备注：本次 `cargo doc` 只重建了 `tuner-core` 文档（`tuner-app` 命中缓存）；日志中未出现 rustdoc warning。

## 4. 依赖树与 x11 后端检查

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `cargo tree -p tuner-app -i x11` | 101 | `error: package ID specification 'x11' did not match any packages`（依赖树无 x11） |
| `cargo tree -p tuner-app -i x11-dl` | 101 | `error: package ID specification 'x11-dl' did not match any packages` |
| `cargo tree -p tuner-app -i xkbcommon-x11` | 101 | `error: package ID specification 'xkbcommon-x11' did not match any packages`（提示相似名 `xkbcommon-dl`，非 x11 包） |
| `cargo tree -p tuner-app -e features` | 0 | 输出 1588 行；`grep -in 'x11'` 无匹配（grep 退出码 1） |
| `cargo tree -p tuner-app -e features -i iced_winit` | 0 | 仅见 `iced feature "wayland"` → `iced_winit feature "wayland"`；无 x11 feature |

结论：`crates/tuner-app/Cargo.toml` 的 iced 依赖为 `default-features = false`，features 为 `wayland`、`canvas`、`wgpu`、`tiny-skia`、`crisp`、`thread-pool`、`fira-sans`；依赖树中无 `x11` / `x11-dl` / `xkbcommon-x11`，x11 后端未启用。exit 101 仅为 cargo tree 找不到对应包，不是构建/依赖错误。

## 5. CLI 冒烟

依据：`./target/release/recorder-tuner`。

| 命令 | 退出码 | 输出摘要 |
|---|---|---|
| `./target/release/recorder-tuner --version` | 0 | `recorder-tuner 0.1.0` |
| `./target/release/recorder-tuner --help` | 0 | 打印 Usage 与 `-r/--reference`、`-d/--decay`、`--device`、`--fft-size`、`--hop-size`、`--min-freq`、`--max-freq`、`--silence-db`、`--list-devices`、`-h/--help`、`-V/--version` |
| `./target/release/recorder-tuner --list-devices` | 0 | 打印 `Available audio input devices:` 及设备列表（含 `Discard all samples ...`、`PipeWire Sound Server`、`PulseAudio Sound Server`、`HD-Audio Generic, ALC274 Analog` 等）；stderr 有 ALSA `/dev/dsp` 系统噪声；**没有任何设备带 `(default)` 标记** |
| `./target/release/recorder-tuner --fft-size 100` | 2 | `error: invalid configuration: fft_size: must be a power of two in [4096, 65536], got 100`；无 panic |
| `./target/release/recorder-tuner --silence-db -200` | 2 | `error: invalid configuration: silence_dbfs: must be a finite value in [-120, -30], got -200`；无 panic |
| `./target/release/recorder-tuner --reference 999` | 2 | `error: invalid configuration: a4_hz: must be a finite value in [400, 480], got 999`；无 panic |
| `./target/release/recorder-tuner --decay -1` | 2 | `error: unexpected argument '-1' found` + Usage；无 panic（非范围校验错误，见缺陷 D-3） |

正常值启动 GUI 均由 `timeout` 控制，见第 6 节。

## 6. Wayland GUI 冒烟

| 命令（在 `/me/recorder`） | 退出码 | 摘要 |
|---|---|---|
| `timeout 12s ./target/release/recorder-tuner` | 124 | stdout/stderr 均空；事件循环存活，无 panic、无 Wayland 错误；结束后 `pgrep -x recorder-tuner` 无残留 |
| `timeout 6s ./target/release/recorder-tuner` | 124 | 同上，对照通过 |
| `timeout 8s ./target/release/recorder-tuner --reference 442` | 124 | 同上，正常参数启动存活 |
| `timeout 8s ./target/release/recorder-tuner --device alsa_input.pci-0000_05_00.6.analog-stereo --reference 442` | 124 | 界面存活，但见下方线程检查：**音频采集未打开**（App 仍开窗，红色错误文字显示在 canvas，未打印到 stderr） |
| `timeout 8s ./target/release/recorder-tuner --device "HD-Audio Generic, ALC274 Analog"` | 124 | 音频线程存在（`tuner-audio`、`tuner-pipeline`、`cpal_alsa_in`），采集成功 |

实际运行证据（进程运行 3s 后检查 `/proc/<pid>`，随后 kill 并确认无残留）：

- 默认设备运行：
  - 线程：`tuner-audio`、`tuner-pipeline`、`cpal_alsa_in`、`alsa-pipewire`、`module-rt`、`data-loop.0`、`smithay-clipboa`、35 个 `recorder-tuner` 线程；说明 cpal ALSA→PipeWire 输入流与 pipeline 线程已启动。
  - fd：PipeWire memfd (`pipewire-memfd`)、若干 socket；说明音频输入流在运行。
  - GPU：映射 `/usr/lib/libvulkan.so.1.4.370`、`libEGL_nvidia.so.620.85.02`、`libEGL_mesa.so.0.0.0`、`libwayland-egl.so.1.26.0`、`libgallium-26.3.2-arch1.2.so`；打开 `/dev/nvidia0`、`/dev/nvidiactl`、`/dev/dri/renderD129`；进程内出现 NVIDIA 驱动线程 `[vkcf] Analysis`、`[vkps] Update`、`[vkrt] Analysis`。
  - 判断：渲染器为 iced 的 `wgpu` 后端；wgpu 加载了 Vulkan 与 EGL 动态库并使用 NVIDIA 设备（`libvulkan.so.1` + `/dev/nvidia0` + `[vk*]` 线程），Wayland surface 通过 EGL/Wayland 呈现；未观察到回退到纯 CPU tiny-skia 的证据（但运行时无日志，无法打印 wgpu adapter/backend 名称）。
- `WAYLAND_DEBUG=client ./target/release/recorder-tuner --reference 442`：日志 3660 行全部为协议交互；`xdg_toplevel#30.set_title("Recorder Tuner")` 出现 1 次；`wl_surface#28.commit()` 与 `.attach()` 多次（含 420x560 逻辑尺寸窗口的持续提交）；`xdg_toplevel` 121 行、`xdg_wm_base` 39 行；`fatal/error` 无匹配。说明 Wayland 窗口已创建并持续提交帧。
- 进程清理：所有实验进程均已退出（`pgrep -x recorder-tuner` 输出 none）；未修改 PipeWire/PulseAudio 配置，未加载/卸载任何 module，未做 null-sink 实验。
- 未取得 UI 窗口像素截图：桌面当前有其他全屏应用占屏，`spectacle -b -n -m -o /tmp/qa/shot.png`（exit 0）拍到的是其他程序窗口，不含调音器；因此 UI 视觉验收以代码走读 + 协议日志为准，未使用 UI 截图作为证据。

## 7. 需求审阅（代码走读，未改源码）

### 7.1 A4 基准与音名 / cents

- `crates/tuner-core/src/pitch.rs:102-130`：`midi = 69 + 12*log2(f/a4_hz)`、`nearest = midi.round()`、`cents = (midi - nearest)*100` 钳到 `[-50, 50]`、`octave = m.div_euclid(12) - 1`、`name = note.symbol()+octave`，与 DESIGN §5.3 一致。
- `--reference` 写入 `TunerConfig.a4_hz`（`crates/tuner-app/src/main.rs:58-70`），范围 `[400, 480]` 由 `config.rs:93-103` 校验；`pitch::analyze` 使用该基准（`pipeline.rs:184-186`）。
- 测试覆盖：440→A4/0、220→A3、880→A5、442（A4=440）≈+7.85 cents、261.63→C4、A4=442 时 442→A4/0（`pitch.rs:140-208`），全部绿。

### 7.2 显示与 §5.5 / §7.3

- `pipeline.rs:150-196`：每 hop 产出 `DisplayState`；`current_freq_hz/current_dbfs` 来自本帧原始最高峰（经 `silence_dbfs` 门限过滤），无论是否刷新都报告；无有效信号时 `current_freq_hz=None`、`current_dbfs=-120.0`；`held_freq_hz`/`held_dbfs` 来自 `HoldState`，`pitch` 由 `pitch::analyze(held_freq_hz, a4_hz)` 得到。符合 §5.5。
- 刻度条：`widgets/meter.rs:75-158` 在 x=70..350、y=110..156 绘制 40 根竖条；颜色映射 `-50→#6EE86E`、`-25→#B9E84D`、`0→#FFE066`、`+25→#FF9E4A`、`+50→#FF5B4D`；标签 `-50`/`0`/`+50` 白色 12px；游标宽 3、高 50，|cents|≤5 时 `#EAF6FF`，含上下三角；无 held 音高时隐藏游标。符合 §7.3。
- 七段数字：`widgets/seven_seg.rs:47-227` 三格 glyph（符号/十位/个位），`+7`→[Plus, Blank, 7]、`-12`→[Minus,1,2]、`0`→[Blank,Blank,0]；段色 `|cents|≤5` → `#C9FFD2`、≤15 → `#DFF1FF`、>15 → `#FFD9A6`；无信号三格全暗。符合 §7.3。布局 `GLYPH_X=[129,187,245]`、宽 46/高 88/间距 12，居中于 210。
- 音名 / Hz / dB：`widgets/mod.rs:152-201` 音名 `A4`/`C#4` 蓝色 24px 居中 (210,275)；Hz 左对齐 (70,315) 用 `held_freq_hz`（格式 `440.3 Hz`）；dB 右对齐 (350,315) 用 `current_dbfs`（本帧原始最高峰，`--.- dB` 无有效峰时）。符合 §7.3。
- 状态行：`widgets/mod.rs:204-271` `A4=440 Hz | hold -21.4 dB | 10 dB/s`、`LIVE`/`HOLD`/`Waiting for sound...`、错误红字 `#FF5B4D`、底部 `recorder - tuner`。符合同意（用 ASCII `|` 分隔以遵守仅 ASCII 要求）。
- 配色/尺寸常量在 `theme.rs:11-44`，窗口 420×560 在 `main.rs:99-104`；标题 `Recorder Tuner`（协议日志实测 `set_title("Recorder Tuner")`）。符合 §7.1/§7.3。

### 7.3 hold 逻辑（§5.4）

- `hold.rs:70-146`：
  - `k = 10^(-decay_db_per_sec * dt / 10)`（`decay_factor`，行 59-61）；
  - 旧 `held.power * k` 衰减，与当前峰线性功率严格比较 `cur.power > dec.power` 才刷新；相等保持旧频率；
  - 当前峰若 `power < floor_power` 经 `filter` 视为无有效峰（行 94-95，`>= floor` 有效，等价于 `< floor` 无效）；
  - 无当前峰时仅衰减，衰减后 `< floor_power` 清空 `held`；held 非有限则清空；
  - `dt_secs = hop / sample_rate`（`pipeline.rs:72`），`decay=0` 时 `k=1`；`held_dbfs` 钳 `[-120,+6]`（`dsp::power_to_dbfs`）。
  - 状态只保留 `HeldPeak { freq_hz, power }`，无记忆。符合 §5.4。
- 测试覆盖强→弱保持、相等保持、更强刷新、长时间静音清空、dt 可乘性、decay=0（`hold.rs:170-285`），全部绿。

### 7.4 UI 元素与 ASCII

- UI 元素齐全：背景/外壳/内面板（`widgets/mod.rs:120-149`）、40 段刻度 + 游标、七段大数字、音名、Hz、本帧原始峰 dB、保持 dB/衰减/A4 状态行、LIVE/HOLD/Waiting、错误红字、底部标题。均已实现。
- canvas 文本仅 ASCII：在 tuner-app 各源码的字符串字面量中检查未见非 ASCII；`fmt.rs` 的 `+`/`-`/空格、`--`、`---.- Hz`、`--.- dB`、`LIVE`、`HOLD`、`Waiting for sound...`、`recorder - tuner` 均为 ASCII。grep 非 ASCII 字面量结果为空。
- x11 后端：无（见第 4 节）；运行在 Wayland 合成器上，未打开 X11/XWayland 显示（依赖树也无 x11 crate）。

### 7.5 其他契约核对

- `config.rs` 默认值与范围符合 §6；`dsp.rs` Hann 窗 `0.5*(1-cos(2πi/(N-1)))`、`P[k]=|X[k]|²/(S1/2)²`、单边谱、bin 搜索范围、对数抛物线插值 `δ∈[-0.5,0.5]`、`dbfs=10log10(max(P,1e-12))` 钳 `[-120,+6]`，符合 §5.2；`silence_dbfs()` 返回 -120。
- `audio.rs`：回调仅下混 + `try_send`，满则丢弃并计数，无分配/打印/阻塞（`audio.rs:520-551`）；`CaptureHandle` 持有 worker 线程，Drop/stop join；`CaptureReader::drain_into` 非阻塞；`live_capture_smoke` 实测通过。
- bridge：有界 channel → pipeline 线程 → `Slot` latest-wins（Condvar）→ `Subscription` stream；`CaptureHandle` 由 pipeline 线程持有并最终 `stop`。符合 §7.4。
- docs 检查：`docs/` 目录为空，**缺少 DESIGN §3.1 / AGENTS 期望的 `docs/research.md`**（研究 agent 产物）；`README.md` 存在（lead 所有）。

## 8. 缺陷清单

### 严重

无。构建、测试、clippy、fmt、doc、x11 依赖隔离、Wayland 运行全部通过；未发现会影响正确性或崩溃的缺陷。

### 一般

- **D-1 `DeviceInfo.is_default` 恒为 false；`--list-devices` 永不显示 `(default)`**
  - 位置：`crates/tuner-core/src/audio.rs:149-167`（默认名比对 `default_name.as_deref() == Some(name.as_str())`），输出位置 `crates/tuner-app/src/main.rs:72-96`。
  - 证据：
    - 实测 `./target/release/recorder-tuner --list-devices` exit 0，输出设备列表**没有任何 `(default)` 标记**。
    - cpal 0.18.2 源码（`/me/fakehome/.cargo/registry/src/.../cpal-0.18.2/src/host/alsa/mod.rs:141-146`）的 `default_device()` 把描述名设为 `"Default Audio Device"`；而 `input_devices()` 枚举的设备名是 ALSA PCM 描述（实测输出 `Discard all samples ...`、`PipeWire Sound Server`、`HD-Audio Generic, ALC274 Analog` 等），`Default Audio Device` 不在列表中，因此比对永远失败。
    - 按 README 示例尝试 `--device alsa_input.pci-0000_05_00.6.analog-stereo` 运行 3s 后检查 `/proc/<pid>/task/*/comm`：无 `tuner-audio` / `tuner-pipeline` / `cpal_alsa_in` 线程（采集初始化失败，`App::new` 捕获错误并在 canvas 红字显示，stderr 为空）；进程存活仅因 GUI 开窗。`--device "HD-Audio Generic, ALC274 Analog"` 则有音频线程，采集成功。
  - 影响：默认设备无法在列表/CLI 中识别；用户按系统默认源名（`pactl get-default-source`）或 README 示例指定设备会静默失败到 UI（stderr 不打印，CLI 仍开窗）。
  - 最小建议（由 lead 派 core 修，qa 未改）：在 `input_devices()` 中用 `device.id()` / 默认设备 PCM 识别默认，或把默认设备（描述名 `Default Audio Device`）单独合成条目并标 `is_default=true`，同时在 `resolve_input_device` 接受 `default` / `Default Audio Device` 名称；或至少让 `resolve_input_device` 在某名称恰好等于系统 PulseAudio/PipeWire 默认 source 名时能报清晰错误/提示。
- **D-2 README.md 的设备示例与实际输出不一致**
  - 位置：`README.md:68-74` 示例写 `alsa_input.pci-0000_05_00.6.analog-stereo (default)  48000 Hz`。
  - 证据：实测 `--list-devices` 输出中无此设备名且无 `(default)`；`--device alsa_input.pci-0000_05_00.6.analog-stereo` 实测采集未打开（见 D-1）。
  - 影响：用户照文档操作会得到 GUI 红字错误。建议 lead 更新 README 示例为实测可用的设备名（如 `HD-Audio Generic, ALC274 Analog`）与真实输出格式；若 D-1 修复，同步更新。
- **D-3 `--decay -1` 以 clap 的 `unexpected argument '-1'` 退出，而非配置范围错误**
  - 位置：`crates/tuner-app/src/main.rs:25-27`（decay 未设置 `allow_hyphen_values = true`；`silence_db` 在 50 行已设置）。
  - 证据：`./target/release/recorder-tuner --decay -1` → exit 2，`error: unexpected argument '-1' found` + Usage；非 `decay_db_per_sec ... got -1`。无 panic，仍满足「非零退出」的字面要求，但错误信息不解释合法范围。
  - 影响：同类 `--reference -1`、`--min-freq -1`、`--max-freq -1` 应也会如此（clap 行为推断，未逐一实测）。建议给这些 f64 参数加 `allow_hyphen_values = true`，使其落入 `TunerConfig::validate()` 的清晰范围错误；或在 help 中接受 `--decay=-1` 写法。严重性一般（低风险，错误仍清晰可读）。

### 备注

- **N-1 缺少 `docs/research.md`**：`docs/` 为空（`ls -la docs` 无文件）。DESIGN §3.1/§8 与 AGENTS 的角色表期望 research agent 产出该依赖调研笔记；本次验收无法核对 research 结论。建议 lead/research 补写或说明未产出的原因；不影响功能代码验收。
- **N-2 运行时无日志输出**：release 二进制在 GUI 运行期间 stdout/stderr 均为空，无 wgpu adapter/backend、无音频设备/采样率信息；渲染与采集证据只能从 `/proc/<pid>` 线程/映射/fd 与 `WAYLAND_DEBUG=client` 获得。DESIGN 未强制日志，但建议（可选）加入 `log`/`env_logger`（DESIGN §3.2 列为可选）便于排障，尤其 combine 设备名失败时 CLI 应能打印错误（当前 `--device` 失败仅在 UI 红字）。
- **N-3 `--list-devices` 输出含 ALSA 插件虚拟设备与重复项**：实测列出 `Discard all samples ...`、`Rate Converter Plugin ...`、`JACK Audio Connection Kit`、`PipeWire Sound Server`、`PulseAudio Sound Server`、多个重复的 `HD-Audio Generic, ALC274 Analog`（48000 Hz）。这是 cpal ALSA 枚举的结果，不是 liveness 失败；但用户可读性差且同名设备 `resolve_input_device` 只取第一个（`audio.rs:267-283`）。建议文档说明或过滤虚拟插件，属可选改进。
- **N-4 `docs/qa-report.md` 截图限制**：桌面有其他全屏应用，无法拍到本程序窗口；UI 代码走读与协议日志已覆盖元素/文本/颜色检查，未做像素级视觉验收。

## 9. 验收结论

- 构建（debug/release）、测试（71 passed / 1 ignored 且 ignored 项单独跑通）、clippy `-D warnings`、fmt、doc：全部 exit 0，通过。
- 依赖树无 x11/x11-dl/xkbcommon-x11，iced 仅启用 wayland；X11 后端未启用：通过。
- CLI：`--version`/`--help`/`--list-devices` exit 0；`--fft-size 100`、`--silence-db -200`、`--reference 999` exit 2 且错误清晰无 panic；`--decay -1` exit 2 但错误属于 clap 参数解析（D-3）。
- Wayland GUI：默认设备与 `--reference 442` 的 `timeout 12s/6s/8s` 均 124、无 panic/Wayland 错误、音频线程与 PipeWire fd 存在、wgpu 走 Vulkan/EGL + NVIDIA；`--device alsa_input.pci-...` 不能采集但窗口仍存活（D-1/D-2）。全部进程已清理，无残留。
- 需求审阅：A4 可配、音名/cents、刻度、七段、音名/hold Hz/本帧原始 dB、hold 逻辑、ASCII 文本、UI 元素与 Wayland-only 均符合 DESIGN；无严重缺陷。
- 未关闭项：D-1（core 修 `is_default`/默认设备识别）、D-2（lead 改 README 示例）、D-3（可选修 clap hyphen）、N-1（补 `docs/research.md`）、N-2/N-3（可选日志/设备枚举可读性）。建议 lead 派 core 修 D-1/D-3，自己处理 D-2/N-1 后进入最终提交。

## 10. 修复后复验（addendum）

- 复验日期：2026-12-24（fixer 修复 D-1/D-3/N-2，lead 更新 D-2 与补写 N-1 之后）。
- 前提：`target/release/recorder-tuner` 的 mtime 为 16:04:03，晚于 `crates/tuner-core/src/audio.rs`（16:02:41）与 `crates/tuner-app/src/main.rs`（16:02:08），release 产物包含最新源码；所有命令仍在 `/me/recorder` 下执行。本节只追加，未修改报告原文与任何源码/其他文件。

### 10.1 测试与静态检查

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `cargo test --workspace` | 0 | tuner-app `18 passed; 0 failed; 0 ignored`；tuner-core `59 passed; 0 failed; 1 ignored`；doc-tests 0（合计 77 passed / 1 ignored）；ALSA `/dev/dsp` 噪声照旧，不影响结果 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 | 无 warning |
| `cargo fmt --all -- --check` | 0 | 无输出 |

### 10.2 CLI 复验

| 命令 | 退出码 | 输出摘要 |
|---|---|---|
| `./target/release/recorder-tuner --list-devices` | 0 | 共 18 条设备；`Default Audio Device (default)  48000 Hz` 恰好 1 条（`grep -c '(default)'` = 1）；其余条目无 `(default)`；stderr 仅有 `/dev/dsp` 系统噪声 |
| `./target/release/recorder-tuner --decay -1` | 2 | `error: invalid configuration: decay_db_per_sec: must be a finite value in [0, 120], got -1` |
| `./target/release/recorder-tuner --reference -1` | 2 | `error: invalid configuration: a4_hz: must be a finite value in [400, 480], got -1` |
| `./target/release/recorder-tuner --min-freq -1` | 2 | `error: invalid configuration: min_freq_hz: must be finite and >= 20, got -1` |

### 10.3 设备运行复验

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `timeout 5s ./target/release/recorder-tuner --device default` | 124 | stdout/stderr 均空；无 `audio initialization failed`；采集与 bridge 启动成功、事件循环存活；结束后 `pgrep -x recorder-tuner` 无残留 |
| `timeout 5s ./target/release/recorder-tuner --device alsa_input.pci-0000_05_00.6.analog-stereo` | 124 | stderr 打印 `error: audio initialization failed: input device not found: alsa_input.pci-0000_05_00.6.analog-stereo (available input devices: ... Default Audio Device)`；GUI 仍开窗存活；无残留 |

### 10.4 文件与实现核对

- `docs/research.md` 存在，86 行，含依赖/API 调研结论（首行注明由 lead 汇总已核验结论，research agent 曾超时）。
- `README.md` 已更新：`--device` 说明加入 `default` / `Default Audio Device` 指向默认输入；`--list-devices` 示例改为实测格式 `Default Audio Device (default)  48000 Hz`，并提示列表含插件/重复条目。
- `DESIGN.md:317` 增加默认设备与错误打印说明（`Default Audio Device` 通常不在枚举结果中；`input_devices()` 保证有且仅有一个 `(default)`；打开失败同时打印 stderr）。
- `crates/tuner-core/src/audio.rs:179-218`：`input_devices()` 将默认设备并入列表并保证唯一 `is_default=true`；`audio.rs:326-333`：`resolve_input_device` 接受忽略大小写的 `default` 与默认设备名；实测 `--list-devices` 与代码一致。
- `crates/tuner-app/src/main.rs`：`reference`、`decay`、`min-freq`、`max-freq`、`silence-db` 均带 `allow_hyphen_values = true`，负值进入 `TunerConfig::validate()` 范围校验。
- `crates/tuner-app/src/app.rs:37`：音频初始化失败时 `eprintln!("error: audio initialization failed: {message}")`。

### 10.5 缺陷关闭情况

| 编号 | 状态 | 复验依据 |
|---|---|---|
| D-1 `is_default` 恒 false / 默认设备不可选 | 已关闭 | `--list-devices` 有且仅有一条 `Default Audio Device (default)`；`--device default` 启动无错误 |
| D-2 README 设备示例与实测不符 | 已关闭 | README 示例已更新为实测格式 |
| D-3 负值参数未落入范围校验 | 已关闭 | `--decay -1` / `--reference -1` / `--min-freq -1` 均 exit 2 且为 `invalid configuration: ...` 范围错误 |
| N-1 缺 docs/research.md | 已关闭 | `docs/research.md` 存在（86 行） |
| N-2 设备初始化失败不打印到 CLI | 已关闭 | `--device alsa_input...` stderr 出现 `error: audio initialization failed: ...` |
| N-3 设备列表含插件/重复条目 | 仍为备注 | 实测列表仍含 ALSA 插件虚拟设备与重复 `HD-Audio Generic, ALC274 Analog`；README 已提示，未过滤（可选改进） |
| N-4 未取得 UI 像素截图 | 仍为备注 | 本次复验未做 UI 截图（桌面占屏限制同前）；UI 验收仍以代码走读与 `WAYLAND_DEBUG` 协议日志为准 |

### 10.6 复验结论

复验全部通过：测试 77 passed / 1 ignored（app 18 + core 59）、clippy/fmt exit 0；默认设备识别唯一且 `--device default` 可运行；负值参数给出清晰范围校验错误（exit 2）；设备失败错误已打印 stderr；`docs/research.md` 与 README 示例已补齐；无残留进程。D-1/D-2/D-3/N-1/N-2 均已关闭；仅 N-3、N-4 保持备注（不阻断验收）。无严重缺陷，验收通过。

### 10.7 截图偶发报错排查（addendum 补充）

- 收到的界面截图文本：
  `Audio initialization failed: audio stream error: no usable input configuration for 'Default Audio Device': The requested audio device is not available. It may have been disconnected.`
  随后仍是 `Waiting for sound...` 与底部 `recorder - tuner`。
- 对应代码：`crates/tuner-core/src/audio.rs:441` `choose_input_config()`；失败分支在 `audio.rs:490` 包装成 `AudioError::Stream("no usable input configuration for '{}': {e}")`；设备名来自 cpal ALSA 默认设备描述 `Default Audio Device`。错误串 `The requested audio device is not available. It may have been disconnected.` 是 cpal `ErrorKind::DeviceNotAvailable` 的 Display（`cpal-0.18.2/src/error.rs:104`），由 ALSA 打开默认 PCM 失败映射而来。
- 环境链路读取：`~/.asoundrc` 将 ALSA `default` 指向 `type pipewire`（`playback_node "-1"` / `capture_node "-1"`）；`/usr/share/alsa/alsa.conf.d/99-pipewire-default.conf` 也定义 PipeWire 默认 PCM；`pactl` 显示 Server `PipeWire 1.6.12`、默认源 `alsa_input.pci-0000_05_00.6.analog-stereo`。默认输入路径因此依赖 PipeWire ALSA 插件的默认节点（`capture_node -1`），节点/服务器瞬时不可用时会产生截图这条 `DeviceNotAvailable`。
- 当次实测（17:15，release 二进制 mtime 16:04）：

| 命令/场景 | 退出码 | 音频线程 | stderr |
|---|---|---|---|
| `timeout 5s ./target/release/recorder-tuner`（不带 `--device`） | 124 | `tuner-audio`、`tuner-pipeline`、`cpal_alsa_in` 均在 | 空 |
| `timeout 5s ./target/release/recorder-tuner --device default` | 124 | 3 个均在 | 空 |
| `timeout 5s ./target/release/recorder-tuner --device "Default Audio Device"` | 124 | 3 个均在 | 空 |
| 默认路径循环 6 次（每次 3s / 1.5s 采样） | 6/6 均 124 | 6/6 均 3 个在 | 6/6 空（ok=6 fail=0） |
| `timeout 5s ./target/release/recorder-tuner --device "HD-Audio Generic, ALC274 Analog"` | 124（窗口存活） | 无 | `ALSA lib pcm_dsnoop.c:572 ... unable to open slave`；`error: audio initialization failed: audio stream error: no usable input configuration for 'HD-Audio Generic, ALC274 Analog': The requested device is temporarily busy. Another application or stream may be using it.` |

  合计默认路径启动共 9 次（不带 `--device` 1 次 + `--device default` 7 次 + `--device "Default Audio Device"` 1 次）全部成功。截图中的 `Default Audio Device` + `DeviceNotAvailable` 在当前环境未能稳定复现。`--device "HD-Audio..."` 同批失败是另一个 `DeviceBusy` 错误（PipeWire 占用硬件 PCM 期间直接选硬件描述名会失败）；此前 `--device alsa_input.pci-0000_05_00.6.analog-stereo` 为设备未找到（见 10.3）。所有采样进程均退出无残留，未做任何 PipeWire 设置变更。

- 判断：截图症状是真实偶发的「默认 ALSA/PipeWire 节点瞬时不可用」；当前无法把它归因为确定性代码逻辑错误。可能诱因是 PipeWire 默认源/节点在打开瞬间处于 suspend/未激活或服务器切换中（实测 `pactl list short sources` 显示默认源 `SUSPENDED`，但同时 9 次默认启动仍成功）；稳定复现需要 PipeWire/ALSA 状态干预，未做（不得改动用户 PipeWire 设置）。
- 新发现 F-1（一般，稳健性/可用性）：`crates/tuner-app/src/app.rs:28-43` 与 `bridge.rs:154-174` 仅在启动时尝试一次 `start_capture`；失败后 `bridge=None`、无订阅、`error` 常驻 UI，无重试入口，用户只能重启进程。若默认节点短暂不可用恰逢启动，程序会一直停在错误界面（符合「UI 不崩并显示清晰错误」，但可用性差）。默认路径也没有回退到已枚举的 `PipeWire Sound Server` / `PulseAudio Sound Server` 或其它可用设备。最小建议（由 lead 派 fixer 决定）：对默认输入做有限次重试（例如 3–5 次、间隔 200–300 ms），失败后尝试回退到枚举中可用的桥接设备/其它设备，或在 UI 提供重试操作；错误文本可加提示「默认输入暂不可用，可重试或换 --device」。
- 状态：F-1 为新一轮发现，未修复；不阻断前次验收（D-1/D-2/D-3/N-1/N-2 仍关闭；N-3/N-4 仍备注）。截图问题需 lead/fixer 评估是否加启动重试或回退。

### 10.8 F-1 修复复验

- 复验日期：2026-12-24；fixer2 已实现 F-1 的启动瞬态重试与 UI 提示。
- 前提：`target/release/recorder-tuner` mtime 18:05:19，晚于 `crates/tuner-app/src/bridge.rs`（17:53:46）与 `crates/tuner-app/src/app.rs`（18:04:23），实测 release 产物包含最新修复。所有命令在 `/me/recorder` 下执行；仅追加本节，未改原文、源码或其他文件，未 commit。

### 10.8.1 测试与静态检查

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `cargo test --workspace` | 0 | tuner-app `22 passed; 0 failed; 0 ignored`；tuner-core `59 passed; 0 failed; 1 ignored`；doc-tests 0（合计 81 passed / 1 ignored） |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 | 无 warning |
| `cargo fmt --all -- --check` | 0 | 无输出 |

### 10.8.2 运行复验

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `timeout 5s ./target/release/recorder-tuner --device default` | 124 | stdout/stderr 空；运行 2s 时 `/proc/<pid>` 线程含 `tuner-audio`、`tuner-pipeline`、`cpal_alsa_in`、`alsa-pipewire`；无音频初始化错误 |
| `timeout 5s ./target/release/recorder-tuner --device alsa_input.pci-0000_05_00.6.analog-stereo` | 124（GUI 仍开窗，预期） | stderr 很快出现 `error: audio initialization failed: input device not found: alsa_input.pci-0000_05_00.6.analog-stereo (available input devices: ... Default Audio Device)`；以 20ms 间隔轮询 stderr，从进程启动到首个错误行出现实测约 24ms（非瞬态无需等待重试，未发生 4×250ms 等待）；运行 2s 时无 `tuner-audio`/`tuner-pipeline` 线程（采集未启动） |
| `pgrep -x recorder-tuner`（两项运行结束后） | — | 无残留（none） |

### 10.8.3 代码核对（未改源码）

- `crates/tuner-app/src/bridge.rs:153`：`START_ATTEMPTS = 5`；`:156`：`START_RETRY_DELAY = 250ms`；`:160-165`：`TRANSIENT_KEYWORDS = ["not available", "disconnected", "temporarily busy", "busy", "no usable input configuration"]`（英文小写匹配）。
- `bridge.rs:169-175` `is_transient_message()` 用 `to_ascii_lowercase()` 后按关键字 `contains`；`:177-179` `is_transient_start_error()` 仅匹配 `AudioError::Stream(_)` 且消息含关键字；`DeviceNotFound` 等非 Stream 立即返回。
- `bridge.rs:193-205` `retry_transient()`：`attempts.max(1)`；`for _ in 1..attempts` 内调用 `op()`，`Ok` 返回，瞬态 `Err` 则 `thread::sleep(delay)`，非瞬态 `Err` 立即返回；循环后最后一次 `op()` 返回第 `attempts` 次结果，耗尽时返回最后一次错误原文。按 `attempts = 5` 计：最多 5 次调用 + 4 次间隔 sleep = 最多额外等待约 1s。
- `bridge.rs:211-218` `spawn()`：仅用 `retry_transient(|| start_capture(device.as_deref()), START_ATTEMPTS, START_RETRY_DELAY)` 重试同一设备请求；**无自动设备回退**（不会切换到 PipeWire/PulseAudio 桥接设备或硬件设备）。
- `crates/tuner-app/src/app.rs:37-41`：stderr 仍打印原错误；UI 的 `display_error` 在 `bridge::is_transient_error_text(&message)` 为真时追加提示 `(device unavailable; retry by restarting or choose another --device from --list-devices)`；`--device alsa_input...` 的 `DeviceNotFound` 非瞬态，实测 stderr 无该提示（符合「仅瞬态追加提示」）。
- 新增 4 个纯函数测试（`bridge.rs:294`、`:313`、`:331`、`:354`）：两次瞬态失败后第 3 次恢复成功；非瞬态立即停止只调用 1 次；耗尽 5 次时返回最后一次（第 5 次）错误；不含已知关键字的 Stream 错误不重试。app 测试数 18 → 22 实测一致。
- 未制造真实瞬态失败（不得改动用户 PipeWire 设置）；瞬态重试路径由上述 4 个纯函数测试与代码走读覆盖；运行实测覆盖非瞬态立即返回与正常路径。

### 10.8.4 F-1 关闭情况与残留限制

| 编号 | 状态 | 依据 |
|---|---|---|
| F-1 启动瞬态失败无重试 | 已关闭 | `bridge.rs:193-218` 对瞬态 Stream 错误重试 5 次 × 250ms，写出最后错误；`app.rs:38-41` 瞬态错误追加提示；实测非瞬态 24ms 立即报错；22 个 app 测试全绿 |
| N-3 设备列表含插件/重复条目 | 仍为备注 | 未变（见 10.5） |
| N-4 未取得 UI 像素截图 | 仍为备注 | 未变（见 10.5） |

F-1 修复后的残留限制（均已核实，不阻断验收；建议后续按需改进）：
- UI 内没有「重试」按钮，也没有自动重新初始化入口；瞬态重试用尽后仍需重启程序，或用 `--device` 换设备（提示文本已说明）。
- 瞬态判定是英文错误关键字启发式（仅 `AudioError::Stream` 内包含上述 5 个关键字之一才重试）；错误文本若改写/本地化或改为其它变体则不会重试。
- 最多额外等待约 1s（5 次尝试、4 次 250ms 间隔）；后续第 5 次失败即返回最后错误，不会无限等待。
- 长期不可用（或重试用尽）仍需重启或换 `--device`；没有自动设备回退（本次按需求未加）。
- 仅在 `start_capture` 启动阶段重试；运行中的流错误不走该重试（不在 F-1 范围）。

### 10.8.5 复验结论

复验通过：`cargo test --workspace` 为 tuner-app 22 passed、tuner-core 59 passed / 1 ignored，clippy、fmt exit 0；`--device default` 退出 124、无 stderr、音频线程齐全；`--device alsa_input...` 约 24ms 即报 not found（非瞬态立即返回，符合要求）；两项运行后无残留进程。代码确认仅瞬态重试、最多 5 次、间隔 250ms、返回最后错误、无自动设备回退，UI 瞬态提示已加。F-1 关闭，残留限制如上；N-3、N-4 仍为备注。无严重缺陷，验收通过

## 11. 增量需求复验

- 复验日期：2026-12-24；代码基线 HEAD `9b4d54e`（`feat(ui): 界面内切换音源与实时/手工 A4 基准调整`），工作区干净；新增需求实现见 `crates/tuner-app/src/{app,bridge,widgets/mod}.rs` 与 `crates/tuner-core/src/pipeline.rs`，DESIGN §7.3/§7.5/§7.6/§8、README、docs/research.md 已由 lead 同步。本节只追加，未修改报告原文，未改源码或其他文件，未 commit。
- 新增未尽需求说明：lead 另派 fixer3 实现 `input_devices()` 过滤（除 default 外过滤 `sample_rate_hint=None` 的设备），尚未落地；其复验将在后续单独追加，不纳入本次结论。

### 11.1 测试、静态检查、构建与 x11 隔离

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `cargo test --workspace` | 0 | tuner-app `46 passed; 0 failed; 0 ignored`；tuner-core `62 passed; 0 failed; 1 ignored`；doc-tests 0（合计 108 passed / 1 ignored） |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 | 无 warning |
| `cargo fmt --all -- --check` | 0 | 无输出 |
| `cargo build --release --workspace` | 0 | `Finished release profile ... in 0.10s`（产物为最新） |
| `cargo tree -p tuner-app -i x11` | 101 | `error: package ID specification 'x11' did not match any packages` |
| `cargo tree -p tuner-app -i x11-dl` | 101 | 无匹配 |
| `cargo tree -p tuner-app -i xkbcommon-x11` | 101 | 无匹配 |
| `cargo tree -p tuner-app -e features` 中 `grep -in x11` | grep 1 | 无匹配（x11 隔离不回归） |

### 11.2 GUI 冒烟与运行证据

| 命令 | 退出码 | stdout/stderr | 摘要 |
|---|---|---|---|
| `timeout 5s ./target/release/recorder-tuner --device default` | 124 | stdout 0 B；stderr 80 B | stderr 为 `ALSA lib pcm_oss.c:404:(_snd_pcm_oss_open) [error.] Cannot open device /dev/dsp`（README 已说明的系统库噪声），无 panic、无程序错误；2s 时 `/proc/<pid>` 有 `tuner-audio`、`tuner-pipeline`、`cpal_alsa_in`、`alsa-pipewire` 线程及 PipeWire memfd（采集已起） |
| `timeout 5s ./target/release/recorder-tuner --reference 432` | 124 | stdout 0 B；stderr 161 B | stderr 为上述 `/dev/dsp` 噪声 + `ALSA lib pcm_dsnoop.c:572:(snd_pcm_dsnoop_open) [error.pcm] unable to open slave`；同样有 3 个采集/pipeline 线程与 PipeWire memfd；无 panic、无 `audio initialization failed` |
| `pgrep -x recorder-tuner`（两项运行后） | — | — | 无残留（none） |

注：stderr 的 ALSA `/dev/dsp`/`dsnoop` 噪声来自启动时设备枚举/ALSA 探测，README 已说明，不作为程序错误或验收失败依据。

### 11.3 代码走读核对（未改源码）

**core：`crates/tuner-core/src/pipeline.rs`**
- `:143-157` `set_a4_hz(&mut self, a4_hz)`：校验 `is_finite()` 且 `A4_HZ_RANGE.contains`（`[400, 480]`），非法返回 `ConfigError` 且不改旧值；成功仅 `self.config.a4_hz = a4_hz`，不重建 `SpectrumAnalyzer`、不触碰 `ring`/`filled`/`hop_accum`/`hold`/`window`。`analyze_frame` 使用 `self.config.a4_hz` 计算 pitch（`:207-209`），下一 hop 起生效，既有 hold 频率保留。
- 测试覆盖：非法值 399/481/NaN/±Inf 拒绝且保持旧值、边界 400/480 接受（`:471-493`）；同一 440 Hz 流中切到 432 后 hold 不被清空且 cents ≈ +31.8（`:496-539`）；A4=432 时 432 Hz 正弦 ≈ 0 cents（`:542-555`）。
- 未发现越界/重建/清 hold 行为，符合 §7.6 与 §8 的契约。

**bridge：`crates/tuner-app/src/bridge.rs`**
- `BridgeCommand::SetA4(f64)`（`:130-135`）；`COMMAND_CAPACITY = 16`（≥8，`:139`）；`Bridge::set_reference` 经 `send_command` 发送，通道断开返回错误字符串（`:141-146`、`:165-171`）；`spawn` 创建 bounded 命令通道（`:239-253`）并把接收端交给 pipeline 线程。
- `pipeline_loop` 每轮开始先 `try_recv` 清空命令（`:293-304`）：`SetA4` 调 `engine.set_a4_hz`，失败发布 `Message::Error(error.to_string())`；随后才 drain 样本与 `push_samples`，保证新基准影响紧接着分析的 hop；不重开音频、不重置 engine。测试覆盖命令往返与通道关闭错误（`:424-434`）。

**app：`crates/tuner-app/src/app.rs`**
- `Message` 枚举含 `Sample/Error/DevicePrev/DeviceNext/ReferenceStep(i32)/ReferenceSet(f64)`（`:17-31`），符合 §7.5。
- 设备初始 `resolve_initial_device`（`:80-105`）：显式 `--device Some(name)` 先忽略大小写精确匹配，再忽略大小写包含匹配；命中 → `Some(idx)` + 规范名，未命中 → `None` + 请求名；`None` 请求时取 `is_default` 条目，否则 `None` + `Default Input`。测试 `:318-359` 覆盖精确优先（"usb" 命中 "USB" 而非先出现的 "USB Mic Model A"）、子串、未命中、空列表。
- 轮转 `rotate_device_index`（`:49-59`）：len=0 → None；None+向前→Some(0)、None+向后→Some(len-1)；Some(i)→`(i+1)%len` / `(i+len-1)%len`；测试 `:257-286` 覆盖 len 0/1/2/3 正反回绕。
- `step_device`（`:158-191`）：`len <= 1` 直接返回（`:160-162`）；先把旧 bridge `take()` 后 `stop()` 再 `drop()`，确认旧流已停，再 `spawn` 新设备（`:167-171` 先于 `:180`）；先更新 `device_index=Some(index)`、`device_label` 并清 `display`；spawn 成功清 `error`，失败设 `bridge=None`、保留已更新的 idx/label（箭头可继续轮转）、`error=startup_error_text(...)`；设备名取 `self.devices[index].name`，失败重试复用瞬态规则（F-1 已实现）。
- `ReferenceStep`：`delta == 0` 忽略（`:195-197`）；`reference_stepped`（`:66-73`）用 `clamp(400, 480)`，非有限兜底默认 440；`apply_reference` 更新 `self.config.a4_hz` 立即生效到状态行/控制行，若存在 bridge 则 `set_reference(next)`，通道关闭仅 `eprintln!` 不崩；`ReferenceSet` 由 `apply_reference` 防御性校验 finite 且在 `[400,480]` 且与当前不同才更新，否则静默忽略（`:205-221`）。测试 `:288-316`（440→441/439、400-1→400、480+1→480、非有限）、`:391-440`（ReferenceSet 432.5/432.0/边界、399.9/480.1/NaN/Inf 忽略；Step 8 次 440→432）。
- 订阅重建：`subscription()` 返回 `Subscription::run_with(bridge.source(), ...)`（`:236-241`）；`BridgeSource` 的 `Hash` 以 `Arc::as_ptr` 身份计算（`bridge.rs:100-104`），新 `spawn` 创建新 `Arc<Slot>` → hash 改变；旧 bridge stop/drop 关闭旧 slot，旧流自然结束，新 subscription 因 hash 不同重建。无桥时 `Subscription::none()`。

**widgets：`crates/tuner-app/src/widgets/mod.rs`**
- 命中矩形与 §7.3 完全一致（`:66-74`）：`DEVICE_PREV [70,102)x[338,362)`、`DEVICE_NEXT [318,350)x[338,362)`、`A4_DOWN [70,116)x[368,392)`、`A4_UP [304,350)x[368,392)`、`A4_VALUE [116,304)x[368,392)`；`HitRect::contains` 左闭右开（`:42-50`），绘制 `draw_button`/`draw_reference_editor` 直接用相同 `HitRect::origin()/size()`（`:561-588`、`:623-629`），坐标同源。
- `action_at`（`:519-535`）：device_count>1 时按命中返回 DevicePrev/Next，否则箭头不产生动作；A4 ±1 始终有效；按钮外 None。测试 `:776-858` 覆盖四按钮中心、外点、边界左闭右开、device_count 1/0 时箭头禁用而 A4 仍有效。
- 设备文本 `device_row_text`（`:551-558`）：1 起始 `Device i/n: <name>`；index None → `Device -/n`；`truncate_device_name`（`:541-548`）超 26 字符保留 26 + `...`；测试 `:861-894`。`device_count <= 1` 时 `draw_controls` 将箭头 `enabled=false` 着色 `COL_TEXT_DIM`（`:592-594`）。
- A4 行文本 `A4 = {:.1} Hz` 居中 (210, 376)、13px COL_TEXT（`:610-618`）；按钮文字 `-1`/`+1`。
- 编辑态 `ReferenceEdit`（`:128-190`）：初始 buffer `{:.1}` 且 `replace_all=true`；`type_text` 仅接受 ASCII 数字与 `.`、`,` 规范成 `.`；首个接受字符清除预填；总字符数上限 5（`:161-163`）；`fraction_full` 保证最多 1 位小数（`:169-175`），多余小数位/重复点/字母忽略；`backspace` 首字符清空预填，否则删尾，并清除旧错误。
- `parse_reference_input`（`:345-373`）：trim 空→Empty；逐字符只允许数字与一个点、小数位 ≤1，否则 Format；解析后 finite 且 `[400,480]`，否则 Range；`432.`/`432`/`400`/`480` 接受，"432,5"/2 位小数/`.`/负数/空拒绝。提示文案（`:376-381`）：Empty/Format → `invalid A4; e.g. 432.5`，Range → `A4 must be 400-480 Hz`，均为 ASCII。
- 事件与行为：`Program::update(&self, state: &mut Self::State, event: &canvas::Event, bounds, cursor) -> Option<canvas::Action<Message>>`（`:207-224`）；`TunerControlState` 持久 `edit: Option<ReferenceEdit>`（`:192-202`）；左键仅 `ButtonPressed(Left)` 经 `cursor.position_in(bounds)`（`:215-216`）。`left_click`（`:276-297`）：编辑中点值区保持编辑；点非值区先取消草稿，若命中按钮照常派发按钮消息，否则仅重绘捕获；未编辑时点值区进入编辑态，否则 `action_at` 派发。`key_pressed`（`:299-338`）：Esc 取消；Backspace 删字；Enter 解析成功且与当前不同 → `publish(Message::ReferenceSet(v)).and_capture()`、相同仅重绘、非法保留编辑态并设 error；其余按键/文本消费并 `type_text`；无编辑时按键返回 None。测试 `:995-1110` 覆盖开始编辑、键入 432.5、Enter 提交 ReferenceSet(432.5)、非法 500 保留+Range、Esc 取消、相等不派发、编辑中点按钮取消草稿并派发 DevicePrev、点外取消、无编辑按键不消费；`Action` 消息用 `into_inner().0` 提取验证。
- 布局不重叠：信息行 Hz/dB y=315（`:493-512`）、设备行 [338,362)、A4 行 [368,392)、非法提示 y=402 9px（`:652-660`）、错误区 y=420 11px（`:711-722`）、状态行 y=472（`:680-687`）、底部 y=509；13px 的 A4 文本顶 376 到约 389 < 392，提示 402+9≈411 < 420，无重叠。
- ASCII：对 `crates/tuner-app/src/` 所有字符串字面量执行 `grep -rnP` 非 ASCII 字符检查，结果为空；新增字符串 `<`/`>`/`-1`/`+1`/`Device ...`/`A4 = ...`/`_`/提示均 ASCII。
- 真实 API：源码用 `use iced::{... mouse}` + `canvas::{self, ...}`，调用 `canvas::Action::publish(...)` / `canvas::Action::request_redraw().and_capture()`；`Program::State = TunerControlState`；`draw(&self, state: &Self::State, ...)` 接收持久 State。build/clippy `-D warnings` 通过，与 docs/research.md 订正的 iced 0.14 API 一致（非 `iced_runtime::Action`）。

### 11.4 需求结论与风险

- 两新需求满足：
  - 界面内切换音源：DevicePrev/DeviceNext、四命中矩形与绘制同源、部分设备列表轮转（None/Some、len<=1 忽略）、切换先 stop/drop 旧 bridge 再 spawn 新设备、失败保留 idx/label 可继续、新 BridgeSource 触发订阅重建；`device_count<=1` 禁用箭头、Reference 仍可用。
  - A4 实时/手工小数调整：`-1/+1` 步进 1 Hz、`[400,480]` 钳制/边界不报错；点击值区编辑态、最多 1 位小数、≤5 字符、逗号规范化、Backspace/Enter/Esc/点外/点按钮行为、非法保留草稿+红字提示；`set_a4_hz` 仅更新 config 不影响 analyzer/hold，下一 hop pitch 生效；App 侧 ReferenceSet 防御性校验。
- 列表长度/设备轮转可接受：实测当前 `--list-devices` 18 条（含 `Default Audio Device` 唯一 default 与 ALSA 插件/重复条目，见 10.2 与 10.7）；按列表照常轮转，可能选中虚拟/占用设备并显示错误但箭头继续，属 DESIGN §7.6 约定范围。
- 默认设备路径不回归：`--device default` 退出 124、stderr 仅 80B ALSA `/dev/dsp` 噪声、采集/pipeline 线程与 PipeWire fd 齐全；无 panic。
- 风险/限制（不阻断验收）：
  - 真实鼠标点击/键盘事件无法在本环境自动化注入（桌面被其他应用占屏且不便操作），以单元测试（`action_at`、`left_click`/`key_pressed`、`parse_reference_input`、编辑态测试）与源码核对为准，未做像素级点击验证。
  - 设备切换在 `update` 同步执行 stop 旧 bridge 再 spawn：正常切换毫秒级；遇瞬态错误时最多约 1s 阻塞 UI（5×250ms），DESIGN §7.6 已接受。
  - `set_a4_hz` 在新基准门槛下，DisplayState 的 pitch 有最多一 hop 混合过渡期（§7.6 明示），控制行立即显示新值，属预期。
  - 设备列表尚含 `sample_rate_hint=None` 的 ALSA 插件设备（未过滤）；lead 已派 fixer3 实现过滤，本次不判定为缺陷，另做过滤复验（见后续补充）。
- 验收结论：增量需求复验通过（tests 108 passed / 1 ignored、clippy/fmt/build 0、x11 隔离维持、GUI 124 无程序错误/无残留）；两新需求与契约一致。无新增严重缺陷；未覆盖项仅为真实指针自动化（以单元测试+走读替代）。

### 11.5 过滤需求复验

- 复验日期：2026-12-24；HEAD `d43b599 feat(audio): 设备列表过滤无采样率条目并保留 default`（前一笔 `9bee702` 包含本报告 §11 与笔误订正）；复验开始时工作区干净。本节仅追加，未改原文、源码或其他文件，未 commit。
- 需求：`input_devices()` 除 default 外只保留 `sample_rate_hint.is_some()` 的设备，默认设备即使 `hint=None` 也保留且保持唯一 default；公开签名与显式 `--device` 解析不变。DESIGN `:320`、`:439`、`:460` 与 README `:64-82`、`:88` 已同步。

#### 11.5.1 测试、静态、构建与 x11 隔离

| 命令 | 退出码 | 摘要 |
|---|---|---|
| `cargo test --workspace` | 0 | tuner-app `46 passed; 0 failed; 0 ignored`；tuner-core `66 passed; 0 failed; 1 ignored`（较前次 62 增 4 个过滤单测）；doc-tests 0（合计 112 passed / 1 ignored） |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 | 无 warning |
| `cargo fmt --all -- --check` | 0 | 无输出 |
| `cargo build --release --workspace` | 0 | `Finished release profile ... in 0.11s`；release mtime 22:21:01 晚于 `audio.rs` 22:18:00，产物含最新源码 |
| `cargo tree -p tuner-app -i x11` | 101 | `error: package ID specification 'x11' did not match any packages` |
| `cargo tree -p tuner-app -i x11-dl` | 101 | 无匹配 |
| `cargo tree -p tuner-app -i xkbcommon-x11` | 101 | 无匹配（提示相似名 `xkbcommon-dl`） |
| `cargo tree -p tuner-app -e features` 中 `grep -in x11` | grep 1 | 无匹配 |

#### 11.5.2 `--list-devices`

- `./target/release/recorder-tuner --list-devices`：退出码 0。
- 输出刚好 9 条设备（`grep -c '^  '` = 9）：
  - `Discard all samples (playback) or generate zero samples (capture)  48000 Hz`
  - `JACK Audio Connection Kit  48000 Hz`
  - `PipeWire Sound Server  48000 Hz`
  - `PulseAudio Sound Server  48000 Hz`
  - `HD-Audio Generic, ALC274 Analog  48000 Hz`（共 4 条相同条目，未去重）
  - `Default Audio Device (default)  48000 Hz`
- 计数：`grep -c 'sample rate unknown'` = 0（无任何非 default 的未知采样率行）；`grep -c '(default)'` = 1，唯一 default 行为 `  Default Audio Device (default)  48000 Hz`（48000 Hz 提示）。
- stderr 80 B，仅 `ALSA lib pcm_oss.c:404:(_snd_pcm_oss_open) [error.] Cannot open device /dev/dsp`（README `:82` 已说明的 ALSA 噪声）。

#### 11.5.3 GUI 冒烟

| 命令 | 退出码 | stdout/stderr | 摘要 |
|---|---|---|---|
| `timeout 5s ./target/release/recorder-tuner --device default` | 124 | stdout 0 B；stderr 80 B | stderr 仅 `/dev/dsp` 噪声；无 panic、无程序错误；运行 2s 时 `/proc/<pid>` 线程含 `tuner-audio`、`tuner-pipeline`、`cpal_alsa_in`、`alsa-pipewire` 及 PipeWire memfd；结束后等待 1s 再 `pgrep -x recorder-tuner` 输出 none（无残留） |
| `timeout 5s ./target/release/recorder-tuner --device "Default Audio Device"`（补充确认默认名路径） | 124 | stdout 0 B；stderr 161 B | stderr 为 `/dev/dsp` 噪声 + `ALSA lib pcm_dsnoop.c:572:(snd_pcm_dsnoop_open) [error.pcm] unable to open slave`（ALSA 库噪声）；无线程缺失（`tuner-audio`/`tuner-pipeline`/`cpal_alsa_in`/`alsa-pipewire` 均在）、无 `audio initialization failed`；无残留（同一 1s 后检查 none） |

#### 11.5.4 代码核对（未改源码）

- `crates/tuner-core/src/audio.rs:183-218` `merge_default_device` 语义未变：清空既有 default 标记后按名称/ID 匹配原条目标 `is_default=true`，找不到则追加一条，保证最多一个 default；默认 `sample_rate_hint=None` 也作为 default 记录保留。
- `audio.rs:220-225` `retain_listable_devices(records: Vec<DeviceRecord>) -> Vec<DeviceRecord>`：`.filter(|record| record.is_default || record.sample_rate_hint.is_some())` 后 collect；`into_iter` 消费原列表，保持相对顺序。default 记录因 `is_default=true` 无条件保留（即使 hint=None）；非 default 只有 hint 有值才保留。
- `audio.rs:233-247` `input_devices()` 在 merge 之后调用过滤：`retain_listable_devices(merge_default_device(enumerated, default))`，随后转 `DeviceInfo`。返回签名/`DeviceInfo` 字段不变（公开契约不变）。
- `resolve_input_device`（`audio.rs:349` 起）未依赖过滤后的列表：`--device default`/`Default Audio Device` 仍走 host 默认设备；显式名字仍按精确/包含从原始 `host.input_devices()` 枚举匹配，找不到返回 `DeviceNotFound`（附原始可用设备名）；行为不变。`default_input_device_name()` 未改。
- 新增 4 个过滤单测（覆盖需求列出的场景）：
  - `audio.rs:905` `retain_listable_keeps_default_without_sample_rate_hint`：default hint=None + 两个有 hint 的非 default 全保留，default 标记在首位；
  - `:929` `retain_listable_drops_non_default_unknown_and_keeps_known_in_order`：丢弃 hint=None 非 default，保留先出现的已知 hint 条目，顺序不变，default 仍唯一；
  - `:953` `retain_listable_after_merge_filters_unknown_non_defaults`：先 merge 再过滤，剔除未知非 default，merge 后 default 唯一且 hint=None 也被保留；
  - `:997` `retain_listable_after_merge_keeps_marked_default_without_hint`：命中枚举条目被标 default（hint=None）后保留在顺序原位置。
  - 既有枚举断言 `audio.rs:769-779`（`input_devices_enumerate_without_panic`）新增两条：每个设备满足 `is_default || sample_rate_hint.is_some()`，且 default 数量 `<= 1`；core 测试 62→66 与实测一致。
- App 仍使用过滤后列表：`crates/tuner-app/src/app.rs:4`、`:122` 调用 `input_devices()`；`resolve_initial_device`/轮转/`device_count` 与 `TunerView` 字段用同一列表（实测 `--list-devices` 9 条 → `device_count=9`，default 条目为唯一 `is_default`）。`crates/tuner-app/src/main.rs:73` 的 `--list-devices` 也走 `input_devices()`。
- 文档一致：DESIGN `:320`/`:439`/`:460` 说明 merge 后过滤、保留 default（即使 hint=None）、非默认未知剔除且顺序不变、列表仍可能含可查询采样率的插件/重复条目；README `:64-82`、`:88` 同步过滤说明与噪声说明。

#### 11.5.5 保留备注 / 边界（不阻断验收）

- 过滤后仍保留可查询采样率的 ALSA 插件/虚拟设备（`Discard all samples ...`、`JACK Audio Connection Kit`、`PipeWire Sound Server`、`PulseAudio Sound Server`）以及重复的 `HD-Audio Generic, ALC274 Analog` ×4，未去重；符合本次需求（仅按采样率提示过滤）与文档说明（README `:80`），N-3 备注相应更新为“部分插件已滤除，仍保留可查询提示的插件/虚拟与重复条目”。
- 边界备注：在没有系统默认设备（default=None）且所有非 default 的 `sample_rate_hint=None` 时，`input_devices()` 返回空列表（UI `device_count=0` → 箭头禁用、`Device -/0`、label `Default Input`）；而 `resolve_input_device(None)`/`start_capture(None)` 仍会尝试 host 默认或原始枚举首设备，可能出现“列表为空但采集从某设备起”的显示/路由不一致。当前环境有 default（实测 9 条含 default），此边界本次未实测，仅代码走读确认；属已知边界备注，不视为本次缺陷。
- N-4 未变：未取得 UI 像素截图、无真实点击自动化；UI 命中/编辑行为见 §11.3 单测 + 走读。
- 其他回归检查：显式 `--device unknown` 仍报 `DeviceNotFound`（行为不变）；默认路径 `--device default` 与 `--device "Default Audio Device"` 实测均 124、无程序错误、音频线程与 PipeWire fd 齐全；x11 树/feature 无匹配。

#### 11.5.6 复验结论

过滤需求已实现并验证通过：`--list-devices` 恰好 9 条、无 `sample rate unknown` 非 default 行、`(default)` 恰好 1 条且为 `Default Audio Device` 48000 Hz；tests 112 passed / 1 ignored、clippy/fmt/build 0、x11 隔离维持；默认设备路径不回归；过滤代码与 4 个新增单测符合需求，公开签名与显式设备解析不变。残留仅为上述可查询插件/重复条目与无 default 空列表边界备注，以及 N-4（无 UI 像素自动化）；无新增缺陷，验收通过。
