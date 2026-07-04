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

use gpui::{Hsla, Rgba};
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

/// 两色在 **RGB 空间**线性插值（`t=0`→`a`，`t=1`→`b`，alpha 一并插值）。
///
/// 用 RGB 而非 HSLA 插值，是为了避免色相环绕行——例如灰→蓝走 HSLA 会经过「灰→绿→蓝」，
/// RGB 空间则直奔目标色。gpui 内部色为 HSLA，故先 `to_rgb()` 插值再转回。
///
/// 用途：grip pill 的灰→蓝进度条、编辑模态退场时黑源 pill 融向白卡背景等「逐帧混色」场景。
pub fn lerp_rgb(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let rgba_a = a.to_rgb();
    let rgba_b = b.to_rgb();
    let r = rgba_a.r + (rgba_b.r - rgba_a.r) * t;
    let g = rgba_a.g + (rgba_b.g - rgba_a.g) * t;
    let b_val = rgba_a.b + (rgba_b.b - rgba_a.b) * t;
    let alpha = a.a + (b.a - a.a) * t;
    Hsla::from(Rgba {
        r,
        g,
        b: b_val,
        a: alpha,
    })
}

/// 尺寸刻度 —— 对齐 `my.html` 里反复出现的「魔法像素」。
///
/// 这些是**不随字号缩放的固定值**（图标边长、控件高度、卡宽、chip 内边距）。
/// 与之相对：文字、随内容呼吸的内外边距应优先用 gpui 的 rem 刻度（`text_sm`/`p_2`/
/// `gap_2`…，跟随 `theme.font_size=13px` 统一缩放）。何时用谁见 STYLE-GUIDE「间距与尺寸」。
pub mod dims {
    /// 图标：超小内联图标（外链 ext / 版本箭头 arrow / win-mark box 等紧凑场景）。
    pub const ICON_2XS: f32 = 12.;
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
    /// 居中编辑模态对话框宽度（HTML `.edit-dlg` 540px）。
    pub const MODAL_W: f32 = 540.;
    /// 模态对话框 chrome 三段（头部 / 表单主体 / 底部按钮）的统一内边距。
    ///
    /// 这是「模态四周留白」的**唯一真相源**：三段都引用它，保证上、下、左、右一圈留白
    /// 一致、不再各写裸 `p_4`。取 21px（比旧的 `p_4`≈17px 略宽，观感更舒展），仍明显大于
    /// 内部色块的 `p_3`（≈13px），外层 chrome 与内嵌块的层级因此更清楚。
    /// 与 `CHIP_PX` / `table::CELL_PX` 同属「设计要求精确值、跨多处复用」的固定 px 内距族。
    pub const MODAL_PAD: f32 = 21.;
    /// 全文日志对话框宽度（HTML `.dlg` 560px）。
    pub const DIALOG_W: f32 = 560.;
    /// 设置页字段选择器（默认目录 / 时区下拉）统一宽度。
    pub const SETTINGS_SELECT_W: f32 = 280.;
    /// 描述表（关于页 `.dl`：本机信息 / 版本信息）最大宽度。语义独立，
    /// 数值虽与 `DIALOG_W` 同为 560 但不复用——二者设计意图不同，避免误绑。
    pub const DL_MAX_W: f32 = 560.;

    /// 左侧导航栏宽度（HTML `.rail` 88px）。
    pub const RAIL_W: f32 = 88.;
    /// 导航条目宽 / 高（HTML `.navitem` 64×60，本项目取 64 高便于 pill 对齐）。
    pub const NAV_ITEM_W: f32 = 64.;
    /// 导航条目高度（取 64，与 `NAV_ITEM_W` 同值便于 pill 居中对齐）。
    pub const NAV_ITEM_H: f32 = 64.;
    /// 导航条目之间的纵向间距。`NAV_ITEM_H + NAV_GAP` 即相邻项中心间距（pill 滑动步进）。
    pub const NAV_GAP: f32 = 8.;
    /// 左侧 Logo 圆角方块边长。
    pub const LOGO_BOX: f32 = 48.;
    /// 左侧 Logo 方块与导航列表之间的间距。之前由父级 gap + Logo mb 两处叠加，统一到一处。
    pub const LOGO_NAV_GAP: f32 = 16.;

