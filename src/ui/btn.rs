//! 自绘按钮 `btn()` —— 把 `design/my.html` 的 `.btn` 家族**逐像素**翻译成 Rust 控件。
//!
//! 为什么不用 gpui-component 的 `Button`：它把字号锁死在 `Size` 的 rem 档
//! （`.small()`≈11.4px、`.xsmall()`≈9.75px），对不上图纸的 `.btn.sm`=12px / `.btn.xs`=11px；
//! 而想用 `.text_size()` 精确改字号又会踩 §2.4 的坑——`Button::render` 先按变体写前景色，
//! 调用方链上的 `.text_size()` 经 `refine_style` 把整段 `text`（含 `color`）覆盖掉，primary 的
//! 白字就丢了。结论与「路线 B 手搓表格」同理：图纸是图纸，做不到就换实现，不是降标准。
//!
//! 本控件 bg / border / text_color / text_size **各自独立可控**，互不覆盖：
//! - 字号写在容器 div 上，完全由我们掌控，没有变体覆盖问题；
//! - 图标用 `Icon::empty().path(..)`，gpui 用其 alpha 当蒙版、由容器 `text_color` 上色
//!   （见 `icon.rs` `text_color.unwrap_or(window.text_style().color)`），所以 primary 按钮
//!   的图标自动变白，无需单独着色。
//!
//! 映射（图纸 → 写法）：
//! - `.btn`（有边框、bg=background）          → `btn(id)`（默认变体）
//! - `.btn.primary`                          → `.primary()`
//! - `.btn.ghost`（无边框、hover 显形）       → `.ghost()`
//! - `.btn.sm` / `.btn.xs`                    → `.sm()` / `.xs()`
//! - `[disabled]`（opacity .45、不可点）       → `.disabled(true)`
//!
//! 调用方可继续链 `Styled` 方法（`.w_full()` / `.px()` / `.rounded_full()` / `.flex_shrink_0()`…），
//! 这些经 `refine_style` 在最后套用，**覆盖**控件默认值（如源段控 pill 改 `rounded_full`）。
//! `.map()` / `.when()` 来自 `FluentBuilder`（`#[derive(IntoElement)]` 自动获得）。

use crate::ui::style;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::{ActiveTheme, Icon, StyledExt, h_flex};

/// 按钮变体。对齐 my.html `.btn` / `.btn.primary` / `.btn.ghost`。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
    /// `.btn`：bg=background + 1px border + fg=foreground；hover→secondary 底。
    Default,
    /// `.btn.primary`：bg=primary + fg=primary_fg；hover→primary_hover。
    Primary,
    /// `.btn.ghost`：透明底、透明边；hover→secondary 底。
    Ghost,
    /// danger（破坏性操作，如删除）：static 红字 + 红边、透明底；hover→红浅底。图纸无此变体，
    /// 据 NN/g「破坏性操作用 danger 色 + 明确 affordance」补；颜色走 `theme.danger` 派生的
    /// `soft_tint`，随明暗主题翻转。
    Danger,
}

/// 按钮尺寸档。对齐 my.html `.btn` / `.btn.sm` / `.btn.xs`（padding + font-size）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnSize {
    /// `.btn`：padding 7/13、13px。
    Md,
    /// `.btn.sm`：padding 5/10、12px。
    Sm,
    /// `.btn.xs`：padding 3/8、11px。
    Xs,
}

impl BtnSize {
    /// (左右内边距, 上下内边距, 字号) —— 图纸的精确像素值。
    fn metrics(self) -> (f32, f32, f32) {
        match self {
            BtnSize::Md => (13., 7., 13.),
            BtnSize::Sm => (10., 5., 12.),
            BtnSize::Xs => (8., 3., 11.),
        }
    }
}

/// 点击回调类型别名（与 `div().on_click` / `cx.listener` 同签名：末参 `&mut App`）。
type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// 自绘按钮。用 [`btn`] 构造。
#[derive(IntoElement)]
pub struct Btn {
    id: ElementId,
    variant: Variant,
    size: BtnSize,
    label: Option<SharedString>,
    icon: Option<SharedString>,
    disabled: bool,
    /// 调用方链上的 `Styled` 覆盖（w_full / 自定义 px / rounded_full …），render 末尾套用。
    style: StyleRefinement,
    on_click: Option<ClickHandler>,
}

/// 构造一个 my.html `.btn`（默认变体：有边框、bg=background）。
pub fn btn(id: impl Into<ElementId>) -> Btn {
    Btn {
        id: id.into(),
        variant: Variant::Default,
        size: BtnSize::Md,
        label: None,
        icon: None,
        disabled: false,
        style: StyleRefinement::default(),
        on_click: None,
    }
}

impl Btn {
    /// `.btn.primary`：实底主色 + 白字。
    pub fn primary(mut self) -> Self {
        self.variant = Variant::Primary;
        self
    }

    /// `.btn.ghost`：无边框、hover 才显形。
    pub fn ghost(mut self) -> Self {
        self.variant = Variant::Ghost;
        self
    }

