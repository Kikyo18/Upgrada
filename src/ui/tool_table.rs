use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::{
    ActiveTheme, Icon, Sizable, WindowExt,
    h_flex,
    progress::Progress,
    scroll::ScrollableElement,
    table::{Column, TableDelegate, TableState},
    tag::Tag,
    v_flex,
};

use crate::core::models::{ReleaseInfo, TrackedTool, UpdateSource};
use crate::core::{config, downloader, extractor, github, local_probe, source, timefmt, version};
use crate::ui::btn::btn;
use crate::ui::root_view::{AppView, ToastKind};
use crate::ui::style;
use crate::ui::tool_card::ToolCard;

// TODO(gui-rewrite): T-004 - gpui-component 0.5.1 的 Table 没有 with_size/bordered API
// 行高由 delegate 的 Size 控制，边框由主题控制，无法精确对齐 my.html
// 路线 A（已采用）：接受近似
// 路线 B（可选）：手搓 div 表格，成本高且失去列宽/滚动/行选择

// TODO(gui-rewrite): T-006 - 表格选中行状态（.pop-host / .ctx-row）
// 需要跟踪当前打开的 popover/右键菜单对应的行索引
// 并在渲染该行时添加背景色和左侧 info 竖线

// TODO(custom-menu): C-001 - 右键菜单不是目标的自定义 ctxmenu
// 当前使用 gpui-component PopupMenu，无法实现 230px 最小宽度、grid 三列、危险项红色 hover
// 需要自定义 popover + grid 布局才能完全对齐 my.html

// TODO(kbd): C-002 - 右键菜单缺少快捷键展示
// 需要查询 gpui-component 0.5.1 API 确认 PopupMenuItem 是否支持 .shortcut() 或 .action()
// 若不支持，需要自定义 label 右侧手动添加 Kbd 组件

/// 触发模式：仅检查（不下载）或检查并更新。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Check,
    Update,
}

#[derive(Clone)]
pub enum ToolStatus {
    Idle,
    Checking,
    UpdateAvailable,
    UpToDate,
    Downloading { received: u64, total: u64 },
    Extracting,
    Error(String),
}

/// 表格里的一行：被追踪工具 + 运行态状态 + 最近一次检测到的 release。
/// （⋯ 高级卡的 UI 状态已迁入 `ToolCard`，本结构不再持有副本。）
pub struct ToolRow {
    pub tool: TrackedTool,
    pub status: ToolStatus,
    pub latest: Option<ReleaseInfo>,
}

impl ToolRow {
    pub fn new(tool: TrackedTool) -> Self {
        Self {
            tool,
            status: ToolStatus::Idle,
            latest: None,
        }
    }
}

pub struct ToolTableDelegate {
    pub rows: Vec<ToolRow>,
    /// 每行对应一张有状态的 ⋯ 高级卡（与 `rows` 平行、同序；append-only 下索引稳定）。
    pub cards: Vec<Entity<ToolCard>>,
    columns: Vec<Column>,
    /// 配置文件路径（入口算好后传入），后台持久化时用。
    config_path: PathBuf,
    /// 待处理的编辑行索引（用于从右键菜单传递到 AppView）
    pub(crate) pending_edit_idx: Option<usize>,
    /// 当前打开的 ⋯ 弹卡所在行。自绘浮层（弃 gpui-component Popover）后，开关全由本字段控制：
    /// kebab 按钮点击翻转它、外点/动作关闭它，渲染时据它决定是否在根层叠出弹卡浮层。
    pub(crate) active_popover_row: Option<usize>,
    /// 各行 kebab 按钮的窗口坐标 bounds（canvas 静默回写，与 `rows` 同序、append-only 下稳定）。
    /// 自绘弹卡浮层据此锚定到 kebab 右上角（类 gpui-component Popover 记录 `trigger_bounds`）。
    /// 用 map 而非 Vec：删行/重排时不必维护并行长度，缺失则该行尚未测得（不叠浮层）。
    pub(crate) kebab_bounds: std::collections::HashMap<usize, Bounds<Pixels>>,
    /// 弹卡进场动画序号：每次打开弹卡 +1，作为 `with_animation` id 触发重播（同 ctx 菜单手法）。
    pub(crate) popover_seq: usize,
    /// 当前打开的自定义右键菜单（行号 + 光标处窗口坐标）。
    /// C-001：路线 B 自绘表格后，右键菜单也自绘——my.html 的 230px 三列网格 ctxmenu。
    pub(crate) ctx_menu: Option<CtxMenu>,
    /// 运行时列宽（px），与 `style::table::COL_W` 同序、同长。索引 0=工具列仍走 flex_1，
    /// 其 col_w 渲染时忽略（只作占位）。会话内拖拽可变，不持久化（见 design A-3）。
    pub(crate) col_w: Vec<f32>,
    /// 列宽拖拽态：`(列索引, 起始鼠标 x, 起始列宽, 本次最小宽)`。None=未拖拽。
    /// 单列调整模型（业界标准）：拖第 i 列右缘只改第 i 列宽，grip 跟手、其余列不变。
    /// 由表头 grip 的 `on_mouse_down` 置位，根层 `on_mouse_move` 改宽，`on_mouse_up` 清空。
    /// 第 4 项「本次最小宽」在拖拽开始那一刻按内容测一次（纯文本列实测文字宽 + 内距，
    /// 组件列取静态 `COL_MIN_W`），整个手势复用——不每帧测量，兼顾「按内容限制」与性能。
    pub(crate) dragging_col: Option<(usize, f32, f32, f32)>,
    /// 当前 hover 的列索引（用于 grip pill 平滑高亮动效，Q1=B）。None=无。
    pub(crate) hovered_col: Option<usize>,
    /// grip pill 逐帧动画状态（每列一份）。**手动驱动**，不依赖 `with_animation`
    /// —— 把动画进度从「元素挂载生命周期」解耦：切页重挂载表格元素树时，进度仍在
    /// delegate 里不丢，渲染时按 `Instant` 直接算出当前进度，故不会闪（见 `GripAnim::step`）。
    /// 移入/移出双向均按 my.html `--ease` 减速曲线平滑过渡（经 `retarget` 续接）。
    pub(crate) grip_anim: Vec<GripAnim>,
    /// 上提 toast 用的 AppView 弱引用（与 `cards` 同款「建表后回填」，见 `AppView::new`）。
    /// 反馈统一走 AppView 的底部居中 toast（E-027），故表内动作经此触达。None=尚未回填。
    pub(crate) app: Option<WeakEntity<AppView>>,
}

/// 单列 grip pill 的逐帧动画状态。
///
/// 与 my.html `.col-resize` 的 CSS `transition` 数学等价：每段过渡是「从起点 `from` 按
/// **已逝时间** `t = elapsed/DURATION` 经减速曲线插到 `target`」的闭式函数
/// （`from + (target-from)·ease(t)`），与帧率无关——而非「每帧朝 target 挪一截」的逐帧
/// 复利递推（那样会吃掉 ease-out 的减速尾巴、提前冲顶、且越高帧率收敛越快）。
///
/// `progress` 是当前显示进度（0=基态灰、1=高亮蓝），渲染取它；中途反向时它又充当新一段
/// 的起点（见 `retarget`），故打断续接从「眼下可见位置」平滑接上、不跳变。已到位
/// （progress==target）后不再请求帧，零空闲开销。
#[derive(Clone, Copy)]
pub(crate) struct GripAnim {
    pub progress: f32,
    /// 本段过渡的起点进度。`retarget` 改向时快照当前 `progress` 写入。
    from: f32,
    target: f32,
    /// 本段过渡的起始时刻。`retarget` 改向时重置为此刻。
    start: Instant,
}

impl GripAnim {
    const DURATION: Duration = style::motion::dur::GRIP;

    /// 空闲初值：进度 0、目标 0、start 为此刻（无过渡在跑）。
    fn idle() -> Self {
        Self {
            progress: 0.,
            from: 0.,
            target: 0.,
            start: Instant::now(),
        }
    }

    /// 改向：把当前显示进度快照为新起点、设新目标、以此刻为过渡起点。中途反向时从
    /// 「眼下可见位置」平滑续接（不回跳到 0/1）。目标未变则不打断，让原过渡走完。
    fn retarget(&mut self, target: f32) {
        if self.target == target {
            return;
        }
        self.from = self.progress;
        self.target = target;
        self.start = Instant::now();
    }

    /// 立即归位到 target（无过渡）：起点/进度/目标一并对齐，active 即为假。
    fn settle(&mut self, target: f32) {
        self.progress = target;
        self.from = target;
        self.target = target;
        self.start = Instant::now();
    }

    /// 是否还需要继续推进（progress 没追上 target）。
    fn active(&self) -> bool {
        (self.progress - self.target).abs() > 0.001
    }

    /// 按已逝时间闭式插值：`from → target` 经减速曲线 `ease_primary_value`，与 CSS
    /// `transition` 等价、与帧率无关。到 duration 即钉在 target。
    fn step(&self) -> f32 {
        if !self.active() {
            return self.target;
        }
        let t = (self.start.elapsed().as_secs_f32() / Self::DURATION.as_secs_f32()).min(1.0);
        self.from + (self.target - self.from) * style::motion::ease_primary_value(t)
    }
}

/// 自定义右键菜单的打开态：哪一行、菜单左上角的窗口坐标（光标处，已做边界收敛）。
#[derive(Clone, Copy)]
pub(crate) struct CtxMenu {
    pub row: usize,
    pub x: f32,
    pub y: f32,
}

impl ToolTableDelegate {
    pub fn new(config_path: PathBuf) -> Self {
        let columns = vec![
            Column::new("tool", "工具").width(px(200.)),
            Column::new("source", "来源").width(px(90.)),
            Column::new("version", "版本").width(px(120.)), // 合并后稍宽以容纳两行
            Column::new("status", "状态").width(px(170.)),
            Column::new("checked", "上次检查").width(px(170.)),
            Column::new("action", "操作").width(px(128.)), // T-002: 从 90px 改为 128px
        ];
        Self {
            rows: Vec::new(),
            cards: Vec::new(),
            columns,
            config_path,
            pending_edit_idx: None,
            active_popover_row: None,
            kebab_bounds: std::collections::HashMap::new(),
            popover_seq: 0,
            ctx_menu: None,
            col_w: style::table::COL_W.to_vec(),
            dragging_col: None,
            hovered_col: None,
            grip_anim: vec![GripAnim::idle(); 6],
            app: None,
        }
    }