    /// 展示 chip 内边距（HTML `.src-chip` padding 2·8）。
    /// 竖距取 3（>HTML 字面 2）：HTML 里 chip 靠默认行高(~1.4)自然撑高，而本实现把行盒收紧到
    /// `line_height(1.3)`（见 src_chip::display_chip）——补 1px 竖距把胶囊高度还原到设计稿在
    /// 浏览器里的真实观感（≈20px），避免「字几乎贴边、盒子压扁」。
    pub const CHIP_PX: f32 = 8.;
    pub const CHIP_PY: f32 = 3.;
    /// 源选择 pill 内边距（HTML `.esrc button` padding 6·12）。
    pub const SRC_PILL_PX: f32 = 12.;
    pub const SRC_PILL_PY: f32 = 6.;
    /// 源选择 pill 图标与文字间距（HTML `.esrc button` gap 6）。
    pub const SRC_PILL_GAP: f32 = 6.;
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
    /// HTML `--r-xl`：模态对话框最外层。
    pub const XL: f32 = 14.;
}

/// 左侧导航角标的几何规格。
///
/// `top/right` 是相对单个导航项右上角的偏移，`size/radius` 控制角标外形，
/// `show_num` 决定是否显示更新数量。把这些值收成命名规格，是为了避免在渲染里看见
/// `(2., 3., 16., 9999., true)` 这类无法自解释的裸 tuple。
#[derive(Clone, Copy, Debug)]
pub struct NavBadgeMetrics {
    pub top: f32,
    pub right: f32,
    pub size: f32,
    pub radius: f32,
    pub show_num: bool,
}

/// 左侧导航更新角标规格。三种样式都是同一个角标位置的不同外观。
pub mod nav_badge {
    use super::{NavBadgeMetrics, radius};

    /// 默认「卫星浮标」：显示数字的圆形角标。
    pub const SAT: NavBadgeMetrics = NavBadgeMetrics {
        top: 2.,
        right: 3.,
        size: 16.,
        radius: 9999.,
        show_num: true,
    };

    /// 方形角标：显示数字，外形更接近小方块；圆角复用小内嵌元素档，避免另起 5px 孤值。
    pub const SQUARE: NavBadgeMetrics = NavBadgeMetrics {
        top: 2.,
        right: 5.,
        size: 14.,
        radius: radius::SM,
        show_num: true,
    };

    /// 圆点角标：只提示有更新，不显示数字。
    pub const DOT: NavBadgeMetrics = NavBadgeMetrics {
        top: 5.,
        right: 9.,
        size: 9.,
        radius: 9999.,
        show_num: false,
    };

    /// 按配置名取角标规格；未知配置回退到默认卫星浮标。
    pub fn metrics(style: &str) -> NavBadgeMetrics {
        match style {
            "square" => SQUARE,
            "dot" => DOT,
            _ => SAT,
        }
    }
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
    /// 列宽拖拽 grip 握把竖条宽度（基态/光圈/主体三层共用同一根 3px 竖条）。
    pub const GRIP_BAR_W: f32 = 3.;

    /// 列宽（px）。**全为定宽**（单列调整模型，工具列也可拖）。
    /// 顺序：工具 / 来源 / 版本 / 状态 / 上次检查 / 操作。
    /// 运行时拖拽改宽时复制进 `ToolTableDelegate.col_w`（会话内可变，不持久化）；
    /// 列总宽 < 可视区时末尾 flex 充填位补白、> 可视区时横向滚动。
    pub const COL_W: [f32; 6] = [220., 90., 210., 160., 150., 128.];
    /// 工具列（flex_1）的最小宽度，避免窄窗口下挤没。
    pub const COL_TOOL_MIN: f32 = 180.;
    /// 每列拖拽的最小宽度（px）。顺序：工具 / 来源 / 版本 / 状态 / 上次检查 / 操作。
    ///
    /// 旧版用单一全局 `MIN_COL_W=60` 夹所有列，但 60 减去单元格左右内距（`CELL_PX`×2=28）
    /// 只剩 32px 给内容 → "GitHub" chip、版本号等装不下而溢出到邻列。各列内容宽度不同，
    /// 本就不该共用一个下限。这里按「该列内容最小宽 + 28 内距」分别取值，拖到最窄正好
    /// 卡在内容不溢出处；再配合单元格 `overflow_hidden` 裁剪兜底（动态超长内容也只在本格内裁掉）。
    pub const COL_MIN_W: [f32; 6] = [120., 92., 112., 108., 84., 112.];
}

