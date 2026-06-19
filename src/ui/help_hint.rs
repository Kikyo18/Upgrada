//! 即时 `?` 帮助提示。
//!
//! 这是项目级的帮助提示控件：显式 `?` 表示用户主动要解释，所以必须 0 延迟显示。
//! 普通按钮提示仍可使用 GPUI / gpui-component 的默认 tooltip 行为。

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::{ActiveTheme, h_flex};

/// 管理当前显示的帮助提示。
///
/// 状态由宿主视图持有，避免 `HelpHint` 自建子视图状态；这样调用方只需要实现一对
/// getter/setter，提示样式、hover 行为和定位都集中在本模块里。
pub trait HelpHintHost {
    fn active_help_hint(&self) -> Option<&'static str>;
    fn set_active_help_hint(&mut self, key: Option<&'static str>);
}

/// 提示气泡相对 `?` 的展开方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpHintPlacement {
    /// 气泡向左展开，右边缘对齐 `?`。
    OpenLeft,
    /// 气泡向右展开，左边缘对齐 `?`。
    OpenRight,
}

/// 渲染一个 0 延迟的 `?` 帮助提示。
///
/// 不使用 GPUI 默认 tooltip 方法，因为内核固定 `TOOLTIP_SHOW_DELAY = 500ms`。这里用
/// `on_hover` 直接翻宿主状态，并用绝对定位气泡避免挤动周围布局。
pub fn help_hint<V>(
    host: &V,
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
    let hover_bg = theme.secondary;
    let popover = theme.popover;
    let popover_fg = theme.popover_foreground;
    let border = theme.border;
    let show = host.active_help_hint() == Some(key);
    let open_left = placement == HelpHintPlacement::OpenLeft;

    h_flex()
        .id(SharedString::from(format!("help-hint-{key}")))
        .relative()
        .flex_shrink_0()
        .size(px(16.))
        .items_center()
        .justify_center()
        .rounded_full()
        .text_xs()
        .text_color(muted)
        .hover(move |s| s.bg(hover_bg))
        .child("?")
        .on_hover(cx.listener(move |this, hovered: &bool, _w, cx| {
            if *hovered {
                this.set_active_help_hint(Some(key));
            } else if this.active_help_hint() == Some(key) {
                this.set_active_help_hint(None);
            }
            cx.notify();
        }))
        .when(show, |this| {
            this.child(
                div()
                    .absolute()
                    .bottom(px(20.))
                    .when(open_left, |d| d.right(px(0.)))
                    .when(!open_left, |d| d.left(px(0.)))
                    .w(px(200.))
                    .p_2()
                    .rounded_md()
                    .bg(popover)
                    .text_color(popover_fg)
                    .border_1()
                    .border_color(border)
                    .shadow_md()
                    .text_xs()
                    .child(text),
            )
        })
}