    /// danger 变体：破坏性操作（删除）用，静止红字红边、hover 红浅底。
    pub fn danger(mut self) -> Self {
        self.variant = Variant::Danger;
        self
    }

    /// `.btn.sm`：padding 5/10、12px。
    pub fn sm(mut self) -> Self {
        self.size = BtnSize::Sm;
        self
    }

    /// `.btn.xs`：padding 3/8、11px。
    pub fn xs(mut self) -> Self {
        self.size = BtnSize::Xs;
        self
    }

    /// 文案。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 前导图标（SVG 资源路径，须在 `assets.rs` 的 `ICONS` 表里）。
    /// 大小固定 14px（my.html 按钮内 `.ic.xs`），颜色随容器 `text_color`（primary 自动白）。
    pub fn icon(mut self, path: impl Into<SharedString>) -> Self {
        self.icon = Some(path.into());
        self
    }

    /// 禁用态（opacity .45、不可点、cursor default）。对齐 `.btn[disabled]`。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 点击回调。签名与 `div().on_click` / `cx.listener` 一致（末参是 `&mut App`）。
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

/// 转发 `Styled`：调用方链上的 `.w_full()`/`.px()`/`.rounded_full()` 等落到 `self.style`，
/// render 末尾经 `refine_style` 套用，**覆盖**控件默认（如 src 段控 pill 改 rounded_full）。
impl Styled for Btn {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Btn {
    fn render(mut self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        // 变体三件套：(底, 边, 字) + hover 底。border 永远 1px（ghost 用透明边占位，
        // 保证与有边框按钮等高不跳动）。
        let (bg, border_color, fg, hover_bg) = match self.variant {
            Variant::Default => (
                theme.background,
                theme.border,
                theme.foreground,
                theme.secondary,
            ),
            Variant::Primary => (
                theme.primary,
                theme.primary,
                theme.primary_foreground,
                theme.primary_hover,
            ),
            Variant::Ghost => (
                gpui::transparent_black(),
                gpui::transparent_black(),
                theme.foreground,
                theme.secondary,
            ),
            // danger：用 danger 实底色推导「红字 + 红边 + 红浅底 hover」三件套，
            // 与 style::soft_tint 同源（破坏性操作的统一视觉），随明暗主题翻转。
            Variant::Danger => {
                let tint = style::soft_tint(theme.danger);
                (gpui::transparent_black(), tint.border, tint.fg, tint.bg)
            }
        };
        let (px_x, px_y, ts) = self.size.metrics();
        let disabled = self.disabled;

        // 变体前景色 / 字号注入 `self.style.text`（调用方没设才填）。
        //
        // 关键坑：`gpui::StyleRefinement.text` 字段**没标 `#[refineable]`**（gpui style.rs），
        // 故 `refine_style` 对它是**整体替换**而非字段合并——若 render 里用 `.text_color(fg)`
        // / `.text_size()` 链设值（落到本元素的 `text` 段），调用方一旦链了 `.font_family(mono)`
        // （也落到 `self.style.text`），refine 会拿调用方那段 `{font_family, color:None, size:None}`
        // **整段覆盖**掉变体白字 + 字号 → primary 深底继承环境深色前景 = 黑底黑字（nchip bug）。
        // 解法：把变体 fg/ts 直接并进**同一个** `self.style.text`，与调用方 font_family 共存，
        // 只在调用方未显式设置时填，调用方仍可 `.text_color(...)` 覆盖。
        // `self.style.text` 是 `Option<TextStyleRefinement>`（非 refineable 字段，整体替换）；
        // 取内层（无则建默认），只在调用方未设时填变体 fg/ts，使二者与 font_family 共存于同段。
        let text = self.style.text.get_or_insert_with(Default::default);
        if text.color.is_none() {
            text.color = Some(fg);
        }
        if text.font_size.is_none() {
            text.font_size = Some(px(ts).into());
        }

        h_flex()
            .id(self.id)
            .flex_shrink_0()
            .gap(px(6.)) // my.html .btn gap:6px
            .items_center()
            .justify_center()
            .px(px(px_x))
            .py(px(px_y))
            .rounded(px(style::radius::MD)) // --r-md
            .border_1()
            .border_color(border_color)
            .bg(bg)
            .when_some(self.icon, |el, path| {
                el.child(Icon::empty().path(path).size(px(style::dims::ICON_XS)))
            })
            .when_some(self.label, |el, label| el.child(label))
            // 禁用：半透明、不可点；否则 hover 变底 + 接 click。
            .when(disabled, |el| el.opacity(0.45).cursor_default())
            .when(!disabled, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    // 按下反馈：整体轻微压暗（opacity 0.82），制造「按实」的即时触感。
                    // gpui 无元素级 scale，故用 opacity 模拟 my.html 里按钮 :active 的下沉感。
                    .active(|s| s.opacity(0.82))
                    .when_some(self.on_click, |el, handler| el.on_click(handler))
            })
            // 调用方覆盖最后套用（w_full / 自定义 px / rounded_full / text 段已并入变体 fg+ts …）。
            .refine_style(&self.style)
    }
}