/// 库页目录列表（`.dirlist` / `.dirrow`）刻度 —— 唯一真相源。
///
/// 它**不是** `table` 那种多列网格，而是双行卡片式行（名称 + 路径/描述），故自成一套刻度，
/// 不复用 `table::*`。集中钉死避免数值散落在 `render_library_page` 内联漂移。
///
/// **等高保证**：每行强制 `min_h = ROW_MIN_H`，路径/描述用确定性 `line_height` 并各自单行
/// 截断——无论有无描述、描述多长，所有行渲染高度恒等（见 `ROW_MIN_H` 推导）。
pub mod dirlist {
    /// 行上下内边距（HTML `.dirrow` `padding:12px …`）。
    pub const ROW_PY: f32 = 12.;
    /// 行左右内边距（HTML `.dirrow` `padding:… 15px`）。
    pub const ROW_PX: f32 = 15.;
    /// 行内三列（名称 / 路径体 / 操作）间距（HTML `.dirrow` `gap:14px`）。
    pub const ROW_GAP: f32 = 14.;
    /// 行最小高度 —— 等高基准。
    ///
    /// 推导：取「路径 + 描述」双行为最高形态。路径 `PX_12_5×PATH_LH≈17.5` + 描述
    /// `DESC_MT(2) + PX_11×DESC_LH≈15.4` ≈ 34.9，加 `ROW_PY×2 = 24` ≈ 58.9 → 取 60。
    /// 无描述行（仅路径单行，或 26px 图标）内容更矮，被 `min_h` 抬到同一 60px。
    pub const ROW_MIN_H: f32 = 60.;
    /// 路径行 line-height（确定性，喂上面推导）。
    pub const PATH_LH: f32 = 1.4;
    /// 描述行 line-height。
    pub const DESC_LH: f32 = 1.4;
    /// 描述行相对路径行的上间距（HTML `.ddesc` `margin-top:2px`）。
    pub const DESC_MT: f32 = 2.;
    /// 名称列（`.dname`）固定宽。
    pub const NAME_W: f32 = 140.;
    /// 名称列内 文件夹图标块（`.dico`）边长。
    pub const ICO_BOX: f32 = 26.;
    /// 图标块 ↔ 名称文字间距（`.dname` `gap:8px`）。
    pub const NAME_GAP: f32 = 8.;
    /// 操作按钮组（`.dacts`）按钮间距（HTML `gap:6px`）。
    pub const ACTS_GAP: f32 = 6.;
    /// 空态虚线框（`.dir-empty`）上下内边距。
    pub const EMPTY_PY: f32 = 34.;
    /// 空态虚线框左右内边距。
    pub const EMPTY_PX: f32 = 20.;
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

/// 字号档 —— UI 全局**唯一字号来源**。对齐 `design/my.html` 的字号分布。
///
/// 命名：无特殊语义的高频档用像素值（`PX_9` / `PX_10` / `PX_11` / `PX_12_5`），
/// 零认知负担；有决策背书或层级语义的保留语义名（`STRONG` / `SEC_H` / `PAGE_TITLE`）。
///
/// 铁律：**所有 `.text_size(px(..))` 一律改用本模块常量**，不再散落字面量或 gpui rem 档
/// （rem 档 `text_xs≈9.75 / text_sm≈11.4 / text_base=13` 与设计的 11/12.5 对不齐，
/// 且随主题缩放漂移）。详见 STYLE-GUIDE §字号对照表。
///
/// 精简史：原 10 档（TAG/BADGE/MICRO/LABEL/TIP/SECONDARY/BODY/STRONG/SEC_H/PAGE_TITLE）
/// 中 11/11.5/12/12.5 四档只差 0.5px、语义名难记，合并为 PX_11（←LABEL+TIP）与
/// PX_12_5（←BODY+SECONDARY）；MICRO(10.5) 并入 PX_10。详见 STYLE-GUIDE §2.4。
pub mod font {
    /// 徽标（BETA / 最新稳定 等 `.tag-mini`，my.html 9px）。
    pub const PX_9: f32 = 9.;
    /// 角标数字 / 元数据时间戳 / exe 体积（my.html 10px，原 MICRO 10.5 并入此档）。
    pub const PX_10: f32 = 10.;
    /// 次要文字：chip / 次要说明 / 提示气泡（my.html 11px，原 TIP 11.5 并入此档）。
    pub const PX_11: f32 = 11.;
    /// 正文默认：表单标签、卡片正文、大多数文字（my.html 12.5px，原 SECONDARY 12 并入此档）。
    pub const PX_12_5: f32 = 12.5;
    /// 正文强调：工具名称、版本号、表格行、对话框正文。手动定为 14px（高于 my.html 13px，
    /// 用户偏好——表格行文字更清晰）。
    pub const STRONG: f32 = 14.;
    /// 区块标题（整页 `.sec-h`，my.html 16px / 600 / letter-spacing -.01em）。
    pub const SEC_H: f32 = 16.;
    /// 整页标题（`.page-title`，my.html 23px / 600）。
    pub const PAGE_TITLE: f32 = 23.;
    /// 文本输入框内文字（my.html `.einput` font-size:13px，= 设计正文基准）。
    /// 单列档：库 `Input` 默认走 rem 字号档和固定行高，与设计不符，统一钉到此档。
    pub const INPUT: f32 = 13.;
}

/// 文本输入框配方 —— 对齐 `my.html` 的 `.einput`。
///
/// gpui-component 0.5.1 的 `Input` 默认 `Size::Medium` 把**字号/行高/容器高三者各管各的**：
/// 字号走 `text_sm` rem 档、行高写死 20px、容器高写死 `h_8`(32px)。容器高是定值、不随行高与
/// 内距联动，所以一旦字号/行高被改大或内距占去空间，内容区（32 − py×2）就装不下行高、文字
/// 被竖向裁切（「高度低、看不见内容」的根因——成因是「写死固定高 + 写死行高」这对组合，不是 py
/// 本身，库默认 py 也是 8）。本配方撤掉固定高（改 `h_auto` 让高度随内容+内距撑开）、显式钉住
/// 1.25 行高（随字号缩放）、对齐 13px 字与 8·11 内边距，由 [`crate::ui::root_view`] 的
/// `spec_input` 统一施加。
pub mod input_field {
    /// 左右内边距（my.html `.einput` padding 的水平分量 11px）。
    pub const PX: f32 = 11.;
    /// 上下内边距（my.html `.einput` padding 的垂直分量 8px）。
    pub const PY: f32 = 8.;
    /// 行高倍数：相对输入框字号。当前 `font::INPUT=13px` 时，内容行高为 16.25px。
    pub const LINE_HEIGHT: f32 = 1.25;
}

/// 动效 token 层 —— 把 `design/my.html` 的动效系统翻译成 Rust 侧可复用的常量与 helper，
/// 作为 UI 代码里所有动效的**唯一取值来源**。规范全文见 `design/STYLE-GUIDE.md` §4.11。
///
/// 为什么需要这一层：`my.html` 有一套严谨的动效系统（单一 `--ease: cubic-bezier(.22,.61,.36,1)`
/// 统一曲线、时长按组件层级分档），但 Rust 侧各处即兴写死 `Duration::from_millis(160)`/
/// `ease_out_quint()`/手写 `custom_ease`，时长与曲线散落、新增动效只能照抄易漂移。本模块把时长
/// 钉成命名刻度、把曲线钉成精确贝塞尔 helper，后续所有动效都从这里取。
///
/// 铁律：
/// - **动效时长一律取 `motion::dur::*`**，不要再写裸 `Duration::from_millis(..)`。
/// - **减速进场/出场曲线一律 `motion::ease_primary()`**（喂 `with_easing`）或
///   `motion::ease_primary_value(t)`（逐帧管线直接调用），不要再直接 `ease_out_quint()`/手写近似。
/// - 对称过渡用 gpui 内置 `ease_in_out`（经 `use gpui::*` 取用，本模块不重包装，
///   仅在 STYLE-GUIDE 配方表登记何时用谁）。
pub mod motion {
    /// 命名时长刻度 —— 归纳 `my.html` 各动效的数值成命名常量，**不改任何数值**，仅命名。
    /// 单位 ms。来源逐条对照 `my.html` 注释。
    pub mod dur {
        use std::time::Duration;