    /// 回填 AppView 弱引用（建表后由 `AppView::new` 调用），让管线/右键动作能上报 toast。
    pub fn set_app(&mut self, app: WeakEntity<AppView>) {
        self.app = Some(app);
    }

    /// 对所有行做一次「仅检查」。
    pub fn check_all(&mut self, window: &mut Window, cx: &mut Context<TableState<Self>>) {
        for ix in 0..self.rows.len() {
            self.trigger(ix, Mode::Check, None, window, cx);
        }
    }

    /// 对所有有新版本的行执行更新。
    pub fn update_all(&mut self, window: &mut Window, cx: &mut Context<TableState<Self>>) {
        for ix in 0..self.rows.len() {
            if matches!(self.rows[ix].status, ToolStatus::UpdateAvailable) {
                self.trigger(ix, Mode::Update, None, window, cx);
            }
        }
    }

    /// 列宽拖拽：开始。记下被拖列、起始鼠标 x、该列当前宽度，以及**本次手势的最小宽度**
    /// （单列调整，design D1）。由表头 grip 的 `on_mouse_down(Left)` 调用；含工具列（col 0）
    /// 在内的每列都可调，末列「操作」无 grip 故不会进来。
    ///
    /// 最小宽度按内容自适应：在此处（手势开始）**测一次**该列内容真实宽度，存进拖拽态、整手势
    /// 复用——不每帧算（满足性能要求）。这样工具列只有 "AAA" 时下限就小、不再被固定 120 卡住。
    pub fn begin_col_drag(
        &mut self,
        col: usize,
        mouse_x: f32,
        window: &Window,
        mono_font: &SharedString,
    ) {
        if col >= self.col_w.len() {
            return;
        }
        let min_w = self.measure_col_min(col, window, mono_font);
        self.dragging_col = Some((col, mouse_x, self.col_w[col], min_w));
    }

    /// 测量某列「按内容自适应」的最小宽度（px）。纯文本列实测内容最宽行 + 单元格左右内距；
    /// 组件列（来源 chip / 状态圆点 / 操作按钮）内容非纯文本、宽度本就固定，退回静态
    /// `COL_MIN_W`。只在 [`begin_col_drag`] 调一次，整手势复用，不每帧算。
    ///
    /// 文本测量走 gpui `WindowTextSystem::shape_line().width`（按当前字体/字号真实排版宽度）。
    /// 工具列 / 上次检查列用 UI 字体；版本列含 mono + 箭头图标 + 两段 gap，按各段实测相加。
    /// 来源 chip / 状态圆点 / 操作按钮内容非纯文本、宽度本就固定，退回静态 `COL_MIN_W`。
    fn measure_col_min(&self, col: usize, window: &Window, mono_font: &SharedString) -> f32 {
        // 绝对地板：即使内容极短也保留这点宽度，避免拖到完全看不见。
        const FLOOR: f32 = 48.0;
        let pad = style::table::CELL_PX * 2.0;
        let font_size = px(style::font::STRONG);
        let ui_font = window.text_style().font_family.clone();

        // 测单行纯文本在指定字体下的像素宽（空串记 0）。各列内容均无换行，安全。
        let measure = |text: &str, font: &SharedString| -> f32 {
            if text.trim().is_empty() {
                return 0.0;
            }
            let mut run = window.text_style().to_run(text.len());
            run.font.family = font.clone();
            let shaped =
                window
                    .text_system()
                    .shape_line(text.to_string().into(), font_size, &[run], None);
            f32::from(shaped.width)
        };

        match col {
            // 工具列：纯文本 display_name（UI 字体）。
            0 => {
                let mut max_w = 0.0_f32;
                for r in &self.rows {
                    let name = r.tool.display_name();
                    max_w = max_w.max(measure(&name, &ui_font));
                }
                (max_w + pad).max(FLOOR)
            }
            // 版本列：当前版本 + 箭头图标 + 最新版本（两段 mono），含 2 段 gap(6) + 箭头(ICON_XS)。
            // 无 latest 时只有当前版本一段。逐行取最宽。
            2 => {
                let gap = 6.0;
                let arrow_w = style::dims::ICON_XS;
                let mut max_w = 0.0_f32;
                for r in &self.rows {
                    let current = r.tool.display_version().unwrap_or_else(|| "—".into());
                    let cur_w = measure(&current, mono_font);
                    let row_w = match &r.latest {
                        Some(release) => {
                            // 当前 + gap + 箭头 + gap + 最新。
                            cur_w
                                + gap
                                + arrow_w
                                + gap
                                + measure(&release.tag_name, mono_font)
                        }
                        None => cur_w,
                    };
                    max_w = max_w.max(row_w);
                }
                (max_w + pad).max(FLOOR)
            }
            // 上次检查列：相对时间纯文本（「3 天前」/「从未」），UI 字体。
            4 => {
                let mut max_w = 0.0_f32;
                for r in &self.rows {
                    let t = match &r.tool.last_checked {
                        Some(s) => timefmt::relative_from_utc_string(s),
                        None => "从未".into(),
                    };
                    max_w = max_w.max(measure(&t, &ui_font));
                }
                (max_w + pad).max(FLOOR)
            }
            // 组件列（chip/状态/按钮）：静态下限。
            _ => style::table::COL_MIN_W
                .get(col)
                .copied()
                .unwrap_or(FLOOR),
        }
    }

    /// 列宽拖拽：进行中。单列调整——只改被拖列宽，兜底最小列宽。grip 跟手成立：
    /// 布局自左向右定宽，改第 i 列只让其右缘及右侧列整体右移，被抓的右缘位移 == 鼠标位移。
    /// 返回是否真的改了宽（用于决定 notify）。由根层 `on_mouse_move` 调用。
    pub fn drag_col_to(&mut self, mouse_x: f32) -> bool {
        let Some((col, start_x, start_w, min_w)) = self.dragging_col else {
            return false;
        };
        // 最小宽度在手势开始时已按内容测好（见 begin_col_drag），整手势复用、不每帧算。
        let new_w = (start_w + (mouse_x - start_x)).max(min_w);
        if (self.col_w[col] - new_w).abs() < 0.5 {
            return false;
        }
        self.col_w[col] = new_w;
        true
    }

    /// 列宽拖拽：结束。清空拖拽态，并按当前 hover 状态重定 grip 动画目标
    /// （拖拽时 grip 恒亮；松手后若鼠标仍在该列 grip 上则保持高亮，否则回落）。
    /// 返回先前是否在拖拽（用于决定 notify）。
    pub fn end_col_drag(&mut self) -> bool {
        let was = self.dragging_col.take().is_some();
        if was {
            self.reconcile_grip_targets();
        }
        was
    }

    /// 按 `hovered_col` 重定所有列的 grip 目标：hover 着的列 → 1，其余 → 0。
    /// 用于拖拽结束、切页等需要把 grip 状态与 hover 对齐的时刻。
    fn reconcile_grip_targets(&mut self) {
        let hovered = self.hovered_col;
        for (i, g) in self.grip_anim.iter_mut().enumerate() {
            g.retarget(if hovered == Some(i) { 1.0 } else { 0.0 });
        }
    }

    /// 离开工具页时调用：把 grip 动画与 hover 态彻底归零，避免切回来时握把
    /// 「冻结残留」在高亮态（切走时若恰好 hover 着，target/progress 会停在 1，
    /// 切回来鼠标已不在 grip 上却仍亮着）。
    pub fn reset_grip(&mut self) {
        self.hovered_col = None;
        for g in self.grip_anim.iter_mut() {
            g.settle(0.);
        }
    }

    /// 设定某列 grip 的目标进度，从眼下可见位置平滑续接（双向减速过渡的入口）。
    /// hover 进入/拖拽开始 → target=1；移出/拖拽结束 → target=0。
    fn set_grip_target(&mut self, col: usize, target: f32) {
        if let Some(g) = self.grip_anim.get_mut(col) {
            g.retarget(target);
        }
    }

    /// 推进所有列的 grip 动画一帧，返回是否仍有动画在跑（用于决定是否继续 request frame）。
    /// 在 `render_table` 末尾调用：先把每列 progress 更新到位，再据「是否还有 active」
    /// 决定要不要请求下一帧。
    fn step_grip_anim(&mut self) -> bool {
        let mut any_active = false;
        for g in self.grip_anim.iter_mut() {
            g.progress = g.step();
            if g.active() {
                any_active = true;
            }
        }
        any_active
    }

    /// 用表格行的最新工具模型刷新对应的 ⋯ 卡快照。
    pub fn sync_card(&mut self, row_ix: usize, cx: &mut Context<TableState<Self>>) {
        let Some(tool) = self.rows.get(row_ix).map(|row| row.tool.clone()) else {
            return;
        };
        if let Some(card) = self.cards.get(row_ix).cloned() {
            card.update(cx, |card, cx| card.sync_tool(tool, cx));
        }
    }

    /// 「忽略此版本」：记录 ignored_tag，置该行为「已最新」，并持久化（C-003）。
    /// 之后的检查若最新仍是该 tag，则不再提示为新版本（见 `run_update`）。
    pub fn ignore_version(
        &mut self,
        row_ix: usize,
        tag: String,
        cx: &mut Context<TableState<Self>>,
    ) {
        let Some(row) = self.rows.get_mut(row_ix) else {
            return;
        };
        row.tool.ignored_tag = Some(tag.clone());
        row.status = ToolStatus::UpToDate;
        let save_tool = row.tool.clone();
        let config_path = self.config_path.clone();
        self.sync_card(row_ix, cx);
        cx.notify();
        cx.spawn(async move |_this, _cx| {
            persist_tool_snapshot(config_path, save_tool).await;
        })
        .detach();
    }

