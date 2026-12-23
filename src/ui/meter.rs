//! 音分计自定义 widget（对应 AGENTS.md 第 3 节 ui/meter.rs）。
//!
//! 用 iced canvas 绘制：-50 / 0 / +50 刻度标签 + 绿→黄→白→黄→红渐变条 + 指针。
//! 输入为音分偏移 `cents`（-50..+50），指针位置随 cents 变化。

use iced::alignment;
use iced::widget::canvas;
use iced::{Color, Pixels, Point, Rectangle, Renderer, Size, Theme};

/// 渐变条分段数（每段一种插值颜色，拼出渐变效果）。
const SEGMENTS: usize = 24;

/// 音分计 widget。
///
/// `cents` 为当前音分偏移（-50..+50），超出范围会被钳制。
#[derive(Debug, Clone)]
pub struct Meter {
    /// 音分偏移（-50..+50）。
    pub cents: f32,
}

impl Meter {
    /// 构造一个音分计。
    pub fn new(cents: f32) -> Self {
        Self { cents }
    }
}

impl<Message> canvas::Program<Message> for Meter {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());

        let w = bounds.width;
        let h = bounds.height;

        // 布局：顶部刻度标签，中部渐变条 + 指针
        let bar_x = w * 0.06;
        let bar_w = w * 0.88;
        let bar_h = h * 0.28;
        let bar_y = h * 0.52;

        // 渐变条：绿(-50) → 黄 → 白(0) → 黄 → 红(+50)，分段插值
        for i in 0..SEGMENTS {
            let t0 = i as f32 / SEGMENTS as f32;
            let t1 = (i + 1) as f32 / SEGMENTS as f32;
            let x = bar_x + bar_w * t0;
            let seg_w = bar_w / SEGMENTS as f32;
            let color = meter_color((t0 + t1) / 2.0);
            frame.fill_rectangle(Point::new(x, bar_y), Size::new(seg_w + 0.5, bar_h), color);
        }

        // 指针：白色竖条，指向当前 cents
        let pointer_x = bar_x + bar_w * ((self.cents.clamp(-50.0, 50.0) + 50.0) / 100.0);
        let pointer_w = 3.0;
        let pointer_h = bar_h + 12.0;
        frame.fill_rectangle(
            Point::new(pointer_x - pointer_w / 2.0, bar_y - 6.0),
            Size::new(pointer_w, pointer_h),
            Color::WHITE,
        );

        // 刻度标签：-50 / 0 / +50
        let label_y = bar_y - 18.0;
        frame.fill_text(label("-50", bar_x, label_y, alignment::Horizontal::Left));
        frame.fill_text(label("0", bar_x + bar_w / 2.0, label_y, alignment::Horizontal::Center));
        frame.fill_text(label("+50", bar_x + bar_w, label_y, alignment::Horizontal::Right));

        vec![frame.into_geometry()]
    }
}

/// 构造 canvas 文字标签。
///
/// 用 `canvas::Text::default()` 打底（max_width / line_height / font / align_y / shaping
/// 取默认值），仅覆盖需要的字段；`align_x` 通过 `From<alignment::Horizontal>` 转换。
fn label(text: &str, x: f32, y: f32, align_x: alignment::Horizontal) -> canvas::Text {
    canvas::Text {
        content: text.to_string(),
        position: Point::new(x, y),
        color: Color::WHITE,
        size: Pixels(14.0),
        align_x: align_x.into(),
        ..canvas::Text::default()
    }
}

/// 渐变条颜色：t ∈ [0, 1]，0 = -50（绿），0.5 = 0（白），1 = +50（红）。
///
/// 分段线性插值：绿→黄（0~0.25）、黄→白（0.25~0.5）、白→黄（0.5~0.75）、黄→红（0.75~1）。
fn meter_color(t: f32) -> Color {
    const GREEN: Color = Color::from_rgb(0.2, 0.8, 0.3);
    const YELLOW: Color = Color::from_rgb(0.95, 0.85, 0.1);
    const RED: Color = Color::from_rgb(0.9, 0.15, 0.15);

    if t < 0.25 {
        lerp_color(GREEN, YELLOW, t / 0.25)
    } else if t < 0.5 {
        lerp_color(YELLOW, Color::WHITE, (t - 0.25) / 0.25)
    } else if t < 0.75 {
        lerp_color(Color::WHITE, YELLOW, (t - 0.5) / 0.25)
    } else {
        lerp_color(YELLOW, RED, (t - 0.75) / 0.25)
    }
}

/// 在两个颜色之间线性插值。
fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    Color::from_rgb(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
    )
}