        /// 右键上下文菜单进场（`@keyframes ctxin` .12s）。
        pub const CTX_MENU: Duration = Duration::from_millis(120);
        /// exe / set 下拉菜单进场（`@keyframes ctxin` .14s）。
        pub const DROPDOWN: Duration = Duration::from_millis(140);
        /// 编辑模态对话框进场（`.edit-dlg` `ctxin` .16s）。
        pub const MODAL: Duration = Duration::from_millis(160);
        /// ⋯ 弹卡本体进出（`.popover` .16s，本体受 Popover 黑盒限制不实现，此值供内部面板切换参考）。
        pub const POPOVER: Duration = Duration::from_millis(160);
        /// toast 底部反馈进出（`.toast` .2s）。
        pub const TOAST: Duration = Duration::from_millis(200);
        /// switch 开关底色过渡（`.switch` .2s）。
        pub const SWITCH: Duration = Duration::from_millis(200);
        /// chevron 旋转（`.chev` .2s）。
        pub const CHEVRON: Duration = Duration::from_millis(200);
        /// `?` 气泡进场（`.qtip` .14s）。
        pub const QTIP: Duration = Duration::from_millis(140);
        /// `?` 帮助提示 hover 防抖延迟（my.html `HOVER_DELAY` 200ms）：鼠标停留够久才显示，
        /// 快速划过不触发。非动画时长，是「延迟显示」的等待窗口，登记于此沿用同一取值来源。
        pub const HELP_HINT: Duration = Duration::from_millis(200);
        /// ⋯ 弹卡面板高度形变（`.pop-nav` .28s）。
        pub const POP_NAV: Duration = Duration::from_millis(280);
        /// ⋯ 弹卡面板横滑（`.pop-track` .3s）。
        pub const POP_TRACK: Duration = Duration::from_millis(300);
        /// 内联面板展开（Rust 增强 `collapsible`，图纸无；260ms 减速撑开）。
        pub const COLLAPSE: Duration = Duration::from_millis(260);
        /// 导航高亮 pill 滑动（Rust 增强，图纸无；220ms 对称滑动）。
        pub const NAV_PILL: Duration = Duration::from_millis(220);
        /// 列宽 grip pill 过渡（图纸 `--col-resize` .18s）。
        pub const GRIP: Duration = Duration::from_millis(180);
        /// 段控滑块横移（自主设计：灰槽白滑块在「下载并安装/仅检查」两段间滑动；
        /// 对齐 my.html `.seg2::before transition .25s var(--ease)`）。
        /// 取 250ms：滑动选择指示器（segmented control / tab 指示条）业内最广采纳的基准值
        /// （Material 选择控件 200ms、滑动指示器常用 250ms、iOS 自定义实现 0.25–0.3s）。
        /// 比原 200ms 略慢、更显从容优雅；缓动仍走项目统一 `ease_primary`（不引入异类曲线）。
        pub const SEG_THUMB: Duration = Duration::from_millis(250);

