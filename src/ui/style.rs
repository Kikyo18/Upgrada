//! 设计 token 映射层 —— 把 `design/my.html` 的设计系统翻译成 Rust 侧可复用的常量与
//! helper，作为 UI 代码里**唯一的真相源**。规范全文见 `design/STYLE-GUIDE.md`。
//!
//! 为什么需要这一层：`my.html` 有一套严谨的设计系统（语义色的「实底/浅底/深字」三件套、
//! 分级灰、刻度化的圆角/字号/间距），但 gpui-component 0.5.1 的主题只暴露了其中一部分
//! token。缺口若各处即兴补（这里 `info.opacity(0.12)`、那里 `color.opacity(0.12)`、
//! 另一处 `magenta_light`），同一件事就会出现三种写法 → 视觉漂移。本模块把这些缺口
//! 一次性钉死成一种写法，后续所有视图都从这里取。
//!
//! 铁律：
//! - **不要再写 `gpui::rgb(0x……)` 硬编码颜色**（暗色模式会错）。颜色一律走 `cx.theme()`
//!   或本模块的 helper。
//! - 语义浅底块（提示框 / 解析预览 / field-note）一律用 [`soft_tint`]，不要再手写 opacity。
//! - 第三级弱灰（HTML 的 `--faint-fg`，元数据/占位/时间戳）用 [`faint`]，别塌缩成
//!   `muted_foreground`（那是第二级，会丢层次）。

use gpui::Hsla;
use gpui_component::Theme;

/// 语义浅底「三件套」：软底 + 描边 + 文字色。
///
/// 对应 HTML 的 `--{sem}-bg` / `--{sem}-fg` 模式（如 `--info-bg` 浅蓝底 + `--info-fg`
/// 深蓝字）。gpui-component 0.5.1 只给了实底语义色（`info`/`success`/…）和孤零零的
/// `magenta_light`，没有成套的 `*_light` 浅底。用实底色按固定 alpha 推导浅底/描边，
/// 既贴合设计、又能跟随明暗主题自动翻转（比 theme.json 里两模式相同的 `*_light` 更对）。
#[derive(Clone, Copy, Debug)]
pub struct SoftTint {
    /// 软底背景（实底语义色 @ 12% alpha）。
    pub bg: Hsla,
    /// 描边（实底语义色 @ 28% alpha）。
    pub border: Hsla,
    /// 前景文字 / 图标（实底语义色本身）。
    pub fg: Hsla,
}

/// 软底背景的标准透明度。
pub const SOFT_TINT_BG_ALPHA: f32 = 0.12;
/// 软底描边的标准透明度。
pub const SOFT_TINT_BORDER_ALPHA: f32 = 0.28;

/// 由一个语义实底色（`theme.info` / `theme.success` / `theme.warning` / `theme.danger`）
/// 推导出浅底块的「三件套」。
///
/// 用法（提示框 / 解析预览 / field-note 等浅底容器统一这么写）：
/// ```ignore
/// let t = style::soft_tint(cx.theme().info);
/// div().bg(t.bg).border_1().border_color(t.border).text_color(t.fg)
/// ```
pub fn soft_tint(color: Hsla) -> SoftTint {
    SoftTint {
        bg: color.opacity(SOFT_TINT_BG_ALPHA),
        border: color.opacity(SOFT_TINT_BORDER_ALPHA),
        fg: color,
    }
}

/// 第三级弱灰（HTML 的 `--faint-fg`，浅色 `#999`）。
///
/// 比 `muted_foreground`（第二级）更弱一档，用于：路径/版本等元数据、占位提示、
/// 时间戳、「从未 / 暂无」等空态文案。由 `muted_foreground` 降透明度得到，随主题翻转。
pub fn faint(theme: &Theme) -> Hsla {
    theme.muted_foreground.opacity(0.65)
}

/// 「当前版本行」等极淡语义高亮底（HTML 的 `color-mix(success 6%)`）。
/// 比 [`soft_tint`] 的底还淡，用于成行的状态强调而非独立色块。
pub fn wash(color: Hsla) -> Hsla {
    color.opacity(0.06)
}

/// 尺寸刻度 —— 对齐 `my.html` 里反复出现的「魔法像素」。
///
/// 这些是**不随字号缩放的固定值**（图标边长、控件高度、卡宽、chip 内边距）。
/// 与之相对：文字、随内容呼吸的内外边距应优先用 gpui 的 rem 刻度（`text_sm`/`p_2`/
/// `gap_2`…，跟随 `theme.font_size=13px` 统一缩放）。何时用谁见 STYLE-GUIDE「间距与尺寸」。
pub mod dims {
    /// 图标：内联小图标（chip / hint / 段控内），HTML `.ic.xs`。
    pub const ICON_XS: f32 = 14.;
    /// 图标：标准操作图标（菜单项 / 按钮 / 导航值），HTML `.ic.sm`。
    pub const ICON_SM: f32 = 16.;
    /// 图标：左侧导航主图标，HTML `.ic`。
    pub const ICON_NAV: f32 = 24.;
    /// 图标：Logo 块内图标。
    pub const ICON_LOGO: f32 = 26.;

    /// 控件高度：行内小按钮 / kebab / 段控段（HTML `.kebab` 28×28、`.seg2 button`）。
    pub const CONTROL_SM: f32 = 28.;
    /// 控件高度：工具栏图标按钮（HTML `.icon-btn` 30×30）。
    pub const CONTROL_MD: f32 = 30.;

    /// ⋯ 高级卡固定宽度（HTML `.popover` 320px）。
    pub const CARD_W: f32 = 320.;
    /// 居中编辑模态宽度（HTML `.edit-dlg` 540px）。
    pub const MODAL_W: f32 = 540.;
    /// 全文日志对话框宽度（HTML `.dlg` 560px）。
    pub const DIALOG_W: f32 = 560.;

