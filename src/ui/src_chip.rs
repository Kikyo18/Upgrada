//! 来源标签工厂 —— 把 `design/my.html` 的 `.src-chip` 与 `.esrc button` 两种来源标签
//! 统一到一个构造点，避免各处手抄 `Tag::secondary()...` 造成样式漂移。
//!
//! ## 为什么不用 gpui-component 的 `Tag`
//!
//! `Tag::secondary()` 在 `render` 末尾（`tag.rs:241/262`）把 `text_color` 强塞成
//! `secondary_foreground`（近黑 `#171717`），与设计稿 `.src-chip` 的 `--muted-fg`
//! （灰 `#737373`）对不上；调用方再 `.bg(transparent_black())` 又会把唯一的浅灰底抹掉，
//! 凑出一堆覆盖战。直接用 `div()` 逐属性翻译 CSS 更干净、也更贴合 `btn.rs` 的自绘范式。
//!
//! ## 返回 `Div`（而非裸 `impl IntoElement`）
//!
//! `Div` 既 `impl IntoElement`（能塞进 `.child()`）**又** `impl Styled`，调用方仍可继续链
//! `.id().on_click()` 等覆盖——所以展示态直接用，选择态以后接点击只在调用处补链即可。
//!
//! ## 两种变体对照（逐条对照 my.html + theme.json）
//!
//! | 属性     | `.src-chip`（Display）           | `.esrc button`（Selector）                       |
//! |----------|----------------------------------|--------------------------------------------------|
//! | 字号     | LABEL 11                         | SECONDARY 12                                     |
//! | 内边距   | 2·8                              | 6·12 + gap 6（图标位）                           |
//! | 圆角     | rounded_full                     | rounded_full                                     |
//! | 背景     | secondary                        | active→primary / 否→background                   |
//! | 文字     | muted_foreground                 | active→primary_foreground / 否→muted_foreground  |
//! | 边框     | border                           | active→primary / 否→border                       |
//! | 图标     | 无                               | github/gitlab/gitee=box / 网站=link / 手动=无     |
//! | 占位     | —                                | soon→opacity(.5) + 「即将」(soft_tint(warning))  |

use gpui::{App, Div, Hsla, ParentElement, SharedString, Styled, div, px};
use gpui_component::{ActiveTheme, Icon, h_flex};

use crate::ui::style::{dims, font, radius, soft_tint};

/// 来源标签变体。
#[derive(Clone, Copy)]
pub enum SrcChipVariant {
    /// 纯展示药丸（my.html `.src-chip`：浅灰底 + 灰字 + 11px，无图标、无交互态）。
    /// 用于：表格「来源」列、kebab 卡头、编辑模态头。
    Display,
    /// 源选择段控里的按钮（my.html `.esrc button`：带图标、active/soon 多态）。
    /// 用于：编辑表单「更新源」段控。
    Selector {
        /// 是否激活（`.on`：primary 实底 + 白字 + primary 描边）。
        active: bool,
        /// 是否占位未接通（`.soon`：半透明 + warning 软底「即将」角标）。
        soon: bool,
        /// 前导图标 SVG 路径（`icons/box.svg` 等）；`None` 则不画（如「手动」）。
        icon: Option<&'static str>,
        /// **入场上色进度** 0..1：1=本色；<1 时把 pill 的底色/描边/文字 `lerp_rgb` 向卡背景色融
        /// （`active` 态的近黑 primary 底正是模态进场「分层浮现」的主角，融色令其随整卡同步淡入而不抢跑）。
        /// 非模态调用（表格/卡头的 `Display` 变体）不涉及，恒传 1.0 即原样。
        fill: f32,
    },
}

/// 构造一个来源标签。返回 `Div`（`Styled` + `IntoElement`），调用方可继续链覆盖。
///
/// 例：
/// ```ignore
/// // 展示态
/// src_chip(tool.source.kind_label(), SrcChipVariant::Display, cx)
/// // 选择态（GitHub，激活，带 box 图标）
/// src_chip("GitHub", SrcChipVariant::Selector { active: true, soon: false, icon: Some("icons/box.svg") }, cx)
/// ```
pub fn src_chip(label: impl Into<SharedString>, variant: SrcChipVariant, cx: &App) -> Div {
    let theme = cx.theme();
    let label: SharedString = label.into();

    match variant {
        SrcChipVariant::Display => {
            display_chip(label, theme.border, theme.secondary, theme.muted_foreground)
        }
        SrcChipVariant::Selector {
            active,
            soon,
            icon,
            fill,
        } => selector_pill(label, active, soon, icon, fill, cx),
    }
}