        // —— 自主设计的「存在感」转场时长（图纸无；故意比 my.html 的微过渡更长，让动作看得见）——
        /// 应用启动整体内容入场（淡入 + 上浮）。
        pub const APP_ENTER: Duration = Duration::from_millis(420);
        /// 页面切换转场（新页淡入 + 横向轻移）。
        pub const PAGE: Duration = Duration::from_millis(300);
        /// 表格行错落入场的单行时长（每行 spring 浮入）。
        pub const ROW: Duration = Duration::from_millis(380);
        /// 表格行错落入场的逐行延迟步进（第 i 行延迟 i×STAGGER 起播）。
        pub const STAGGER: Duration = Duration::from_millis(45);
        /// 编辑/添加模态**进场**时长（配 `offset::MODAL_ENTER` 的上滑位移）。进场不做整卡 opacity
        /// 淡入（gpui 无离屏分组合成，淡入会让内部不同底色的色块各自分层浮现，见 root_view
        /// `modal_visual` 注释），改为整卡刚体「上滑就位 + 遮罩淡入」，故时长定在利落的滑入区间。
        pub const MODAL_ENTER: Duration = Duration::from_millis(380);
        /// 编辑/添加模态**退场**时长：整卡 opacity 淡出 + 轻微下沉，减速曲线收尾。
        pub const MODAL_FADE: Duration = Duration::from_millis(440);
    }

