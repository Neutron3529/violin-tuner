//! pitch-meter 库 crate：音频采集、DSP 分析与 UI 组件。
//!
//! 外部集成测试（`tests/dsp_tests.rs`）通过本 crate 引用 `dsp` 模块；
//! 入口二进制（`src/main.rs`）复用本 crate 的 `app` / `audio` 模块。

pub mod app;
pub mod audio;
pub mod dsp;
pub mod ui;