/// `.src-chip`：浅灰底 + 灰字 + 1px 描边 + 胶囊圆角 + 11px，纯文字、无图标。
///
/// 行高取 `1.3`（非 `1.0`）：HTML `.src-chip` 靠默认行高(~1.4)撑出协调胶囊高度，若收紧到
/// `1.0` 则行盒贴字号(11px)、叠上薄竖距后盒子被压扁。`1.3` + `CHIP_PY=3` 还原 ≈20px 舒展高度。
/// chip 作为 flex item 居中靠 `items_center`，与行高解耦——加高行盒只影响盒高、不破坏垂直居中。
fn display_chip(label: SharedString, border: Hsla, bg: Hsla, fg: Hsla) -> Div {
    h_flex()
        .items_center()
        .px(px(dims::CHIP_PX))
        .py(px(dims::CHIP_PY))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(font::PX_11))
        .line_height(gpui::relative(1.3))
        .child(label)
}

/// `.esrc button`：带可选图标、active/soon 多态的源选择 pill。
///
/// `fill` 是「色块上色进度」0..1（编辑模态进出场动画用）：所有色（底/描边/字）按 fill 做 **alpha
/// 淡入**——fill=0 整 pill 全透明、不画任何像素（卡白底单层透出、与卡面逐像素相等、不分层），
/// fill=1 恢复本色。非动画场景调用方传 1.0 即原样。见 root_view `card_fill_color` 头注。
fn selector_pill(
    label: SharedString,
    active: bool,
    soon: bool,
    icon: Option<&'static str>,
    fill: f32,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let (bg, border_color, fg) = if active {
        (theme.primary, theme.primary, theme.primary_foreground)
    } else {
        (theme.background, theme.border, theme.muted_foreground)
    };
    // 按上色进度对三色做 **alpha 淡入**（而非向卡背景色 lerp）：fill=0 时整 pill 全透明、不画任何
    // 像素 → 卡白底单层透出、与卡面逐像素相等（不分层）；fill=1 恢复本色。改 alpha 是因为「向白 lerp」
    // 出的是不透明色，叠在卡白底上、二者又各被整卡 opacity 乘一遍 → 块区域有效不透明度 2p-p²>p、
    // 比卡面更实而浮出矩形（见 root_view `card_fill_color` 头注）。
    let f = fill.clamp(0.0, 1.0);
    let fade = |c: Hsla| c.opacity(f);
    let (bg, border_color, fg) = (fade(bg), fade(border_color), fade(fg));

    let mut pill = h_flex()
        .items_center()
        .gap(px(dims::SRC_PILL_GAP))
        .px(px(dims::SRC_PILL_PX))
        .py(px(dims::SRC_PILL_PY))
        .rounded_full()
        .border_1()
        .border_color(border_color)
        .bg(bg)
        .text_color(fg)
        .text_size(px(font::PX_12_5));

    // `.on` 激活态加粗（对齐 `.esrc button.on{font-weight:500}`）。
    if active {
        pill = pill.font_weight(gpui::FontWeight::MEDIUM);
    }

    // 前导图标（颜色随容器 text_color，primary 态自动白）。
    if let Some(path) = icon {
        pill = pill.child(Icon::empty().path(path).size(px(dims::ICON_XS)));
    }

    pill = pill.child(label);

    // `.soon`：半透明 + warning 软底「即将」角标。角标底/字也按 fill 做 alpha 淡入，随整 pill 同步。
    if soon {
        let warn = soft_tint(theme.warning);
        pill = pill.opacity(0.5).child(
            div()
                .px(px(4.))
                .text_size(px(font::PX_9))
                .rounded(px(radius::SM))
                .bg(fade(warn.bg))
                .text_color(fade(warn.fg))
                .child("即将"),
        );
    }

    pill
}