    /// 进场位移量（px）—— 对应 `my.html` 各进场动效的 `translateY`。
    ///
    /// 上移收敛进场（ctxin / popover / modal / qtip）在 animator 里用 `(1.0 - delta) * -OFFSET`
    /// 落到 `.top(px)`（负方向上移）；下移收敛进场（toast）用 `(1.0 - delta) * OFFSET`（正方向下移）。
    /// `OFFSET` 只给绝对量，方向由调用方按动画性质写。
    pub mod offset {
        /// 右键菜单进场上移（对齐 my.html `ctxin` translateY(-4px)；配合 opacity 淡入还原浮现感）。
        pub const CTX_MENU: f32 = 4.;
        /// exe / set 下拉进场上移：对齐 my.html `.set-menu` 的 `ctxin` `translateY(-4px)→0`
        /// （配 opacity 淡入还原浮现感，不再用过大的 10px 长滑——那读作「拖沓」）。
        pub const DROPDOWN: f32 = 4.;
        /// ⋯ 弹卡本体进场上移（`.popover` translateY(-6px)）。
        pub const POPOVER: f32 = 6.;
        /// `?` 气泡进场下移收敛（`.qtip` translateY(3px)→0）。
        pub const QTIP: f32 = 3.;
        /// toast 进场下移收敛（`.toast` translateY(20px)→0）。
        pub const TOAST: f32 = 20.;

        // —— 自主设计的「存在感」转场位移（图纸无；故意比 my.html 的 3-6px 大，让动作看得见）——
        /// 应用启动整体内容入场上浮（从下方 24px 浮到位）。
        pub const APP_ENTER: f32 = 24.;
        /// 页面切换：新页横向轻移入场（从右侧 28px 滑到位）。
        pub const PAGE: f32 = 28.;
        /// 表格行错落入场：每行从下方 14px 浮到位。
        pub const ROW: f32 = 14.;
        /// 编辑/添加模态进场：整卡从下方 24px 上滑就位，配合遮罩淡入，读作「淡入 + 上滑就位」。
        /// 整卡不做 opacity 淡入——gpui 无离屏分组合成，淡入会让内部不同底色的色块各自分层浮现
        /// （见 root_view `modal_visual` 注释）；存在感全靠这段可见位移承载（8px 太小看不出，
        /// 24px 清晰但不跳脱）。配 `dur::MODAL_ENTER`。
        pub const MODAL_ENTER: f32 = 24.;
    }

    /// `cubic-bezier(p1x, p1y, p2x, p2y)` 缓动函数。控制点 P0=(0,0) P3=(1,1)。
    ///
    /// **精确实现**：给定动画进度 `x∈[0,1]`，先反求贝塞尔参数 `t` 使 `x(t)=x`（牛顿迭代 + 二分兜底），
    /// 再算 `y(t)`。这与 CSS `cubic-bezier` 严格一致——区别于把 `t` 当参数直接算 `y` 的近似
    /// （`x(t)≠t`，因控制点 x 分量拉伸了时间轴）。
    ///
    /// 返回 `impl Fn(f32)->f32`，供 `Animation::with_easing` 使用。逐帧管线（如 grip）用
    /// [`ease_primary_value`] 避免每帧构造闭包。
    pub fn cubic_bezier(p1x: f32, p1y: f32, p2x: f32, p2y: f32) -> impl Fn(f32) -> f32 + 'static {
        move |x| sample_bezier(p1x, p1y, p2x, p2y, x)
    }

