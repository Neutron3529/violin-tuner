# 依赖与 API 调研笔记（源码核对 + 实测）

本文件记录实现期间对陌生 crate 的 API 核对结论。所有结论均来自本机 `~/.cargo/registry/src/*/` 中对应版本的源码阅读（附路径与行号）以及实测命令（见 docs/qa-report.md），不是凭记忆推测。最初派出的 research agent 超时未产出，以下笔记由 lead 汇总实现 agent 与 QA 的已核验结论。

## 1. iced 0.14.0（仅 Wayland）

### 1.1 feature 组合与 x11 隔离

`crates/tuner-app/Cargo.toml` 采用：

```toml
iced = { version = "0.14", default-features = false, features = [
    "wayland",
    "canvas",
    "wgpu",
    "tiny-skia",
    "crisp",
    "thread-pool",
    "fira-sans",
] }
```

- iced-0.14.0/Cargo.toml：`default` feature 会同时启用 `x11` 与 `wayland`；关闭 default 后不会启用 `x11`。
- iced-0.14.0/Cargo.toml 的 `wayland = ["iced_renderer/wayland", "iced_winit/wayland"]`，`x11 = ["iced_renderer/x11", "iced_winit/x11"]`。
- iced_winit-0.14.1 的 wayland 特性走 `winit/wayland` + `wayland-dlopen` + `wayland-csd-adwaita` + `window_clipboard/wayland`，不含 x11。
- winit-0.30.13：`wayland` 与 `x11` 是独立 feature；`xkbcommon-dl` 为无条件依赖，但其 x11 feature 不由 wayland 触发。
- 实测：`cargo tree -p tuner-app -i x11`、`-i x11-dl`、`-i xkbcommon-x11` 均无匹配（exit 101 为 cargo「未找到包」诊断）；`cargo tree -p tuner-app -e features | grep -i x11` 无匹配。
- `thread-pool` 后端只提供 futures 执行器，`iced_futures-0.14.0/src/backend/native/thread_pool.rs` 中的 `pub mod time {}` 为空，因此 `iced::time::every` 在此 feature 组合下不存在（只有 tokio/smol/wasm 后端实现）。

### 1.2 入口 API（iced-0.14.0/src/application.rs）

```rust
iced::application(boot, App::update, App::view)
    .title("Recorder Tuner")
    .theme(iced::Theme::Dark)
    .window(iced::window::Settings {
        size: iced::Size::new(420.0, 560.0),
        resizable: false,
        exit_on_close_request: true,
        ..Default::default()
    })
    .subscription(App::subscription)
    .run() -> iced::Result
```

- boot 闭包实现要求 `Fn() -> State`（不可 move 捕获，配置在闭包内 clone）。
- `window::Settings::size` 类型为 `iced::Size<f32>`（iced_core-0.14.0/src/window/settings.rs）。

### 1.3 Subscription（iced_futures-0.14.0/src/stream.rs）

- `iced::stream::channel(size, f: impl AsyncFnOnce(mpsc::Sender<T>))`：把异步闭包转成消息流。
- `Subscription::run_with(data, builder: fn(&D) -> S)`：builder 必须返回具体类型 S（返回 `impl Stream` 会 E0308，需 `.boxed()`，BoxStream 在 feature 下有适用实现）。
- 实现方式：bridge 线程把 `DisplayState` 发布到 latest-wins `Slot`（Mutex + Condvar），subscription stream 在 thread-pool worker 上阻塞等待发布并转发（不忙等、不占用 iced 事件循环、不丢最新值）；停止时 close + notify_all 结束流。

### 1.4 Canvas API（iced_widget-0.14.2/src/canvas/、iced_graphics-0.14.0/src/geometry/）