    /// 从列表移除一行：删表格行 + 对应卡，重排后续卡的 `row_ix`，再从配置删除并保存。
    ///
    /// CLAUDE.md 约束「`row_ix` 只在 append-only 时稳定」——删行会让后续行索引前移，
    /// 而每张 `ToolCard` 把 `row_ix` 烤死在构造期。故删完须把 `cards[i]` 的 row_ix
    /// 重写为 `i`，否则后面行的卡内动作会打到错位的行。持久化按源身份匹配删除（与
    /// `persist_tool_snapshot` 同口径），不依赖索引。
    pub fn remove_row(&mut self, row_ix: usize, cx: &mut Context<TableState<Self>>) {
        if row_ix >= self.rows.len() {
            return;
        }
        let removed = self.rows.remove(row_ix);
        if row_ix < self.cards.len() {
            self.cards.remove(row_ix);
        }
        // 重排后续卡的行键，使其与新的 rows 索引对齐。
        for (i, card) in self.cards.iter().enumerate().skip(row_ix) {
            card.update(cx, |c, _cx| c.set_row_ix(i));
        }
        // 命中态指向的行已失效，清掉避免悬空高亮 / 误开菜单。
        self.active_popover_row = None;
        self.ctx_menu = None;
        // kebab bounds 的键（行索引）删行后整体错位，直接清空——canvas 下一帧会按新索引重测。
        self.kebab_bounds.clear();
        cx.notify();

        // 从配置删除并保存（按源身份 + 安装目录匹配，与持久化快照同口径）。
        let source = removed.tool.source.clone();
        let install_dir = removed.tool.install_dir.clone();
        let config_path = self.config_path.clone();
        cx.spawn(async move |_this, _cx| {
            let _ = smol::unblock(move || {
                let mut cfg = config::load(&config_path).unwrap_or_default();
                cfg.tools
                    .retain(|t| !(t.source == source && t.install_dir == install_dir));
                config::save(&cfg, &config_path)
            })
            .await;
        })
        .detach();
    }

    /// 对某一行执行本地版本探测，并写回表格、卡片和配置。
    pub fn probe_local(
        &mut self,
        row_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let Some(row) = self.rows.get(row_ix) else {
            return;
        };
        let mut tool = row.tool.clone();
        let slug = tool.display_name();
        let config_path = self.config_path.clone();

        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || {
                local_probe::probe_tool(&mut tool)?;
                Ok::<_, anyhow::Error>(tool)
            })
            .await;

            match result {
                Ok(tool) => {
                    let version = tool
                        .probe
                        .as_ref()
                        .map(|probe| probe.version.clone())
                        .unwrap_or_else(|| "未知".to_string());
                    let save_tool = tool.clone();
                    let _ = this.update(cx, |table, cx| {
                        if let Some(row) = table.delegate_mut().rows.get_mut(row_ix) {
                            row.tool = tool;
                        }
                        table.delegate_mut().sync_card(row_ix, cx);
                        cx.notify();
                    });
                    persist_tool_snapshot(config_path, save_tool).await;
                    push_note(
                        &this,
                        cx,
                        SharedString::from(format!("{slug} 本地版本：{version}")),
                        ToastKind::Success,
                    );
                }
                Err(e) => {
                    push_note(
                        &this,
                        cx,
                        SharedString::from(format!("{slug} 本地版本探测失败：{e:#}")),
                        ToastKind::Error,
                    );
                }
            }
        })
        .detach();
    }

    /// 触发某一行的异步流程。
    ///
    /// - `Mode::Check`：检测最新版本并记录 `last_checked`，不下载。
    /// - `Mode::Update`：检测 → 下载 → 解压 → 落版本。
    /// - `target`：`None` 装/查最新（现行行为）；`Some(tag)` 在 `Update` 时安装指定 tag
    ///   对应的 release（「用此版 / 回退」），从 `list_releases` 里按 tag 取。
    ///
    /// 铁律：所有 UI 状态变更都在 `this.update`（主线程 async 上下文）里完成；
    /// 阻塞 IO（GitHub 请求 / 下载 / 解压）一律丢进 `smol::unblock` 的线程池。
    /// 用 `spawn_in` 拿到带窗口的 `AsyncWindowContext`，以便弹出通知。
    pub fn trigger(
        &mut self,
        row_ix: usize,
        mode: Mode,
        target: Option<String>,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let Some(row) = self.rows.get_mut(row_ix) else {
            return;
        };
        // 已在进行中的行不重复触发。
        if matches!(
            row.status,
            ToolStatus::Checking | ToolStatus::Downloading { .. } | ToolStatus::Extracting
        ) {
            return;
        }
        // 手动源不联网检查。
        if matches!(row.tool.source, UpdateSource::Manual) {
            return;
        }

        let name = row.tool.name.clone();
        let source = row.tool.source.clone();
        let install_dir = row.tool.install_dir.clone();
        let pattern = row.tool.asset_pattern.clone();
        let current = row.tool.current_version.clone();
        let ignored = row.tool.ignored_tag.clone();
        let config_path = self.config_path.clone();

        row.status = ToolStatus::Checking;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            run_update(
                this,
                cx,
                mode,
                row_ix,
                name,
                source,
                install_dir,
                pattern,
                current,
                ignored,
                config_path,
                target,
            )
            .await;
        })
        .detach();
    }
}

// ============================================================================
// 路线 B：自绘 div 表格（替代 gpui-component `Table` 元素）。
//
// 为什么：内置 `Table` 行高只能从 `Size` 四选一、单元内边距跟着 `Size` 走，对不上
// my.html 的 `padding:11px 14px`，且无法画选中行的左侧 info 竖条（T-006）。这里用
// div 手搓表头 + 行，完全照 STYLE-GUIDE「表格」配方。`TableState` 仍作状态/逻辑容器
// （rows / cards / 异步管线不变），只是不再 `Table::new()` 渲染它。
// ============================================================================
impl ToolTableDelegate {
    /// 渲染整张表（表头 + 可滚动行区）。由 AppView 经 `self.table.update` 调用，
    /// 故 cx=`Context<TableState>`，行内按钮的 `cx.listener` 动作接线与原 `render_td` 同。
    pub fn render_table(
        &mut self,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> AnyElement {
        let theme = cx.theme();
        let head_fg = theme.table_head_foreground;
        let head_bg = theme.table_head;
        let border = theme.border;

        // 表头：全定宽单元 + 列右缘 grip pill + 末尾 flex 充填位（对齐 my.html：无竖分隔线）。
        let info = theme.info;
        let headers = ["工具", "来源", "版本", "状态", "上次检查", "操作"];
        let last_col = headers.len() - 1;

        // 先推进 grip 动画一帧（本帧渲染用推进后的 progress）。若有列仍在过渡，
        // 请求下一帧让动画继续 —— 这是从「元素挂载」解耦到「delegate 状态」的关键：
        // 切页重挂载时 progress 不丢、已落定则不请求帧（零空闲开销）。
        let grip_active = self.step_grip_anim();
        if grip_active {
            window.request_animation_frame();
        }

        let mut header = h_flex()
            .flex_shrink_0()
            .bg(head_bg)
            .border_b_1()
            .border_color(border)
            .text_color(head_fg)
            .text_size(px(style::font::SECONDARY));
        for (i, label) in headers.iter().enumerate() {
            // my.html `thead th .col-resize`：列右缘「居中短握把」。基态 3×16 border 色矮圆角条；
            // hover/拖拽该列时按减速曲线平滑过渡到 60% 高 + info 蓝 + 发光环（见 grip_pill）。
            // 最后一列「操作」无握把。
            //
            // 渲染态来自 `grip_anim[i].progress`（0~1），而非 `with_animation` —— 这样切页重挂载
            // 表格元素树时进度不丢、不闪，且移入/移出双向都有动画。
            let progress = self
                .grip_anim
                .get(i)
                .map(|g| g.progress)
                .unwrap_or(0.)
                .clamp(0., 1.);
            let cur_w = self.col_w[i];
            let cell = div()
                .relative()
                .w(px(cur_w))
                .flex_shrink_0()
                .py(px(style::table::HEAD_PY))
                .px(px(style::table::CELL_PX))
                .child(*label)
                .when(i != last_col, |c| {
                    c.child(
                        // 握把热区：列右缘 9px 宽贯穿全高，光标 col-resize。mouse_down 起拖、
                        // on_hover 翻 hovered_col 并设 grip 动画目标（双向减速过渡）；move/up 在根层接。
                        div()
                            .id(("col-grip", i))
                            .absolute()
                            .top_0()
                            .right(px(-4.))
                            .w(px(9.))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_col_resize()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |t, ev: &MouseDownEvent, window, cx| {
                                    let start_x = f32::from(ev.position.x);
                                    let mono = cx.theme().mono_font_family.clone();
                                    let d = t.delegate_mut();
                                    d.begin_col_drag(i, start_x, window, &mono);
                                    d.set_grip_target(i, 1.0);
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            )
                            .on_hover(cx.listener(move |t, hovered: &bool, _w, cx| {
                                let d = t.delegate_mut();
                                // 拖拽中不响应 hover 移出（grip 该一直亮到拖拽结束）。
                                let dragging = d.dragging_col.map(|(c, ..)| c) == Some(i);
                                if *hovered {
                                    d.hovered_col = Some(i);
                                    d.set_grip_target(i, 1.0);
                                } else if d.hovered_col == Some(i) {
                                    d.hovered_col = None;
                                    if !dragging {
                                        d.set_grip_target(i, 0.0);
                                    }
                                }
                                cx.notify();
                            }))
                            .child(grip_pill(progress, border, info)),
                    )
                });
            header = header.child(cell);
        }
        // 末尾 flex 充填位：列未占满容器时补白、占满后塌成 0（配合外层横滚）。
        let header = header.child(div().flex_1().min_w_0());

        // 行区：纵向可滚。每行错落入场（stagger）——首次挂载逐行 spring 浮入，
        // 切走再切回 Tools 页元素卸载重挂会自动重播（用稳定 id，无需额外状态）。
        let row_count = self.rows.len();
        let mut body = v_flex().id("tool-rows").flex_1().min_h_0();
        for ix in 0..row_count {
            body = body.child(row_enter(ix, self.render_row(ix, window, cx)));
        }
        let body = body.overflow_y_scrollbar();

        // 外层横向滚动 + 内层 `min_w 100%`：列总宽 < 容器 → 充填补白、不横滚；
        // > 容器 → 定宽单元(flex_shrink_0)撑大内层 → 出现横向滚动条，表头表体同步。
        div()
            .id("table-hscroll")
            .size_full()
            .overflow_x_scrollbar()
            .child(
                v_flex()
                    .h_full()
                    .min_w(relative(1.))
                    .child(header)
                    .child(body),
            )
            .into_any_element()
    }

    /// 渲染一行（六列）。命中态（弹卡打开 / 右键命中该行）→ 选中底 + 左侧 info 竖条（T-006）。
    fn render_row(
        &mut self,
        row_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> AnyElement {
        let theme = cx.theme();
        let row_border = theme.table_row_border;
        let hover_bg = theme.table_hover;
        let active_bg = theme.secondary;
        let info = theme.info;
        // 斑马纹：奇数行加底（沿用内置 Table 的 stripe 语义）。
        let is_stripe = !row_ix.is_multiple_of(2);
        let even_bg = theme.table_even;
        // T-006：该行是否处于「命中」态（⋯ 弹卡开着，或被右键选中）。
        let is_active = self.active_popover_row == Some(row_ix)
            || self.ctx_menu.map(|m| m.row) == Some(row_ix);

        // 命中态左侧 2px info 竖条：对齐 my.html `.ctx-row{box-shadow:inset 2px 0 0 info}`。
        // gpui 的 `border_color` 是**四边共用一色**、`BoxShadow` 不支持 inset，所以既不能用
        // `border_l`+二次 `border_color`（会把底边分隔线也染蓝——之前的 bug），也不能 inset 阴影。
        // 改用绝对定位的子条：`relative()` 行内挂一个 left0、2px 宽、贯穿全高的 info 实色 div，
        // 不占布局（不挤动单元），命中时才渲染。
        let mut row = h_flex()
            .id(("tool-row", row_ix))
            .relative()
            .w_full()
            .items_center()
            .border_b_1()
            .border_color(row_border)
            .when(is_active, |this| {
                this.bg(active_bg).child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(style::table::ACTIVE_BAR_W))
                        .bg(info),
                )
            })
            .when(!is_active && is_stripe, |this| this.bg(even_bg))
            .when(!is_active, |this| this.hover(move |s| s.bg(hover_bg)))
            // 右键：在光标处打开自定义 ctxmenu（记录行 + 窗口坐标）。
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |t, ev: &MouseDownEvent, _window, cx| {
                    let pos = ev.position;
                    t.delegate_mut().ctx_menu = Some(CtxMenu {
                        row: row_ix,
                        x: f32::from(pos.x),
                        y: f32::from(pos.y),
                    });
                    cx.notify();
                }),
            );

        for col_ix in 0..6 {
            let content = self.render_cell(row_ix, col_ix, window, cx);
            let cell = div()
                .w(px(self.col_w[col_ix]))
                .flex_shrink_0()
                .overflow_hidden() // 内容超出列宽时在本格内裁剪，绝不溢出到邻列
                .py(px(style::table::ROW_PY))
                .px(px(style::table::CELL_PX))
                .child(content);
            row = row.child(cell);
        }
        // 末尾 flex 充填位（与表头对齐：未占满补白、占满塌 0）。
        row = row.child(div().flex_1().min_w_0());
        row.into_any_element()
    }
}

