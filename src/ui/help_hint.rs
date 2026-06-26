//! 即时 `?` 帮助提示。
//!
//! 这是项目级的帮助提示控件：显式 `?` 表示用户主动要解释，所以必须 0 延迟显示。
//! 普通按钮提示仍可使用 GPUI / gpui-component 的默认 tooltip 行为。
//!
//! **置顶要点（gpui paint 序）**：gpui `Style::paint` 把 **border 画在子元素之后**
//! （`style.rs`：先 background → continuation(children) → border quad）。所以**祖先容器的
//! border 会盖在其子孙之上**。气泡若内联在带 `border_t` 的行里（如「测试版通道」行的分割线）
//! 或卡片里，就会被这些边框线盖住——这正是「提示被分割线/右边框遮挡」的根因。
//! 故本控件**只渲染 `?` 钮并测量其 bounds**（canvas 回写宿主），气泡交由宿主（⋯ 卡）作为
//! **卡片根最后一个子元素**渲染（见 `tool_card`），从而画在所有内容与边框之上。

use crate::ui::style;
use gpui::*;
use gpui_component::{ActiveTheme, h_flex};

/// 提示气泡相对 `?` 的展开方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpHintPlacement {
    /// 气泡向左展开，右边缘对齐 `?`。
    OpenLeft,
    /// 气泡向右展开，左边缘对齐 `?`。
    OpenRight,
}

/// 当前激活（hover 中）的帮助提示的展示信息。气泡的位置另由宿主用测量到的 `?` bounds 计算。
#[derive(Debug, Clone)]
pub struct ActiveHint {
    pub key: &'static str,
    pub text: &'static str,
    pub placement: HelpHintPlacement,
}

/// 宿主视图需实现的状态访问：当前激活提示 + 各 `?` 的测量 bounds（窗口坐标）。
///
/// 状态由宿主持有，本模块只负责 `?` 的渲染/测量/hover 翻转；气泡渲染在宿主里集中完成。
pub trait HelpHintHost {
    fn active_hint(&self) -> Option<ActiveHint>;
    fn set_active_hint(&mut self, hint: Option<ActiveHint>);
    /// 记录某个 `?` 的窗口坐标 bounds（canvas 测量回写，不触发 notify）。
    fn set_hint_bounds(&mut self, key: &'static str, bounds: Bounds<Pixels>);
    /// 取某个 `?` 的已测 bounds。
    fn hint_bounds(&self, key: &str) -> Option<Bounds<Pixels>>;
}

/// 渲染一个 0 延迟的 `?` 帮助提示钮（**不含气泡**，气泡由宿主置顶渲染）。
///
/// `?` 内挂一个 `canvas` 在 prepaint 时把自身窗口 bounds 回写宿主（与 gpui-component
/// Popover 记录 trigger_bounds 同款手法），供宿主据此定位气泡。hover 翻 `active_hint`。
pub fn help_hint<V>(
    _host: &V,
    key: &'static str,
    text: &'static str,
    placement: HelpHintPlacement,
    cx: &mut Context<V>,
) -> impl IntoElement
where
    V: HelpHintHost + 'static,
{
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let foreground = theme.foreground;
    let hover_bg = theme.secondary;
    let border = theme.border;

    let entity = cx.entity();

    // `?` 圆钮：对齐 my.html `.qmark`——15px、1px 描边圆形、10px 粗体、muted 字；
    // hover 时换 secondary 底、fg 字、muted_fg 描边。
    h_flex()
        .id(SharedString::from(format!("help-hint-{key}")))
        .relative()
        .flex_shrink_0()
        .size(px(15.))
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(border)
        .text_size(px(style::font::PX_10))
        .font_weight(FontWeight::BOLD)
        .text_color(muted)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(foreground).border_color(muted))
        .child("?")
        // 测量 `?` 的窗口 bounds 回写宿主（prepaint 阶段，不 notify，避免回流）。
        .child(
            canvas(
                move |bounds, _, cx| {
                    // 仅当 bounds 变化时回写并 notify：首次测得即触发一次重渲染（让气泡能据此定位
                    // 出现），之后稳定不变则不再 notify，避免每帧回流死循环。
                    entity.update(cx, |host, cx| {
                        if host.hint_bounds(key) != Some(bounds) {
                            host.set_hint_bounds(key, bounds);
                            cx.notify();
                        }
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .on_hover(cx.listener(move |this, hovered: &bool, _w, cx| {
            if *hovered {
                this.set_active_hint(Some(ActiveHint {
                    key,
                    text,
                    placement,
                }));
            } else if this.active_hint().map(|h| h.key) == Some(key) {
                this.set_active_hint(None);
            }
            cx.notify();
        }))
}

/// 提示气泡本体（对齐 my.html `.qtip`——**反相**配色：fg 底 / bg 字，11.5px、行高 1.5、
/// 内边距 7/10、radius 8、阴影，固定 212 宽）。宿主置顶渲染时复用此函数（统一规范）。
pub fn tip_bubble(text: &'static str, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .w(px(212.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(8.))
        .bg(theme.foreground)
        .text_color(theme.background)
        .shadow_md()
        .text_size(px(style::font::PX_11))
        .line_height(relative(1.5))
        .child(text)
}