    /// 左侧导航栏宽度（HTML `.rail` 88px）。
    pub const RAIL_W: f32 = 88.;
    /// 导航条目宽 / 高（HTML `.navitem` 64×60，本项目取 64 高便于 pill 对齐）。
    pub const NAV_ITEM_W: f32 = 64.;
}

/// 圆角刻度 —— 对齐 HTML 的 `--r-sm/md/lg/xl`。
///
/// 主题已把 `theme.radius=8px`（≈ `--r-md`）、`theme.radius_lg=12px`（`--r-lg`）填好，
/// 一般元素/大容器**优先用 `theme.radius` / `theme.radius_lg`**。这里补 HTML 另两档：
/// 更小的内嵌元素（`--r-sm`）、对话框级（`--r-xl`）。
pub mod radius {
    /// HTML `--r-sm`：段控内的激活块、返回键等小内嵌元素。
    pub const SM: f32 = 6.;
    /// HTML `--r-md`：通用按钮/输入/卡片（= `theme.radius`，列在此处仅为对照）。
    pub const MD: f32 = 8.;
    /// HTML `--r-lg`：弹层/菜单/大卡（= `theme.radius_lg`）。
    pub const LG: f32 = 12.;
    /// HTML `--r-xl`：对话框/模态最外层。
    pub const XL: f32 = 14.;
    /// 药丸/胶囊（chip、源段控 pill、状态点容器），足够大以保证半圆端。
    pub const PILL: f32 = 9999.;
}

/// 表格刻度 —— 路线 B 手搓 div 表格（不用 gpui-component `Table`）的固定尺寸，
/// 对齐 `my.html` 的 `<table>` / `thead th` / `tbody td`。
///
/// 为什么手搓：内置 `Table` 的行高只能从 `Size` 枚举四选一（26/30/32/40px）、单元
/// 内边距跟着 `Size` 走，对不上 my.html 的 `padding:11px 14px`。详见 STYLE-GUIDE「表格」。
pub mod table {
    /// 表头单元上下内边距（HTML `thead th` 9px）。
    pub const HEAD_PY: f32 = 9.;
    /// 单元左右内边距（HTML `td/th` 14px）。
    pub const CELL_PX: f32 = 14.;
    /// 数据行上下内边距（HTML `tbody td` 11px）。
    pub const ROW_PY: f32 = 11.;
    /// 选中行（弹卡/右键命中）左侧强调竖条宽度（HTML `.ctx-row` `inset 2px info`）。
    pub const ACTIVE_BAR_W: f32 = 2.;

    /// 列宽（px）。**全为定宽**（单列调整模型，工具列也可拖）。
    /// 顺序：工具 / 来源 / 版本 / 状态 / 上次检查 / 操作。
    /// 运行时拖拽改宽时复制进 `ToolTableDelegate.col_w`（会话内可变，不持久化）；
    /// 列总宽 < 可视区时末尾 flex 充填位补白、> 可视区时横向滚动。
    pub const COL_W: [f32; 6] = [220., 90., 130., 160., 150., 128.];
    /// 工具列（flex_1）的最小宽度，避免窄窗口下挤没。
    pub const COL_TOOL_MIN: f32 = 180.;
    /// 列宽拖拽的最小值，防止把列拖到 0 宽看不见。
    pub const MIN_COL_W: f32 = 60.;
}

/// 右键上下文菜单刻度 —— 路线 B 自绘 `.ctxmenu`（不用 gpui-component `PopupMenu`），
/// 对齐 `my.html` 的 `.ctxmenu`。
pub mod ctxmenu {
    /// 菜单最小宽度（HTML `min-width:230px`）。
    pub const MIN_W: f32 = 230.;
    /// 菜单外层 padding（HTML 5px）。
    pub const PAD: f32 = 5.;
    /// 菜单项内边距：上下 7 / 左右 9（HTML `.ci` `padding:7px 9px`）。
    pub const ITEM_PY: f32 = 7.;
    pub const ITEM_PX: f32 = 9.;
    /// 菜单项前导图标列宽（HTML grid `18px 1fr auto` 的首列）。
    pub const LEAD_W: f32 = 18.;
    /// 防溢出留边（HTML 把菜单 clamp 在 winbody 内，留 6px）。
    pub const EDGE_PAD: f32 = 6.;
}

/// 字号刻度 —— `my.html` 的细分字号（10 / 10.5 / 11 / 12 / 12.5 / 13px…）比 gpui 的
/// rem 档（`text_xs≈9.75`、`text_sm≈11.4`、`text_base=13`）更密。
///
/// 规则：**优先用 gpui 语义档**（`text_xs/sm/base/lg`，随主题缩放、最省心）；只有当
/// 设计明确需要档与档之间的精确值（如 chip 的 10px、meta 的 10.5px）时，才用这里的
/// `px()` 字面量。详见 STYLE-GUIDE「字号」对照表。
pub mod font {
    /// chip / tag-mini 文字（HTML 多处 10–11px）。
    pub const CHIP: f32 = 11.;
    /// 极小标注：probe 方式芯片、exe 体积等（HTML 10.5px）。
    pub const MICRO: f32 = 10.5;
    /// tag-mini 徽标（HTML 10px）。
    pub const BADGE: f32 = 10.;
    /// 整页 section 标题（HTML `.sec-h` 16px / 600 / letter-spacing -.01em）。
    pub const SEC_H: f32 = 16.;
    /// 整页标题（HTML `.page-title` 23px / 600）。
    pub const PAGE_TITLE: f32 = 23.;
}