- Program trait：`pub trait Program<Message, Theme = crate::Theme, Renderer = crate::Renderer>`；`type State: Default + 'static`；`fn draw(&self, state: &Self::State, renderer: &Renderer, theme: &Theme, bounds: Rectangle, cursor: mouse::Cursor) -> Vec<Geometry<Renderer>>`（0.14 返回 Vec，不是 0.13 的 `(State, bool)`；update/mouse_interaction 有默认实现）。`fn update(&self, state: &mut Self::State, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<Message>>`（State 是 `&mut`）。注意 `canvas::Action<Message>` 是 iced_widget 的 `Action` 结构体（`iced_widget-0.14.2/src/canvas.rs:55` re-export `crate::Action`），构造为 `Action::publish(message)` / `Action::request_redraw().and_capture()`；不是 `iced_runtime::Action`，所以 `Action::Output(Message)` 写法不适用于 canvas（2026-12-24 增量功能实测 E0599 后订正）。`canvas::Event` 即 `iced_core::event::Event`：左键为 `Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))`、键盘为 `Event::Keyboard(keyboard::Event::KeyPressed { key, text, .. })`；`mouse::Cursor::position_in(bounds)` 返回画布本地坐标（Point）。
- `iced::widget::canvas::{Canvas, Frame, Path, Text, Fill, Stroke, ...}`（canvas.rs re-export 了 geometry 的绘制类型）。
- `Frame::new(renderer, bounds.size())` → 绘制 → `frame.into_geometry()`（iced_graphics-0.14.0/src/geometry/frame.rs:21、191）。
- `Frame` 方法：`fill(&Path, impl Into<Fill>)`、`fill_rectangle(Point, Size, fill)`、`stroke(&Path, impl Into<Stroke>)`、`stroke_rectangle(Point, Size, stroke)`、`fill_text(impl Into<Text>)`（文本在 Canvas 顶层）。
- `Path`：`rectangle(top_left, size)`、`rounded_rectangle(top_left, size, iced::border::Radius::new(r))`、`circle(center, radius)`、`line(from, to)`、`new(|b| ...)`。
- `Stroke::default().with_color(c).with_width(w).with_line_cap(LineCap::Round)`。
- `Text` 字段：`content, position, max_width, color, size: Pixels, line_height, font, align_x: iced::widget::text::Alignment, align_y: iced::alignment::Vertical, shaping`，实现 Default，可 `..Text::default()` 补齐；`Pixels(f32)`。
- Canvas widget：`Canvas::new(program).width(Fill).height(Fill).into()`；`Canvas::new` 默认 100×100，必须显式设置宽高。
- 内嵌字体 Fira Sans 不含中文字形：canvas 文本使用 ASCII 英文。

## 2. cpal 0.18.2

- 读源码 `cpal-0.18.2/src/host/alsa/mod.rs`：`default_device()` 返回描述名 `"Default Audio Device"` 的设备；`devices()` 枚举 ALSA PCM 描述（`HD-Audio Generic, ALC274 Analog` 等），因此不能靠名字比对识别默认设备（见 qa-report D-1）。
- 输入流：`build_input_stream(config, callback, error_callback, timeout)`，回调上混前在回调内下混；ALSA host 的 `cpal::Stream` 非 Send，需在工作线程内持有，通过停止信号 + unpark 关闭。
- 实测默认输入（`None`）可打开（PipeWire 路由，`alsa_input.pci-0000_05_00.6.analog-stereo` 在 PipeWire source 列表里），采样率 > 0。

## 3. rustfft 6.4.1

- `FftPlanner::<f64>::new().plan_fft_forward(n)` 返回 `Arc<dyn Fft<f64>>`，输入输出为 `Complex<f64>`；实序列以虚部 0 输入，取前 N/2+1 个 bin。
- 16384 点 f64 复数 FFT 在 release 下每 hop（4096/48000 ≈ 85ms）分析一次，CPU 开销可忽略。

## 4. 队列与 CLI

- `crossbeam-channel 0.5`（workspace 依赖）：有界 `bounded(capacity)` + `try_send/try_recv`，音频回调只下混 + try_send，满则丢弃并计数；`CaptureReader` 可实现 Clone + Send + Sync。
- `clap 4.6` derive：`#[derive(Parser)]` + `#[command]`；负数字面量对 f64 参数需要 `allow_hyphen_values = true`（否则 `--decay -1` 被当作未知参数，见 qa-report D-3）。

## 5. 运行时观测（QA）

- `WAYLAND_DEBUG=client` 日志有 `xdg_toplevel#30.set_title("Recorder Tuner")` 与多次 `wl_surface.attach/commit`，无 fatal/error，证明 Wayland 窗口创建并持续提交帧。
- 进程映射了 `libvulkan.so.1`、`libEGL_nvidia.so`、`libwayland-egl`、NVIDIA 设备 `/dev/nvidia0`；wgpu 后端走 Vulkan/EGL。