    /// design `--ease` = `cubic-bezier(.22, .61, .36, 1)`。减速进场/出场动效的默认曲线。
    ///
    /// 返回闭包供 `with_easing`；逐帧管线用 [`ease_primary_value`]。
    pub fn ease_primary() -> impl Fn(f32) -> f32 + 'static {
        cubic_bezier(0.22, 0.61, 0.36, 1.0)
    }

    /// [`ease_primary`] 的命名函数版 —— 直接 `ease_primary_value(t)` 返回缓动后的进度，
    /// 无堆分配。**专供逐帧管线**（如 grip 列宽手柄的 `GripAnim::step` 每帧调用），
    /// 避免 `ease_primary()(t)` 每帧构造闭包。`with_easing` 调用点仍用 `ease_primary()`。
    pub fn ease_primary_value(t: f32) -> f32 {
        sample_bezier(0.22, 0.61, 0.36, 1.0, t)
    }

    /// Material 3「Emphasized」曲线 = `cubic-bezier(0.2, 0, 0, 1)`（M3 Emphasized 的 CSS/iOS
    /// fallback 值，见 m3.material.io easing-and-duration tokens-specs）。
    ///
    /// S 形曲线：**慢起步**、末段软着陆——用于「始末都在屏内」的进场（如模态卡片浮现）。
    /// 逐帧管线专用；具体 opacity/位移节奏由调用方从统一 progress 再映射。
    pub fn ease_emphasized_value(t: f32) -> f32 {
        sample_bezier(0.2, 0.0, 0.0, 1.0, t)
    }

    /// 「弹性回弹」缓动 —— 进度在接近终点时**轻微越过 1 再回落**（overshoot），
    /// 制造现代 UI（Linear / Arc / Raycast）那种「弹一下到位」的存在感。
    ///
    /// 用于**强调出现**类动效（应用入场、行错落入场、模态对话框/卡片出现）。返回的进度可能 >1
    /// （峰值约 1.06），调用方把它乘到位移上即可自然产生「冲过头再收」的回弹；用于 opacity
    /// 时调用方应 `.clamp(0.0, 1.0)`（透明度不能 >1）。
    ///
    /// 实现：标准 back-ease-out（`1 + c3·(t-1)³ + c1·(t-1)²`，`c1=1.70158` 是 CSS/Penner
    /// 通用回弹常数，这里用 `c1*0.6` 收敛 overshoot 幅度到温和的 ~6%，避免过于跳脱）。
    pub fn ease_spring() -> impl Fn(f32) -> f32 + 'static {
        move |t| spring_value(t)
    }

    /// [`ease_spring`] 的命名函数版（逐帧管线 / 直接取值用，无堆分配）。
    pub fn spring_value(t: f32) -> f32 {
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        const C1: f32 = 1.70158 * 0.6; // 温和回弹：overshoot 峰值约 +6%
        const C3: f32 = C1 + 1.0;
        let p = t - 1.0;
        1.0 + C3 * p * p * p + C1 * p * p
    }

    /// `cubic-bezier` 的核心采样：给定进度 `x`，反求 `t` 再算 `y`。
    fn sample_bezier(p1x: f32, p1y: f32, p2x: f32, p2y: f32, x: f32) -> f32 {
        // 边界 shortcut：P0/P3 端点精确。
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }

        // 反求 t 使 x(t) = x。x(t) = 3(1-t)²t·p1x + 3(1-t)t²·p2x（P0.x=0、P3.x=1 消去）。
        let t = solve_bezier_t(p1x, p2x, x);
        // y(t) 同形：3(1-t)²t·p1y + 3(1-t)t²·p2y（P0.y=0、P3.y=1 消去）。
        let one_t = 1.0 - t;
        3.0 * one_t * one_t * t * p1y + 3.0 * one_t * t * t * p2y + t * t * t
    }

    /// 反求贝塞尔参数 `t` 使 `x(t) = target_x`。牛顿迭代（初值 `t=x`）+ 二分兜底。
    fn solve_bezier_t(p1x: f32, p2x: f32, target_x: f32) -> f32 {
        // f(t) = x(t) - target_x；f'(t) = 3(1-t)²·p1x + 6(1-t)t·(p2x-p1x) + 3t²·(1-p2x)
        let x_of = |t: f32| -> f32 {
            let one_t = 1.0 - t;
            3.0 * one_t * one_t * t * p1x + 3.0 * one_t * t * t * p2x + t * t * t
        };
        let dx_of = |t: f32| -> f32 {
            let one_t = 1.0 - t;
            3.0 * one_t * one_t * p1x + 6.0 * one_t * t * (p2x - p1x) + 3.0 * t * t * (1.0 - p2x)
        };

        // 牛顿迭代（≤8 步）。
        let mut t = target_x; // 初值：曲线接近线性时好初值
        for _ in 0..8 {
            let f = x_of(t) - target_x;
            if f.abs() < 1e-6 {
                return t.clamp(0.0, 1.0);
            }
            let d = dx_of(t);
            if d.abs() < 1e-6 {
                break; // 导数过小，转二分
            }
            t -= f / d;
            if !(0.0..=1.0).contains(&t) {
                break; // 越界，转二分
            }
        }

        // 二分兜底（≤32 步）。
        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        t = target_x;
        for _ in 0..32 {
            let f = x_of(t) - target_x;
            if f.abs() < 1e-6 {
                return t;
            }
            if f > 0.0 {
                hi = t;
            } else {
                lo = t;
            }
            t = (lo + hi) * 0.5;
        }
        t
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// `cubic-bezier(.22,.61,.36,1)` 在若干 x 的参考 y（独立渠道算得：牛顿几步 / 在线计算器）。
        /// 这些值在实现时就地验证算法正确性。
        fn ease_primary_ref(x: f32) -> f32 {
            // 参考值表（x → y），用 cubic-bezier.com 对 .22,.61,.36,1 读数，容差 1e-3。
            // 端点精确。
            match x {
                x if x <= 0.0 => 0.0,
                x if x >= 1.0 => 1.0,
                _ => {
                    // 用一个独立朴素实现（二分反求 t）作参考，与被测的牛顿版交叉验证。
                    // 朴素二分：不依赖牛顿，纯区间夹逼。
                    let (p1x, p2x, p1y, p2y) = (0.22f32, 0.36f32, 0.61f32, 1.0f32);
                    let mut lo = 0.0f32;
                    let mut hi = 1.0f32;
                    let mut t = x;
                    for _ in 0..60 {
                        let one_t = 1.0 - t;
                        let xt =
                            3.0 * one_t * one_t * t * p1x + 3.0 * one_t * t * t * p2x + t * t * t;
                        if (xt - x).abs() < 1e-7 {
                            break;
                        }
                        if xt > x {
                            hi = t;
                        } else {
                            lo = t;
                        }
                        t = (lo + hi) * 0.5;
                    }
                    let one_t = 1.0 - t;
                    3.0 * one_t * one_t * t * p1y + 3.0 * one_t * t * t * p2y + t * t * t
                }
            }
        }

        #[test]
        fn test_bezier_endpoints() {
            let e = ease_primary();
            assert!((e(0.0) - 0.0).abs() < 1e-6, "x=0 应 y=0");
            assert!((e(1.0) - 1.0).abs() < 1e-6, "x=1 应 y=1");
        }

        #[test]
        fn test_bezier_known_points() {
            // 牛顿版（被测）vs 朴素二分参考版交叉验证，容差 1e-4。
            let e = ease_primary();
            for x in [0.1f32, 0.25, 0.4, 0.5, 0.6, 0.75, 0.9] {
                let got = e(x);
                let want = ease_primary_ref(x);
                assert!(
                    (got - want).abs() < 1e-4,
                    "x={x}: 牛顿版 {got} vs 参考 {want}, 差 {:.2e}",
                    (got - want).abs()
                );
            }
        }

        #[test]
        fn test_ease_primary_value_matches_closure() {
            // ease_primary_value(t) 应与 ease_primary()(t) 一致。
            for t in [0.0f32, 0.1, 0.25, 0.5, 0.75, 1.0] {
                let a = ease_primary_value(t);
                let b = ease_primary()(t);
                assert!((a - b).abs() < 1e-6, "t={t}: value {a} vs closure {b}");
            }
        }

        #[test]
        fn test_bezier_monotonic() {
            // --ease 单调递增减速曲线：y 随 x 单调增。
            let e = ease_primary();
            let mut prev = 0.0f32;
            let mut i = 0;
            while i <= 100 {
                let x = i as f32 / 100.0;
                let y = e(x);
                assert!(y >= prev - 1e-6, "x={x} y={y} < prev {prev}, 非单调");
                prev = y;
                i += 1;
            }
            assert!((e(1.0) - 1.0).abs() < 1e-6);
        }

        #[test]
        fn test_bezier_linear() {
            // cubic-bezier(0,0,1,1) ≈ 恒等 y(x)=x，验证算法退化正确。
            let e = cubic_bezier(0.0, 0.0, 1.0, 1.0);
            for x in [0.1f32, 0.25, 0.5, 0.75, 0.9] {
                assert!(
                    (e(x) - x).abs() < 1e-4,
                    "线性曲线 x={x} 应 y≈{x}, got {}",
                    e(x)
                );
            }
        }
    }
}