impl TableDelegate for ToolTableDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }
    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }
    fn column(&self, ix: usize, _: &App) -> &Column {
        &self.columns[ix]
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        // 路线 B 下表格自绘，不再走 gpui-component Table，本 trait 方法实际不被调用；
        // 仍保留以满足 `TableState<D: TableDelegate>` 的约束，委托给共享的 `render_cell`。
        self.render_cell(row_ix, col_ix, window, cx)
    }
}

impl ToolTableDelegate {
    /// 单元格内容（六列）。被自绘的 `render_row` 与（名义上的）trait `render_td` 共用。
    fn render_cell(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> AnyElement {
        let row = &self.rows[row_ix];
        match col_ix {
            0 => div()
                .text_size(px(style::font::STRONG))
                .child(row.tool.display_name())
                .into_any_element(),
            1 => {
                // "来源"列 chip：my.html `.src-chip` 是 inline `<span>`，宽度由内容（"GitHub"）决定、
                // **不撑满 `<td>`**。gpui-component `Tag` 内部 `div().flex()` 无显式宽度，放进 block
                // 单元格（`cell` 是 `div().w(col_w)`，默认 Display::Block）会被撑满成整列宽——拖列宽
                // 时圆角胶囊跟着变大变小。修法：用 `h_flex` 把 chip 作 flex item 包起来（flex item
                // 默认 grow=0 → 宽度=内容宽），胶囊紧贴文字、不再随列宽变化。
                h_flex()
                    .items_center()
                    .child(
                        Tag::secondary()
                            .small()
                            .rounded_full()
                            .bg(gpui::transparent_black())
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_size(px(style::font::STRONG))
                            .child(row.tool.source.kind_label()),
                    )
                    .into_any_element()
            }
            2 => {
                // "版本"列：合并当前与最新，分两行显示（参考 design/my.html:690-697 的 .vcol 结构）
                // 当前版本优先 release tag，缺失时回退本地探测版本（D-001）。
                let current = row.tool.display_version().unwrap_or_else(|| "—".into());
                let mono_font = cx.theme().mono_font_family.clone();

                if let Some(release) = &row.latest {
                    let latest = release.tag_name.clone();
                    let tag_for_click = latest.clone();
                    let body = release.body.clone();
                    let name = row.tool.display_name();
                    let is_update_avail = matches!(row.status, ToolStatus::UpdateAvailable);
                    let latest_color = if is_update_avail {
                        cx.theme().info
                    } else {
                        cx.theme().muted_foreground
                    };

                    // my.html `.vercell`：inline-flex 一行内联——当前版本 + 箭头图标 + 最新版本，
                    // 整行可点击查看 notes。各文本段 `whitespace_nowrap` 防止窄列按字符换行。
                    h_flex()
                        .id(("latest-notes", row_ix))
                        .items_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .font_family(mono_font.clone())
                                .text_size(px(style::font::STRONG))
                                .child(current),
                        )
                        .child(
                            Icon::empty()
                                .path("icons/arrow.svg")
                                .size(px(style::dims::ICON_XS))
                                .flex_shrink_0()
                                .text_color(latest_color),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .font_family(mono_font)
                                .text_size(px(style::font::STRONG))
                                .text_color(latest_color)
                                .when(is_update_avail, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .child(latest),
                        )
                        .on_click(cx.listener(move |_this, _ev, window, cx| {
                            show_release_notes(window, cx, &name, &tag_for_click, body.as_deref());
                        }))
                        .into_any_element()
                } else {
                    // 没有 latest release，只显示当前版本
                    div()
                        .whitespace_nowrap()
                        .font_family(mono_font)
                        .text_size(px(style::font::STRONG))
                        .child(current)
                        .into_any_element()
                }
            }
            3 => render_status(&row.status, row_ix, cx),
            4 => {
                // my.html `.checked`：12px muted；未检查（null）→ faint 文字「从未」（非「—」）。
                // 存的是绝对 UTC 串，展示时转相对时间（2 小时前 / 昨天 / 3 天前），对齐 my.html rows.checked。
                let checked = row.tool.last_checked.clone();
                let (text, color) = match checked {
                    Some(s) => (
                        timefmt::relative_from_utc_string(&s),
                        cx.theme().muted_foreground,
                    ),
                    None => ("从未".into(), style::faint(cx.theme())),
                };
                div()
                    .text_size(px(style::font::STRONG))
                    .text_color(color)
                    .child(text)
                    .into_any_element()
            }
            5 => {
                // ⋯ 高级卡 + 快捷按钮（空闲行显示「检查」，其他行显示「更新」）。
                // 弹卡已自绘化（弃 gpui-component Popover）：kebab 只是个自绘图标钮，
                // 点击翻转 `active_popover_row`、canvas 静默回写按钮 bounds 供浮层锚定；
                // 浮层本体在 app 根层由 `AppView::render_popover_overlay` 据状态叠出。
                let is_idle = matches!(row.status, ToolStatus::Idle);
                let is_avail = matches!(row.status, ToolStatus::UpdateAvailable);
                let is_active = self.active_popover_row == Some(row_ix);
                let theme = cx.theme();
                let kebab_hover = theme.secondary;
                let kebab_active = theme.secondary_hover;
                let table_entity = cx.entity();

                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        btn(("update", row_ix))
                            .sm()
                            .label(if is_idle { "检查" } else { "更新" })
                            .map(|b| if is_avail { b.primary() } else { b })
                            .on_click(cx.listener(move |this, _ev, window, cx| {
                                let mode = if is_idle { Mode::Check } else { Mode::Update };
                                this.delegate_mut().trigger(row_ix, mode, None, window, cx);
                            })),
                    )
                    .child(
                        // 自绘 kebab：28×28 ghost 图标钮（对齐 my.html `.kebab`）。开着时常驻
                        // active 底，与浮层呼应。canvas 子元素静默回写本钮窗口 bounds（不 notify，
                        // 避免回流；点开时上一帧已测得，浮层即可锚定）。
                        div()
                            .id(("kebab", row_ix))
                            .relative()
                            .flex_shrink_0()
                            .size(px(style::dims::CONTROL_SM))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(style::radius::MD))
                            .cursor_pointer()
                            .when(is_active, |k| k.bg(kebab_active))
                            .when(!is_active, |k| k.hover(move |s| s.bg(kebab_hover)))
                            .child(
                                Icon::empty()
                                    .path("icons/dots.svg")
                                    .size(px(style::dims::ICON_SM)),
                            )
                            .child(
                                canvas(
                                    move |bounds, _, cx| {
                                        table_entity.update(cx, |t, _| {
                                            t.delegate_mut().kebab_bounds.insert(row_ix, bounds);
                                        });
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .size_full(),
                            )
                            // mouse_down 翻转弹卡开关。用 mouse_down（非 click）以便 stop_propagation，
                            // 避免冒泡到根层捕获层把刚开的浮层立即关掉（同右键菜单本体的处理）。
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |t, _ev, _w, cx| {
                                    // 用**渲染期快照** `is_active`（move 进闭包）判 toggle，而非读实时
                                    // `active_popover_row`——根层全屏捕获层绘制在表格之上、冒泡时先 fire
                                    // 其 `close_popover` 把实时状态改成 None，kebab 随后再读就会误判「已关」
                                    // 又重开（同钮永远关不掉）。锚定渲染那一刻的 is_active 后，无论捕获层与
                                    // kebab 谁先 fire，命中「开着的钮」都收敛为关。这正是 gpui Popover 的
                                    // 「force set open」套路（popover.rs 注释明说此竞态）。
                                    let d = t.delegate_mut();
                                    if is_active {
                                        d.active_popover_row = None;
                                    } else {
                                        d.popover_seq = d.popover_seq.wrapping_add(1);
                                        d.active_popover_row = Some(row_ix);
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            ),
                    )
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    /// 关闭自定义右键菜单。
    pub fn close_ctx_menu(&mut self, cx: &mut Context<TableState<Self>>) {
        if self.ctx_menu.is_some() {
            self.ctx_menu = None;
            cx.notify();
        }
    }

    /// 关闭当前打开的 ⋯ 弹卡（外点 / 动作触发）。
    pub fn close_popover(&mut self, cx: &mut Context<TableState<Self>>) {
        if self.active_popover_row.is_some() {
            self.active_popover_row = None;
            cx.notify();
        }
    }

    /// 自绘 ⋯ 弹卡浮层本体（对齐 my.html `.popover`：320 定宽、`r-lg`(12) 圆角、border + shadow-3、**无外壳 padding**）。
    ///
    /// 弃 gpui-component `Popover` 后由此自绘外壳——它强制把内容套进 `popover_style().p_3()`
    /// （8px 圆角 + 13px 内距），content 闭包够不到外层、做不出设计稿的 12px 圆角。
    /// **不复制那层 13px 外缘 padding**：设计稿 `.popover{width:320px;overflow:hidden}` 自身无 padding，
    /// 留白由各分区**贴边自带内边距**承担（`.phead` 11/13、`.pseg` 11/13/12、`.pbody` 3/13/6、
    /// `.pmenu` 6）。故外壳只给 bg/border/圆角/阴影/裁剪；卡内 `render_main` 各分区补贴边 padding、
    /// 根容器去掉 `gap`（区间靠分区自身 padding + border，非外部 gap）。卡内横滑栈的 `CARD_W` 固定宽
    /// 是卡内部几何、在外壳里正好撑满 320。
    /// 返回 None=无打开的弹卡。锚定坐标由 [`popover_anchor`] 提供，定位在 `AppView` 根层完成。
    pub fn render_popover_card(&mut self, cx: &mut Context<TableState<Self>>) -> Option<AnyElement> {
        let row_ix = self.active_popover_row?;
        let card = self.cards.get(row_ix)?.clone();
        let theme = cx.theme();
        Some(
            div()
                .w(px(style::dims::CARD_W))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .rounded(px(style::radius::LG))
                .shadow_lg()
                .overflow_hidden()
                // 吞掉卡内 mouse_down，避免冒泡到根层捕获层把自己关掉（同右键菜单本体）。
                .on_mouse_down(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
                .child(card)
                .into_any_element(),
        )
    }

    /// 当前打开弹卡的锚点：kebab 按钮窗口 bounds（浮层据此锚到其下方右对齐 / 上翻）。
    /// 无打开弹卡或该行 kebab 尚未测得 bounds 时返回 None。
    pub fn popover_anchor(&self) -> Option<Bounds<Pixels>> {
        let row_ix = self.active_popover_row?;
        self.kebab_bounds.get(&row_ix).copied()
    }

    /// 当前打开弹卡的已测高度（卡 `ToolCard` 自身 canvas 测得，窗口坐标系）。
    /// 供浮层判方向：kebab 下方放不下整卡时上翻。卡未测得高度（从未开过）时返回 None，
    /// 调用方退回「下展」（首开那一帧无高度，下展是安全默认；测到后下一帧即修正）。
    pub fn popover_card_height(&self, cx: &App) -> Option<f32> {
        let row_ix = self.active_popover_row?;
        self.cards.get(row_ix).and_then(|card| card.read(cx).measured_height())
    }

    /// C-001：自绘右键上下文菜单（对齐 my.html `.ctxmenu`：标题头 + 三列网格项 + 危险项红 hover）。
    /// 在 app 根层按记录的窗口坐标定位渲染（见 AppView::render）。返回 None=无打开的菜单。
    pub fn render_ctx_menu(&mut self, cx: &mut Context<TableState<Self>>) -> Option<AnyElement> {
        let menu = self.ctx_menu?;
        let row_ix = menu.row;
        let row = self.rows.get(row_ix)?;

        let theme = cx.theme();
        let popover_bg = theme.popover;
        let border = theme.border;
        let row_border = theme.table_row_border;
        let muted = theme.muted_foreground;
        let info = theme.info;
        let danger = theme.danger;
        let danger_tint = style::soft_tint(danger);
        let secondary_hover = theme.secondary_hover;
        let radius_lg = theme.radius_lg;
        let mono = theme.mono_font_family.clone();

        let name = row.tool.display_name();
        let is_idle = matches!(row.status, ToolStatus::Idle);
        let is_avail = matches!(row.status, ToolStatus::UpdateAvailable);
        let is_ok = matches!(row.status, ToolStatus::UpToDate);
        let cur = row.tool.display_version().unwrap_or_else(|| "—".into());
        let latest = row
            .latest
            .as_ref()
            .map(|r| r.tag_name.clone())
            .unwrap_or_default();
        let install_dir = row.tool.install_dir.clone();
        let repo_url = row.tool.source.repo_url();
        let release_list_url = row.tool.source.releases_url();

        // —— 标题头：名称 + 版本态（未检查 / 已最新 / 当前→最新）——
        let head = h_flex()
            .items_center()
            .gap_1p5()
            .px(px(style::ctxmenu::ITEM_PX))
            .pt(px(6.))
            .pb(px(8.))
            .border_b_1()
            .border_color(row_border)
            .child(
                div()
                    .flex_1()
                    .text_size(px(style::font::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .child(name.clone()),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .font_family(mono.clone())
                    .text_size(px(style::font::LABEL))
                    .text_color(muted)
                    .map(|el| {
                        if is_idle {
                            el.child("未检查")
                        } else if is_ok {
                            el.child(div().text_color(theme.success).child("已最新"))
                        } else if is_avail {
                            el.child(cur.clone())
                                .child(
                                    Icon::empty()
                                        .path("icons/arrow.svg")
                                        .size(px(12.))
                                        .text_color(muted),
                                )
                                .child(div().text_color(info).child(latest.clone()))
                        } else {
                            el
                        }
                    }),
            );

        // —— 菜单项 helper：图标 + 文案 +（可选）快捷键；danger 项红 hover ——
        let separator = || {
            div()
                .h(px(1.))
                .mx(px(7.))
                .my(px(5.))
                .bg(row_border)
        };

        let mut list = v_flex()
            .child(head)
            .pt(px(5.));

        // 更新 / 重新安装（avail 或 ok 才有）。
        if is_avail || is_ok {
            let label = if is_ok {
                format!("重新安装 {cur}")
            } else {
                format!("立即更新到 {latest}")
            };
            let icon = if is_ok { "icons/rotate.svg" } else { "icons/down.svg" };
            // my.html(1626)：ok「重新安装」无快捷键；只有 avail「立即更新」带 Enter。
            // （Ctrl R 是「仅检查更新」的，别和这里重复。）
            let kbd = if is_ok { None } else { Some("Enter") };
            list = list.child(ctx_item(
                ("ctx-update", row_ix),
                icon,
                label,
                kbd,
                true, // avail→更新、ok→重新安装，两态都可点
                false,
                muted,
                info,
                danger_tint,
                secondary_hover,
                cx.listener(move |this, _ev, window, cx| {
                    this.delegate_mut().close_ctx_menu(cx);
                    this.delegate_mut().trigger(row_ix, Mode::Update, None, window, cx);
                }),
            ));
        }
        // 检查更新。
        list = list.child(ctx_item(
            ("ctx-check", row_ix),
            "icons/refresh.svg",
            if is_idle { "检查更新".into() } else { "仅检查更新".into() },
            Some("Ctrl R"),
            true, // 任何时候都能检查更新
            false,
            muted,
            info,
            danger_tint,
            secondary_hover,
            cx.listener(move |this, _ev, window, cx| {
                this.delegate_mut().close_ctx_menu(cx);
                this.delegate_mut().trigger(row_ix, Mode::Check, None, window, cx);
            }),
        ));
        // 检测本地版本。
        list = list.child(ctx_item(
            ("ctx-probe", row_ix),
            "icons/search.svg",
            "检测本地版本".into(),
            None,
            true, // 本地探测不依赖联网，始终可点
            false,
            muted,
            info,
            danger_tint,
            secondary_hover,
            cx.listener(move |this, _ev, window, cx| {
                this.delegate_mut().close_ctx_menu(cx);
                this.delegate_mut().probe_local(row_ix, window, cx);
            }),
        ));
        list = list.child(separator());
        // 在资源管理器中打开。
        {
            let dir_exists = !install_dir.as_os_str().is_empty();
            list = list.child(ctx_item(
                ("ctx-folder", row_ix),
                "icons/folder.svg",
                "在资源管理器中打开".into(),
                None,
                dir_exists, // 安装目录非空才可打开
                false,
                muted,
                info,
                danger_tint,
                secondary_hover,
                cx.listener(move |this, _ev, _window, cx| {
                    this.delegate_mut().close_ctx_menu(cx);
                    cx.open_with_system(&install_dir);
                }),
            ));
        }
        // 打开仓库主页。
        {
            let repo_url = repo_url.clone();
            list = list.child(ctx_item(
                ("ctx-repo", row_ix),
                "icons/ext.svg",
                "打开仓库主页".into(),
                None,
                repo_url.is_some(),
                false,
                muted,
                info,
                danger_tint,
                secondary_hover,
                cx.listener(move |this, _ev, _window, cx| {
                    this.delegate_mut().close_ctx_menu(cx);
                    if let Some(u) = &repo_url {
                        cx.open_url(u);
                    }
                }),
            ));
        }
        // 打开 release 页。my.html `D(!idle)`：未检查时置灰（不知道有无 release）。
        {
            let release_list_url = release_list_url.clone();
            list = list.child(ctx_item(
                ("ctx-release", row_ix),
                "icons/ext.svg",
                "打开 release 页".into(),
                None,
                !is_idle && release_list_url.is_some(),
                false,
                muted,
                info,
                danger_tint,
                secondary_hover,
                cx.listener(move |this, _ev, _window, cx| {
                    this.delegate_mut().close_ctx_menu(cx);
                    if let Some(u) = &release_list_url {
                        cx.open_url(u);
                    }
                }),
            ));
        }
        list = list.child(separator());
        // 编辑…
        list = list.child(ctx_item(
            ("ctx-edit", row_ix),
            "icons/edit.svg",
            "编辑…".into(),
            None,
            true, // 编辑始终可用
            false,
            muted,
            info,
            danger_tint,
            secondary_hover,
            cx.listener(move |this, _ev, _window, cx| {
                let delegate = this.delegate_mut();
                delegate.close_ctx_menu(cx);
                delegate.pending_edit_idx = Some(row_ix);
                cx.notify();
            }),
        ));
        // 忽略此版本。
        {
            let latest_tag = latest.clone();
            let label = if is_avail {
                format!("忽略此版本 {latest}")
            } else {
                "忽略此版本".into()
            };
            list = list.child(ctx_item(
                ("ctx-ignore", row_ix),
                "icons/eyeoff.svg",
                label,
                None,
                is_avail,
                false,
                muted,
                info,
                danger_tint,
                secondary_hover,
                cx.listener(move |this, _ev, _window, cx| {
                    this.delegate_mut().close_ctx_menu(cx);
                    if !latest_tag.is_empty() {
                        this.delegate_mut().ignore_version(row_ix, latest_tag.clone(), cx);
                    }
                }),
            ));
        }
        list = list.child(separator());
        // 从列表移除（危险项）。仅停止追踪、不删除已安装文件，可重新添加恢复。
        {
            let name = name.clone();
            list = list.child(ctx_item(
                ("ctx-remove", row_ix),
                "icons/trash.svg",
                "从列表移除".into(),
                Some("Del"),
                true,
                true, // danger
                muted,
                info,
                danger_tint,
                secondary_hover,
                cx.listener(move |this, _ev, _window, cx| {
                    let name = name.clone();
                    let app = this.delegate().app.clone();
                    this.delegate_mut().remove_row(row_ix, cx);
                    if let Some(app) = app {
                        let _ = app.update(cx, |app, cx| {
                            app.push_toast(format!("已从列表移除 {name}"), ToastKind::Success, cx);
                        });
                    }
                }),
            ));
        }

        Some(
            div()
                .min_w(px(style::ctxmenu::MIN_W))
                .p(px(style::ctxmenu::PAD))
                .bg(popover_bg)
                .border_1()
                .border_color(border)
                .rounded(radius_lg)
                .shadow_lg()
                // 吞掉菜单内的右键，避免再触发行的 contextmenu。
                .on_mouse_down(MouseButton::Right, |_ev, _w, cx| cx.stop_propagation())
                .child(list)
                .into_any_element(),
        )
    }
}

/// 单个右键菜单项（三列：前导图标 / 文案 / 可选快捷键）。`disabled_when_false` 控制可点态，
/// `is_danger` 走红色文字 + 红 hover 底。
#[allow(clippy::too_many_arguments)]
fn ctx_item(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: String,
    kbd: Option<&'static str>,
    enabled: bool,
    is_danger: bool,
    muted: Hsla,
    _info: Hsla,
    danger_tint: style::SoftTint,
    secondary_hover: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    // enabled 取 false 表示该项禁用（置灰、不可点）。注意「无快捷键」用 None，不要混。
    // 普通项文字继承环境前景（不设色）；danger 用红、置灰用 muted。
    let lead_color = if is_danger { danger_tint.fg } else { muted };
    let hover_bg = if is_danger { danger_tint.bg } else { secondary_hover };

    let base = h_flex()
        .id(id)
        .w_full()
        .items_center()
        .gap_2p5()
        .px(px(style::ctxmenu::ITEM_PX))
        .py(px(style::ctxmenu::ITEM_PY))
        .rounded(px(style::radius::MD))
        .text_size(px(style::font::STRONG));

    if !enabled {
        // 禁用态：置灰、不接事件。
        return base
            .text_color(muted.opacity(0.5))
            .child(
                div()
                    .w(px(style::ctxmenu::LEAD_W))
                    .child(Icon::empty().path(icon).size(px(16.)).text_color(muted.opacity(0.5))),
            )
            .child(div().flex_1().child(label))
            .into_any_element();
    }

    base.when(is_danger, |el| el.text_color(danger_tint.fg))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(
            div()
                .w(px(style::ctxmenu::LEAD_W))
                .child(Icon::empty().path(icon).size(px(16.)).text_color(lead_color)),
        )
        .child(div().flex_1().child(label))
        .when_some(kbd, |el, k| {
            el.child(
                div()
                    .text_size(px(style::font::MICRO))
                    .text_color(muted.opacity(0.7))
                    .child(k),
            )
        })
        .on_click(on_click)
        .into_any_element()
}

/// grip pill：按当前动画进度 `progress`（0~1）渲染握把 + 光圈，对齐 my.html
/// `.col-resize::after` 的 `height:60%` + info 蓝 + 发光环（spread 3px、`info@16%`）。
/// 表头高度 = `HEAD_PY*2 + 行高` ≈ 30px → 60% ≈ 18px。
///
/// **进度来源**：`progress` 由 `ToolTableDelegate::grip_anim[i].progress` 逐帧驱动
/// （见 `step_grip_anim` + `render_table` 里的 `request_animation_frame`），**不**用
/// `with_animation`。这样把动画进度从「元素挂载生命周期」解耦：切页重挂载表格元素树时
/// progress 不丢（已落定则渲染基态、不闪），移入/移出双向都按减速曲线平滑过渡。
///
/// **颜色插值**：灰→蓝走 RGB 空间（`lerp_rgb`），避免 HSLA 色相环绕行产生「灰→绿→蓝」。
///
/// **光圈**：gpui `BoxShadow` 的 `spread_radius` 不可靠，改用绝对定位叠加层
/// （尺寸 +6px、`info@16%`），对齐 my.html `box-shadow: 0 0 0 3px color-mix(info 16%)`。
fn grip_pill(progress: f32, border: Hsla, info: Hsla) -> AnyElement {
    // 表头高度 ≈ HEAD_PY*2 + 文字行高(12px) = 9*2 + 12 = 30px；60% ≈ 18px。
    const LIT_HEIGHT: f32 = 18.;
    const GLOW_SPREAD: f32 = 6.; // my.html: spread 3px × 2 边 = 总宽 +6px
    let p = progress.clamp(0., 1.);

    // 进度≈0：纯静态基态（3×16 灰圆角条），不建光圈层，省一个子元素。
    if p < 0.001 {
        return div()
            .w(px(3.))
            .h(px(16.))
            .rounded_full()
            .bg(border)
            .into_any_element();
    }

    // 握把主体高度 + 光圈高度都按 p 插值；颜色 RGB 插值；光圈透明度 16% × p。
    let bar_h = 16. + (LIT_HEIGHT - 16.) * p;
    let glow_h = 16. + GLOW_SPREAD + (LIT_HEIGHT - 16.) * p;
    let bar_color = lerp_rgb(border, info, p);

    div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .child(
            // 光圈层：绝对定位、居中、尺寸略大、info @ (16% × p)
            div()
                .absolute()
                .w(px(3. + GLOW_SPREAD))
                .h(px(glow_h))
                .rounded_full()
                .bg(info.opacity(0.16 * p)),
        )
        .child(
            // 握把主体：3px 宽，高度 16→18，颜色 灰→蓝（RGB 插值）
            div().w(px(3.)).h(px(bar_h)).rounded_full().bg(bar_color),
        )
        .into_any_element()
}

/// RGB 空间线性插值（修复 HSLA 插值的「灰→绿→蓝」色相环绕行问题）。
///
/// **为什么不用 HSLA**：灰色（低饱和度）到彩色（高饱和度）的 HSLA 插值会在色相环上
/// 走捷径，导致中间状态经过非预期的颜色（如灰→绿→蓝）。RGB 插值保证单调过渡。
fn lerp_rgb(a: Hsla, b: Hsla, t: f32) -> Hsla {
    // 先转为 Rgba（gpui 内部是 HSLA，需手动转 RGB）
    let rgba_a = a.to_rgb();
    let rgba_b = b.to_rgb();
    // RGB 各分量线性插值
    let r = rgba_a.r + (rgba_b.r - rgba_a.r) * t;
    let g = rgba_a.g + (rgba_b.g - rgba_a.g) * t;
    let b_val = rgba_a.b + (rgba_b.b - rgba_a.b) * t;
    let alpha = a.a + (b.a - a.a) * t;
    // 转回 Hsla（gpui 内部表示）
    Hsla::from(gpui::Rgba { r, g, b: b_val, a: alpha })
}

/// 表格行错落入场（stagger）：每行从下方 `offset::ROW` 浮入 + 淡入，第 `ix` 行延迟
/// `STAGGER*ix` 起播，用 spring 曲线的轻微 overshoot 制造「弹一下到位」的存在感。
///
/// **手法**：单条 `Animation`，时长 = 该行的延迟 + 单行时长。把延迟段「hold 在 0」、
/// 其后才把局部进度喂 spring——这样无需多条 Animation 或额外状态，just works。用稳定 id
/// `("row-enter", ix)`：首次挂载播一次；切走再切回 Tools 页元素树卸载重挂 → 自动重播。
/// 延迟按行号封顶（cap 8 行），避免行多时末行等太久。
fn row_enter(ix: usize, row: AnyElement) -> AnyElement {
    let cap_ix = ix.min(8);
    let delay = style::motion::dur::STAGGER.as_secs_f32() * cap_ix as f32;
    let active = style::motion::dur::ROW.as_secs_f32();
    let total = delay + active;
    div()
        .relative()
        .child(row)
        .with_animation(
            ("row-enter", ix),
            // 时长 = 延迟 + 单行时长；easing 在闭包内按「先 hold 后 spring」自行重映射，
            // 故这里用线性，把时间轴原样交给闭包处理。
            Animation::new(Duration::from_secs_f32(total)),
            move |this, t| {
                // t 是 0..1 的线性整体进度；换算回「已过秒数」再切出该行的局部进度。
                let elapsed = t * total;
                let local = if elapsed <= delay {
                    0.0
                } else {
                    ((elapsed - delay) / active).clamp(0.0, 1.0)
                };
                let s = style::motion::spring_value(local);
                this.opacity(local.clamp(0.0, 1.0))
                    .top(px((1.0 - s) * style::motion::offset::ROW))
            },
        )
        .into_any_element()
}

/// 状态列：下载时用进度条；其余用「彩色圆点 + 文案」。`UpdateAvailable` 的圆点带呼吸脉冲。
fn render_status(s: &ToolStatus, row_ix: usize, cx: &App) -> AnyElement {
    if let ToolStatus::Downloading { received, total } = s {
        let pct = if *total > 0 {
            (*received as f32) * 100.0 / (*total as f32)
        } else {
            0.0
        };
        return h_flex()
            .gap_2()
            .items_center()
            .child(div().w(px(90.)).child(Progress::new().value(pct)))
            .child(format!("{pct:.0}%"))
            .into_any_element();
    }

    let theme = cx.theme();
    // 圆点配色 + 是否脉冲：idle=弱化、检查/解压/有更新=info、已最新=success、错误=danger。
    let (color, pulse) = match s {
        ToolStatus::Idle => (theme.muted_foreground, false),
        ToolStatus::Checking | ToolStatus::Extracting => (theme.info, false),
        ToolStatus::UpdateAvailable => (theme.info, true),
        ToolStatus::UpToDate => (theme.success, false),
        ToolStatus::Error(_) => (theme.danger, false),
        ToolStatus::Downloading { .. } => unreachable!("已在上方处理"),
    };

    let dot = div().size(px(7.)).rounded_full().bg(color);
    let dot = if pulse {
        dot.with_animation(
            ("status-pulse", row_ix),
            Animation::new(style::motion::dur::PULSE)
                .repeat()
                .with_easing(pulsating_between(0.35, 1.0)),
            |this, delta| this.opacity(delta),
        )
        .into_any_element()
    } else {
        dot.into_any_element()
    };

    h_flex()
        .gap_2()
        .items_center()
        .text_size(px(style::font::STRONG))
        .text_color(color)
        .child(dot)
        .child(status_text(s))
        .into_any_element()
}

/// 清洗 release notes markdown，**防止 gpui-component 渲染器在 Windows ~1MB 主线程栈上栈溢出崩溃**。
///
/// 根因：`TextView::markdown` 的渲染走 `node::render_block`/`render_list_item` 递归（无深度上限），
/// 叠加 gpui 自身的布局递归，深嵌套/超长/含原始 HTML 的 notes 会把主线程栈撑爆（`0xC000041D`）。
/// 解析与渲染都在主线程内部进行、无法外部拦截，故只能在喂进去之前先「拆弹」：
/// 1. 限制总长度（GitHub notes 极少超过 24KB，超出截断）。
/// 2. 压平列表/引用的嵌套缩进（深嵌套是递归的主要触发源）。
/// 3. 剥除原始 HTML 标签（`<details>`/嵌套 `<div>` 会触发第二条递归引擎 html5ever）。
pub(crate) fn sanitize_release_notes(raw: &str) -> String {
    const MAX_LEN: usize = 24 * 1024; // GitHub notes 极少超过此长度
    const MAX_INDENT: usize = 8; // 列表嵌套缩进上限（空格数）
    const MAX_QUOTES: usize = 2; // 引用嵌套深度上限

    // 按字符边界安全截断（不在多字节中间切断）。
    let raw = if raw.len() > MAX_LEN {
        let mut end = MAX_LEN;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        &raw[..end]
    } else {
        raw
    };

    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        // 1) 压平前导缩进（嵌套列表）到 MAX_INDENT。
        let indent = line.len() - line.trim_start().len();
        let body = &line[indent..];
        let clamped = indent.min(MAX_INDENT);

        // 2) 压平引用深度（"> > > ..."）。
        let mut rest = body;
        let mut quotes = 0usize;
        while let Some(r) = rest.strip_prefix('>') {
            quotes += 1;
            rest = r.strip_prefix(' ').unwrap_or(r);
        }
        let quotes = quotes.min(MAX_QUOTES);

        for _ in 0..clamped {
            out.push(' ');
        }
        for _ in 0..quotes {
            out.push_str("> ");
        }
        // 3) 剥除原始 HTML 标签（含 `<...>` 的尖括号片段），避免 html5ever 递归引擎。
        out.push_str(&strip_html_tags(rest));
        out.push('\n');
    }
    out
}

/// 剥除一行里的 HTML 标签（`<...>` 片段），保留标签外的文本。用于 release notes 清洗。
fn strip_html_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut depth = 0usize;
    for ch in line.chars() {
        match ch {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// 剥除行内 markdown 标记（`**bold**` / `*it*` / `` `code` `` / `[text](url)`），只留可读文本。
/// 纯文本渲染器用——我们不渲染富文本，但要去掉这些标记符号免得满屏 `**`/反引号。
fn strip_inline_marks(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            // `**` / `*` / `` ` `` / `_` 强调标记：跳过标记符本身，保留中间文本。
            b'*' | b'`' | b'_' | b'~' => {
                i += 1;
            }
            // `[text](url)` → 只保留 text。
            b'[' => {
                if let Some(close) = line[i + 1..].find(']') {
                    let text = &line[i + 1..i + 1 + close];
                    out.push_str(text);
                    let after = i + 1 + close + 1;
                    // 跳过紧随的 `(...)` 链接目标。
                    if line[after..].starts_with('(') && let Some(paren) = line[after..].find(')') {
                        i = after + paren + 1;
                        continue;
                    }
                    i = after;
                    continue;
                }
                out.push('[');
                i += 1;
            }
            _ => {
                // 按字符边界推进（多字节 UTF-8 安全）。
                let ch = line[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

/// 把 release notes（markdown）渲染成**扁平纯文本视图**，**根除 `TextView::markdown` 的栈溢出**。
///
/// 背景：gpui-component 0.5.1 的 markdown 渲染走 `node::render_block`/`render_list_item` 无深度上限
/// 递归（解析+渲染都在主线程内部），深嵌套 notes 会撑爆 Windows ~1MB 主线程栈而崩溃（`0xC000041D`）。
/// 库版本锁定不能改，清洗输入也拦不全。故彻底绕开它：按行解析成扁平 `v_flex`，每行一个 `div`
/// （兄弟节点是**迭代**不是递归，gpui 文本布局对单行也是迭代的），稳定性优先。
///
/// 代价：失去富文本（加粗/链接高亮/可选中复制）。release notes 是锦上添花，纯文本完全可读，
/// 权衡下取稳。保留的层次：标题加粗放大、列表带 • 前缀与缩进、引用左竖线 + 弱化、代码等宽浅底。
pub(crate) fn render_release_notes_body(raw: &str, cx: &App) -> AnyElement {
    let cleaned = sanitize_release_notes(raw);
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let faint = style::faint(theme);
    let mono = theme.mono_font_family.clone();
    let code_tint = style::soft_tint(theme.muted_foreground);
    let quote_border = theme.border;

    let mut col = v_flex().gap(px(3.)).w_full();
    let mut in_code = false;

    for line in cleaned.lines() {
        let trimmed = line.trim_start();

        // 代码围栏 ``` 开关：围栏行本身不渲染。
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }

        // 代码块内：等宽、浅底、原样（不剥标记）。
        if in_code {
            col = col.child(
                div()
                    .w_full()
                    .px(px(8.))
                    .py(px(2.))
                    .bg(code_tint.bg)
                    .font_family(mono.clone())
                    .text_size(px(style::font::SECONDARY))
                    .text_color(fg)
                    .child(SharedString::from(line.to_string())),
            );
            continue;
        }

        // 空行：留一道小间隔。
        if trimmed.is_empty() {
            col = col.child(div().h(px(4.)));
            continue;
        }

        // 标题 `#`..`######`：去 # 加粗放大。
        if let Some(rest) = trimmed.strip_prefix('#') {
            let level = 1 + rest.chars().take_while(|&c| c == '#').count();
            let text = trimmed.trim_start_matches('#').trim();
            let size = match level {
                1 => style::font::SEC_H,
                2 => style::font::STRONG + 2.,
                _ => style::font::STRONG,
            };
            col = col.child(
                div()
                    .w_full()
                    .pt(px(4.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(size))
                    .text_color(fg)
                    .child(SharedString::from(strip_inline_marks(text))),
            );
            continue;
        }

        // 引用 `>`：左竖线 + 弱化文字。
        if let Some(rest) = trimmed.strip_prefix('>') {
            let text = strip_inline_marks(rest.trim_start());
            col = col.child(
                div()
                    .w_full()
                    .border_l_2()
                    .border_color(quote_border)
                    .pl(px(8.))
                    .text_size(px(style::font::SECONDARY))
                    .text_color(muted)
                    .child(SharedString::from(text)),
            );
            continue;
        }

        // 列表项 `-` / `*` / `+` / `1.`：• 前缀 + 按原缩进缩进。
        let indent = line.len() - trimmed.len();
        let is_ul = trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("+ ");
        let is_ol = {
            let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
            digits > 0 && trimmed[digits..].starts_with(". ")
        };
        if is_ul || is_ol {
            let body = if is_ul {
                &trimmed[2..]
            } else {
                let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
                &trimmed[digits + 2..]
            };
            col = col.child(
                h_flex()
                    .w_full()
                    .gap(px(6.))
                    .pl(px(8. + indent as f32 * 2.))
                    .items_start()
                    .child(div().text_color(faint).child("•"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(style::font::SECONDARY))
                            .text_color(fg)
                            .child(SharedString::from(strip_inline_marks(body))),
                    ),
            );
            continue;
        }

        // 普通段落。
        col = col.child(
            div()
                .w_full()
                .text_size(px(style::font::SECONDARY))
                .text_color(fg)
                .child(SharedString::from(strip_inline_marks(trimmed))),
        );
    }

    col.into_any_element()
}

/// 弹出对话框显示 release notes。
pub(crate) fn show_release_notes(
    window: &mut Window,
    cx: &mut App,
    slug: &str,
    tag: &str,
    body: Option<&str>,
) {
    let title = SharedString::from(format!("{} {}", slug, tag));
    let raw = body.unwrap_or("（无 release notes）").to_string();

    window.open_dialog(cx, move |dialog, _window, cx| {
        dialog.title(title.clone()).alert().width(px(600.)).child(
            v_flex()
                .p_4()
                .max_h(px(400.))
                .overflow_y_scrollbar()
                // release notes 走扁平纯文本渲染（绕开 TextView::markdown 的栈溢出递归）。
                .child(render_release_notes_body(&raw, cx)),
        )
    });
}

fn status_text(s: &ToolStatus) -> String {
    match s {
        ToolStatus::Idle => "—".into(),
        ToolStatus::Checking => "检查中…".into(),
        ToolStatus::UpdateAvailable => "有新版本".into(),
        ToolStatus::UpToDate => "已最新".into(),
        ToolStatus::Downloading { received, total } => {
            if *total > 0 {
                format!("下载 {}%", received * 100 / total)
            } else {
                "下载中…".into()
            }
        }
        ToolStatus::Extracting => "解压中…".into(),
        ToolStatus::Error(e) => format!("错误：{e}"),
    }
}

/// 在某一行上写入新状态（窗口已关闭时静默忽略）。
fn set_status(
    this: &WeakEntity<TableState<ToolTableDelegate>>,
    cx: &mut AsyncWindowContext,
    row_ix: usize,
    status: ToolStatus,
) {
    let _ = this.update(cx, |t, cx| {
        if let Some(row) = t.delegate_mut().rows.get_mut(row_ix) {
            row.status = status;
        }
        cx.notify();
    });
}

/// 弹出一条底部居中 toast（经 delegate 持有的 `WeakEntity<AppView>` 上提到 `push_toast`；E-027）。
///
/// toast 单条显示、新条覆盖旧条，天然「同时只一条」，故不再需要旧 `push_notification` 的
/// `slug` id 去重。窗口/视图已销毁时静默忽略。
fn push_note(
    this: &WeakEntity<TableState<ToolTableDelegate>>,
    cx: &mut AsyncWindowContext,
    text: SharedString,
    kind: ToastKind,
) {
    let _ = this.update(cx, |t, cx| {
        if let Some(app) = t.delegate().app.clone() {
            let _ = app.update(cx, |app, cx| app.push_toast(text, kind, cx));
        }
    });
}

/// 持久化某工具的版本/检查时间（后台 load→改→save，按 source + install_dir 定位）。
async fn persist(
    config_path: PathBuf,
    source: UpdateSource,
    install_dir: PathBuf,
    tag: Option<String>,
    ver: Option<String>,
    checked: Option<String>,
) {
    let _ = smol::unblock(move || {
        let mut cfg = config::load(&config_path).unwrap_or_default();
        if let Some(t) = cfg
            .tools
            .iter_mut()
            .find(|t| t.source == source && t.install_dir == install_dir)
        {
            if tag.is_some() {
                t.current_tag = tag;
            }
            if ver.is_some() {
                t.current_version = ver;
            }
            if checked.is_some() {
                t.last_checked = checked;
            }
        }
        config::save(&cfg, &config_path)
    })
    .await;
}

/// 持久化整条工具快照（本地探测会更新 probe/current_version/exes/entry）。
async fn persist_tool_snapshot(config_path: PathBuf, tool: TrackedTool) {
    let _ = smol::unblock(move || {
        let mut cfg = config::load(&config_path).unwrap_or_default();
        if let Some(existing) = cfg
            .tools
            .iter_mut()
            .find(|t| t.source == tool.source && t.install_dir == tool.install_dir)
        {
            *existing = tool;
        }
        config::save(&cfg, &config_path)
    })
    .await;
}

/// 完整的检测/更新流程（运行在 `spawn_in` 出来的 async 任务里）。
///
/// `target`：`None` 走「最新」分支（fetch_latest，含 up_to_date 早退）；`Some(tag)` 且
/// `mode==Update` 时走「显式选版」分支——从 `list_releases` 按 tag 取对应 release，跳过
/// up_to_date 早退（用户主动装/回退），不覆盖「最新版本」列。两分支拿到 `release` 后
/// 共用「选包 → 下载 → 解压 → 落版本」尾段。
#[allow(clippy::too_many_arguments)]
async fn run_update(
    this: WeakEntity<TableState<ToolTableDelegate>>,
    cx: &mut AsyncWindowContext,
    mode: Mode,
    row_ix: usize,
    name: String,
    source: UpdateSource,
    install_dir: PathBuf,
    pattern: Option<String>,
    current: Option<String>,
    ignored: Option<String>,
    config_path: PathBuf,
    target: Option<String>,
) {
    let slug = name.clone();
    // 显式选版只在「更新」模式生效；「仅检查」始终查最新。
    let target = target.filter(|_| mode == Mode::Update);
    log::info!("run_update：{slug} mode={mode:?} target={target:?}");

    // 1. 获取目标 release（阻塞 → unblock）。
    //    - 显式选版：从 list_releases 里按 tag 找。
    //    - 否则：fetch_latest（现行「装最新」）。
    let explicit = target.is_some();
    let release = if let Some(tag) = target.clone() {
        let source = source.clone();
        match smol::unblock(move || source::list_releases(&source)).await {
            Ok(list) => match list.into_iter().find(|r| r.tag_name == tag) {
                Some(r) => r,
                None => {
                    set_status(
                        &this,
                        cx,
                        row_ix,
                        ToolStatus::Error(format!("未找到版本 {tag}")),
                    );
                    push_note(
                        &this,
                        cx,
                        SharedString::from(format!("{slug}：未找到版本 {tag}")),
                        ToastKind::Error,
                    );
                    return;
                }
            },
            Err(e) => {
                set_status(&this, cx, row_ix, ToolStatus::Error(format!("{e:#}")));
                push_note(
                    &this,
                    cx,
                    SharedString::from(format!("{slug} 列出版本失败：{e:#}")),
                    ToastKind::Error,
                );
                return;
            }
        }
    } else {
        let source = source.clone();
        match smol::unblock(move || source::fetch_latest(&source)).await {
            Ok(r) => r,
            Err(e) => {
                set_status(&this, cx, row_ix, ToolStatus::Error(format!("{e:#}")));
                push_note(
                    &this,
                    cx,
                    SharedString::from(format!("{slug} 检查失败：{e:#}")),
                    ToastKind::Error,
                );
                return;
            }
        }
    };

    let installed_tag = release.tag_name.clone();
    let checked_at = timefmt::now_utc_string();

    if explicit {
        // 显式选版：只记录检查时间，不覆盖「最新版本」列，不做 up_to_date 早退。
        let _ = this.update(cx, |t, cx| {
            if let Some(row) = t.delegate_mut().rows.get_mut(row_ix) {
                row.tool.last_checked = checked_at.clone();
            }
            cx.notify();
        });
        persist(
            config_path.clone(),
            source.clone(),
            install_dir.clone(),
            None,
            None,
            checked_at.clone(),
        )
        .await;
        // 直接进入安装尾段。
    } else {
        // 已忽略该 tag，或本地已是最新 → 视为「已最新」，不提示更新（C-003）。
        let is_ignored = ignored.as_deref() == Some(installed_tag.as_str());
        let up_to_date = is_ignored || version::is_up_to_date(current.as_deref(), &installed_tag);

        // 写入最新版本 + 检查时间 + 初步状态。
        let _ = this.update(cx, |t, cx| {
            if let Some(row) = t.delegate_mut().rows.get_mut(row_ix) {
                row.latest = Some(release.clone());
                row.tool.last_checked = checked_at.clone();
                row.status = if up_to_date {
                    ToolStatus::UpToDate
                } else {
                    ToolStatus::UpdateAvailable
                };
            }
            cx.notify();
        });

        // 两种模式都记录「检查时间」。
        persist(
            config_path.clone(),
            source.clone(),
            install_dir.clone(),
            None,
            None,
            checked_at.clone(),
        )
        .await;

        if mode == Mode::Check {
            if !up_to_date {
                push_note(
                    &this,
                    cx,
                    SharedString::from(format!("{slug} 有新版本 {installed_tag}")),
                    ToastKind::Info,
                );
            }
            return;
        }

        if up_to_date {
            return;
        }
    }

    // 2. 选出匹配当前平台的资源。
    let (url, asset_name, asset_size) = match github::select_asset(
        &release,
        std::env::consts::OS,
        std::env::consts::ARCH,
        pattern.as_deref(),
    ) {
        Some(a) => (a.browser_download_url.clone(), a.name.clone(), a.size),
        None => {
            set_status(
                &this,
                cx,
                row_ix,
                ToolStatus::Error("未找到匹配当前平台的资源".into()),
            );
            push_note(
                &this,
                cx,
                SharedString::from(format!("{slug}：未找到匹配当前平台的资源")),
                ToastKind::Error,
            );
            return;
        }
    };

    // 3. 流式下载（unbounded channel 回报进度，producer 在 unblock 里立即开跑）。
    let safe_name = slug.replace(['/', '\\', ':'], "-");
    let tmp = std::env::temp_dir().join(format!("aforager-{safe_name}-{asset_name}"));
    let (tx, rx) = smol::channel::unbounded::<downloader::Progress>();
    let dl = {
        let url = url.clone();
        let tmp = tmp.clone();
        smol::unblock(move || downloader::download_with_progress(&url, &tmp, asset_size, &tx))
    };
    while let Ok(p) = rx.recv().await {
        let closed = this
            .update(cx, |t, cx| {
                if let Some(row) = t.delegate_mut().rows.get_mut(row_ix) {
                    row.status = ToolStatus::Downloading {
                        received: p.received,
                        total: p.total,
                    };
                }
                cx.notify();
            })
            .is_err();
        if closed {
            break; // 窗口已关闭，停止刷新（下载线程会自行结束）。
        }
    }
    if let Err(e) = dl.await {
        set_status(
            &this,
            cx,
            row_ix,
            ToolStatus::Error(format!("下载失败：{e:#}")),
        );
        push_note(
            &this,
            cx,
            SharedString::from(format!("{slug} 下载失败：{e:#}")),
            ToastKind::Error,
        );
        return;
    }

    // 4. 解压到安装目录。
    set_status(&this, cx, row_ix, ToolStatus::Extracting);
    let extract_res = {
        let tmp = tmp.clone();
        let dir = install_dir.clone();
        smol::unblock(move || extractor::extract(&tmp, &dir)).await
    };
    // 无论成败都清理临时下载文件。
    let _ = smol::unblock({
        let tmp = tmp.clone();
        move || std::fs::remove_file(&tmp)
    })
    .await;
    if let Err(e) = extract_res {
        set_status(
            &this,
            cx,
            row_ix,
            ToolStatus::Error(format!("解压失败：{e:#}")),
        );
        push_note(
            &this,
            cx,
            SharedString::from(format!("{slug} 解压失败：{e:#}")),
            ToastKind::Error,
        );
        return;
    }

    // 5. 成功：落版本 + 重扫候选 exe（安装包内容可能变了，D-005），再回写 UI/磁盘。
    let normalized = version::normalize(&installed_tag);
    let refreshed = {
        let config_path = config_path.clone();
        let source = source.clone();
        let install_dir = install_dir.clone();
        let installed_tag = installed_tag.clone();
        let normalized = normalized.clone();
        smol::unblock(move || {
            let mut cfg = config::load(&config_path).unwrap_or_default();
            let updated = cfg
                .tools
                .iter_mut()
                .find(|t| t.source == source && t.install_dir == install_dir)
                .map(|t| {
                    t.current_tag = Some(installed_tag);
                    t.current_version = Some(normalized);
                    t.last_checked = checked_at.clone();
                    // 安装目录内容已更新：重扫候选（保留仍可定位的 entry）。
                    local_probe::refresh_candidates(t);
                    t.clone()
                });
            let _ = config::save(&cfg, &config_path);
            updated
        })
        .await
    };

    let _ = this.update(cx, |t, cx| {
        if let Some(row) = t.delegate_mut().rows.get_mut(row_ix) {
            if let Some(updated) = refreshed.clone() {
                row.tool = updated;
            } else {
                row.tool.current_tag = Some(installed_tag.clone());
                row.tool.current_version = Some(normalized.clone());
            }
            row.status = ToolStatus::UpToDate;
        }
        t.delegate_mut().sync_card(row_ix, cx);
        cx.notify();
    });

    push_note(
        &this,
        cx,
        SharedString::from(format!("{slug} 已更新到 {installed_tag}")),
        ToastKind::Success,
    );
}
