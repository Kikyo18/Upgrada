//! 行尾 ⋯ 高级卡：一个**自持状态的子视图** `Entity<ToolCard>`。
//!
//! 根因（原 `tool_table.rs` 的 TODO）：`Popover::content` 闭包的 `cx` 是
//! `Context<PopoverState>`，**够不到** `ToolTableDelegate`/`ToolRow`，卡内段控/开关/导航点了不生效。
//! 方案：每行配一个独立 `ToolCard` 视图（`impl Render`），卡自持全部 UI 状态；Popover 内容闭包只
//! `card.clone()` 渲染它（gpui `impl<V: Render> IntoElement for Entity<V>`）。卡用自身 `cx.listener`
//! 改自身状态并 `cx.notify()`；需要触发表格更新的动作经 `WeakEntity<TableState>` 回流。
//!
//! 面板内容仍直接按 `panel` 渲染；本轮先补结构和交互，不做高度形变动画。
//!
//! TODO(animation): P-001 - 多级滑动栈未实现
//! 目标是 .pop-track 四面板横向滑动栈，需要动画序列号管理（复杂度中）
//!
//! TODO(future): P-004 - 段控视觉改为灰槽白底激活块
//! 当前用 Button::primary()，目标是自定义灰槽 + 滑动激活块 + shadow-1
//!
//! TODO(future): P-005 - 段控缺少目标中的描述区域
//! .pdesc 用于展示当前模式说明（常驻描述文本）
//!
//! TODO(custom-dialog): P-010 - 全文日志对话框不符合目标结构
//! 当前用 gpui-component open_dialog().alert()，目标是自定义 .dlg 带来源 chip 和关闭按钮
//!
//! TODO(popover-direction): P-011 - 弹卡上/下翻转行为
//! 需要根据下方空间切换 .popover.up，gpui-component 可能不支持

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::{
    ActiveTheme, Icon, h_flex, scroll::ScrollableElement, switch::Switch, table::TableState, v_flex,
};

use crate::core::models::{ReleaseInfo, TrackedTool};
use crate::core::{github, release_notes, source, version};
use crate::ui::btn::btn;
use crate::ui::help_hint::{ActiveHint, HelpHintHost, HelpHintPlacement, help_hint, tip_bubble};
use crate::ui::src_chip::{SrcChipVariant, src_chip};
use crate::ui::style;
use crate::ui::tool_table::{
    Mode, ToolTableDelegate, render_release_notes_body, show_release_notes,
};

/// ⋯ 卡当前显示的面板（卡内多级切换；P-001 横滑 + 高度形变）。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardPanel {
    Main,
    Versions,
    Notes,
    Edit,
}

/// 面板在多级栈里的层级（横滑方向由层级差决定）：Main=0，Versions/Notes=1（从 Main 进入）。
/// Edit 不参与卡内横滑（走 `request_edit` 上提到居中模态对话框），给个高层级值即可（不会被横滑命中）。
fn panel_level(p: CardPanel) -> u8 {
    match p {
        CardPanel::Main => 0,
        CardPanel::Versions | CardPanel::Notes => 1,
        CardPanel::Edit => 2,
    }
}

/// 段控（下载并安装 / 仅检查）白滑块的逐帧动画状态。
///
/// **为何逐帧而非 `with_animation`**：与列宽 grip pill 同理（见 `tool_table::GripAnim`）——
/// 弹卡面板切换会重挂载 `render_main` 整棵元素树，`with_animation` 的进度绑在元素挂载
/// 生命周期上、重挂即从头重播，会让滑块在面板横滑时莫名闪一下。逐帧驱动把进度存在卡片
/// 状态里、渲染时按 `Instant` 闭式算出，重挂载不打断、不重播。
///
/// `progress` 是滑块当前归一化横向位置：0=贴左（「下载并安装」激活，`mode_check=false`），
/// 1=贴右（「仅检查」激活，`mode_check=true`）。两段等宽，故位置即 `progress`。中途反向时
/// `retarget` 快照当前 `progress` 作新起点，从「眼下可见位置」平滑续接、不回跳。
#[derive(Clone, Copy)]
struct SegThumb {
    progress: f32,
    /// 本段过渡的起点进度。`retarget` 改向时快照当前 `progress` 写入。
    from: f32,
    target: f32,
    /// 本段过渡的起始时刻。`retarget` 改向时重置为此刻。
    start: Instant,
}

impl SegThumb {
    const DURATION: Duration = style::motion::dur::SEG_THUMB;

    /// 按初始 `mode_check` 定初值（无过渡在跑）：贴左或贴右。
    fn new(mode_check: bool) -> Self {
        let p = if mode_check { 1.0 } else { 0.0 };
        Self {
            progress: p,
            from: p,
            target: p,
            start: Instant::now(),
        }
    }

    /// 改向：把当前显示进度快照为新起点、设新目标、以此刻为过渡起点。目标未变则不打断，
    /// 让原过渡走完（与 `GripAnim::retarget` 同手法）。
    fn retarget(&mut self, target: f32) {
        if self.target == target {
            return;
        }
        self.from = self.progress;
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

/// releases 列表的懒加载状态（首次进入版本/日志面板时拉一次并缓存，省 GitHub 60/h 配额）。
enum ReleasesState {
    NotLoaded,
    Loading,
    Loaded(Vec<ReleaseVm>),
    Err(String),
}

/// 一条 release 的渲染就绪快照。
///
/// 这些字段在 GitHub releases 加载完成后一次性预算；滑动动画每帧 render 时只读，
/// 避免重复做 notes 清洗、asset 匹配、日期切片这类字符串密集工作。
struct ReleaseVm {
    /// 版本 tag。用 `SharedString`（Arc 内部）而非 `String`：滑动动画帧里 `ver_row`/`render_notes`
    /// 对它做多次 clone（版本号文本 + 各 listener 闭包要 own），`SharedString::clone` 只是 Arc
    /// 引用计数 +1（无堆分配/memcpy），而 `String::clone` 每次都重新分配 + 拷贝字节。
    tag: SharedString,
    prerelease: bool,
    published_date: String,
    asset_size: Option<String>,
    /// 版本行 meta 文案（日期 · 体积），加载时预拼好；滑动动画帧里只读，不再每帧 format。
    /// 同样用 `SharedString`：`ver_row` 每帧把它交给 `div().child(..)`，clone 走 Arc 计数。
    meta: SharedString,
    notes: Option<Vec<release_notes::NoteSpan>>,
    raw_body: Option<String>,
}

impl ReleaseVm {
    fn from_release(release: ReleaseInfo, pattern: Option<&str>) -> Self {
        let published_date = release
            .published_at
            .as_deref()
            .map(|s| s.split('T').next().unwrap_or(s).to_string())
            .unwrap_or_default();
        let asset_size = github::select_asset(
            &release,
            std::env::consts::OS,
            std::env::consts::ARCH,
            pattern,
        )
        .map(|a| format_size(a.size));
        let raw_body = release.body.filter(|s| !s.trim().is_empty());
        let notes = release_notes::parse_optional_notes(raw_body.as_deref());

        // meta（「日期 · 体积」）在加载时一次性拼好：日期/体积均加载后不变，故没必要在滑动动画
        // 的每帧 render 里重复 format + clone（见 `ver_row`）。
        let meta = match (published_date.is_empty(), &asset_size) {
            (false, Some(sz)) => format!("{published_date} · {sz}"),
            (true, Some(sz)) => sz.clone(),
            (false, None) => published_date.clone(),
            (true, None) => String::new(),
        };

        Self {
            tag: release.tag_name.into(),
            prerelease: release.prerelease,
            published_date,
            asset_size,
            notes,
            meta: meta.into(),
            raw_body,
        }
    }
}

/// 卡固定宽度（对齐设计稿 320px）。数值真相源在 `style::dims::CARD_W`（避免平行定义漂移）。
const CARD_W: f32 = style::dims::CARD_W;
/// 版本/日志面板滚动区高度上限。
const SCROLL_MAX_H: f32 = 268.;
/// 版本/日志面板展示的最近条数上限。
const MAX_ROWS: usize = 5; // P-008: 从 8 改为 5

pub struct ToolCard {
    /// 回流：触发表格里对应行的更新流程。
    table: WeakEntity<TableState<ToolTableDelegate>>,
    /// 行键（append-only 下稳定，沿用现约束）。
    row_ix: usize,
    /// 工具快照。表格行保存后会同步刷新，卡内只读展示不直接持久化。
    tool: TrackedTool,
    // —— UI 状态（卡独占，从 ToolRow 迁来）——
    panel: CardPanel,
    /// 段控：true=仅检查（不下载），false=下载并安装。
    mode_check: bool,
    /// 更新前备份（仅存状态，实际备份逻辑 out of scope）。
    backup: bool,
    /// 测试版通道（含 pre-release；影响版本/日志列表过滤）。
    beta: bool,
    /// 选中的目标版本（None=最新）。
    target_tag: Option<String>,
    // —— 数据（懒加载缓存）——
    releases: ReleasesState,
    /// 日志面板当前选中的版本 tag。
    notes_tag: Option<String>,
    /// 当前激活（hover 中）的 `?` 提示（`None`=无）。
    active_hint: Option<ActiveHint>,
    /// hover 防抖序号：每次 hover 进入/离开自增；延时 task 捕获进入时的值，到点比对未变才显示。
    pending_hint: usize,
    /// qtip 气泡进场动画序号：每次激活新提示 +1，作为 `with_animation` id 触发重播。
    hint_seq: usize,
    /// 各 `?` 的窗口坐标 bounds（canvas 测量回写，用于把气泡置顶定位）。
    hint_bounds: HashMap<&'static str, Bounds<Pixels>>,
    /// 卡片自身的窗口坐标 bounds（卡片根 canvas 测量），用于把 `?` 的窗口坐标换算成卡内相对坐标。
    card_bounds: Option<Bounds<Pixels>>,
    // —— P-001 多级滑动栈（面板切换横滑 + 高度形变）——
    /// 面板切换动画序号：每次 `set_panel` +1，作为横滑/高度 `with_animation` id 触发重播。
    panel_seq: usize,
    /// 动画期间保留的「上一个面板」（双面板并排横移用）；动画结束由 Timer 清空。
    prev_panel: Option<CardPanel>,
    /// 是否正在播放面板切换动画（true 时渲染走双面板横移分支）。
    panel_animating: bool,
    /// 本次切换是否启用高度形变（渐进增强）。在 `set_panel` 时冻结：仅当两端面板高度
    /// **都已测得**才为 true。冻结而非每帧实时判断，是为了杜绝「动画中途才测到目标高度、
    /// 形变半途接管 → 高度跳变」——首切（目标未测过）走 false（瞬时定高、只横滑），
    /// 再次进入（已测过）走 true（平滑形变）。
    panel_morph: bool,
    /// 各面板内容自然高度（canvas 测量回写），高度形变从旧面板高过渡到新面板高。
    panel_heights: HashMap<CardPanel, f32>,
    /// 段控白滑块的逐帧动画状态（`mode_check` 切换时驱动横移）。
    seg_thumb: SegThumb,
}

impl HelpHintHost for ToolCard {
    fn active_hint(&self) -> Option<ActiveHint> {
        self.active_hint.clone()
    }

    fn set_active_hint(&mut self, hint: Option<ActiveHint>) {
        // 新提示出现时 +1，作为气泡进场动画的 id 触发重播（不同 `?` key 之间、再次悬停同一 `?`
        // 都重播）。隐藏（None）不必 +1（隐藏当前是瞬时，无出场动画）。
        if hint.is_some() {
            self.hint_seq = self.hint_seq.wrapping_add(1);
        }
        self.active_hint = hint;
    }

    fn set_hint_bounds(&mut self, key: &'static str, bounds: Bounds<Pixels>) {
        self.hint_bounds.insert(key, bounds);
    }

    fn hint_bounds(&self, key: &str) -> Option<Bounds<Pixels>> {
        self.hint_bounds.get(key).copied()
    }

    fn bump_pending_hint(&mut self) -> usize {
        self.pending_hint = self.pending_hint.wrapping_add(1);
        self.pending_hint
    }

    fn pending_hint(&self) -> usize {
        self.pending_hint
    }
}

impl ToolCard {
    pub fn new(
        table: WeakEntity<TableState<ToolTableDelegate>>,
        row_ix: usize,
        tool: TrackedTool,
    ) -> Self {
        Self {
            table,
            row_ix,
            tool,
            panel: CardPanel::Main,
            mode_check: false,
            seg_thumb: SegThumb::new(false),
            backup: false,
            beta: false,
            target_tag: None,
            releases: ReleasesState::NotLoaded,
            notes_tag: None,
            active_hint: None,
            pending_hint: 0,
            hint_seq: 0,
            hint_bounds: HashMap::new(),
            card_bounds: None,
            panel_seq: 0,
            prev_panel: None,
            panel_animating: false,
            panel_morph: false,
            panel_heights: HashMap::new(),
        }
    }

    /// 收口所有面板切换：记下旧面板（双面板横移用）、自增 seq 触发动画重播、置动画态，
    /// 并 spawn 一个 `POP_TRACK` 后的清理定时器（到期且 seq 未被后续切换覆盖则收尾）。
    fn set_panel(&mut self, to: CardPanel, cx: &mut Context<Self>) {
        if self.panel == to {
            return;
        }
        let from = self.panel;
        self.prev_panel = Some(from);
        self.panel = to;
        self.panel_seq = self.panel_seq.wrapping_add(1);
        self.panel_animating = true;
        // 高度形变（渐进增强）的开关在此**冻结**：仅当两端面板高度都已测得才启用。
        // 冻结而非每帧实时判断，杜绝「动画途中目标面板首次被测到、形变半途接管 → 高度跳变」。
        // 首切（目标从未测过）走 false：瞬时定高、只横滑（用户确认的取舍）；再次进入走 true：平滑形变。
        self.panel_morph =
            self.panel_heights.contains_key(&from) && self.panel_heights.contains_key(&to);
        let my_seq = self.panel_seq;
        cx.notify();
        // 动画结束清理：到期若仍是这次切换（seq 未被覆盖）则退出动画态、丢弃旧面板。
        // 横滑/高度两轴都用 POP_NAV；清理定时器与之对齐（+小余量），避免「动画已停在末帧、
        // 但 panel_animating 仍为 true、还在渲染双面板容器」的错配窗口（曾导致收尾闪一下）。
        cx.spawn(async move |this, cx| {
            smol::Timer::after(style::motion::dur::POP_NAV + Duration::from_millis(30)).await;
            let _ = this.update(cx, |this, cx| {
                if this.panel_seq == my_seq {
                    this.panel_animating = false;
                    this.prev_panel = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 外层表格行发生编辑/探测后刷新卡片快照，避免 popover 显示旧名称或旧源。
    pub fn sync_tool(&mut self, tool: TrackedTool, cx: &mut Context<Self>) {
        self.tool = tool;
        cx.notify();
    }

    /// 删行后重排：把卡绑定的行键改到新位置（append-only 之外唯一会变索引的场景）。
    pub fn set_row_ix(&mut self, row_ix: usize) {
        self.row_ix = row_ix;
    }

    /// 卡片已测得的高度（窗口坐标 canvas 回写，见 `card_bounds`）。供自绘浮层判定上/下展方向：
    /// kebab 下方空间不足以容纳整卡时上翻。卡尚未渲染过（首开前一帧）则 None。
    pub fn measured_height(&self) -> Option<f32> {
        self.card_bounds.map(|b| f32::from(b.size.height))
    }

    /// 首次进入版本/日志面板时拉一次 releases 并缓存。
    fn ensure_releases(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.releases, ReleasesState::NotLoaded) {
            return;
        }
        self.releases = ReleasesState::Loading;
        let source = self.tool.source.clone();
        let pattern = self.tool.asset_pattern.clone();
        // 铁律：阻塞 IO 进 unblock；UI 状态变更只在 this.update 里。
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                source::list_releases(&source).map(|list| {
                    list.into_iter()
                        .map(|release| ReleaseVm::from_release(release, pattern.as_deref()))
                        .collect::<Vec<_>>()
                })
            })
            .await;
            let _ = this.update(cx, |card, cx| {
                card.releases = match result {
                    Ok(list) => ReleasesState::Loaded(list),
                    Err(e) => ReleasesState::Err(format!("{e:#}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// 回流到表格触发更新流程（窗口/表已销毁时静默跳过）。
    fn run_trigger(
        &self,
        mode: Mode,
        target: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let row_ix = self.row_ix;
        if let Some(table) = self.table.upgrade() {
            table.update(cx, move |t, cx| {
                t.delegate_mut().trigger(row_ix, mode, target, window, cx);
            });
        }
    }

    fn request_edit(&self, cx: &mut Context<Self>) {
        let row_ix = self.row_ix;
        if let Some(table) = self.table.upgrade() {
            table.update(cx, move |t, cx| {
                let delegate = t.delegate_mut();
                delegate.pending_edit_idx = Some(row_ix);
                if delegate.active_popover_row == Some(row_ix) {
                    delegate.active_popover_row = None;
                }
                cx.notify();
            });
        }
    }

    fn run_local_probe(&self, window: &mut Window, cx: &mut Context<Self>) {
        let row_ix = self.row_ix;
        if let Some(table) = self.table.upgrade() {
            table.update(cx, move |t, cx| {
                t.delegate_mut().probe_local(row_ix, window, cx);
            });
        }
    }

    /// 已加载的 releases 中，按「含测试版」开关过滤后的最近若干条。
    fn shown_releases<'a>(&self, all: &'a [ReleaseVm]) -> Vec<&'a ReleaseVm> {
        all.iter()
            .filter(|r| self.beta || !r.prerelease)
            .take(MAX_ROWS)
            .collect()
    }

    // ---------------- 主菜单面板 ----------------
    fn render_main(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let mono = theme.mono_font_family.clone();
        let secondary = theme.secondary;
        let background = theme.background;
        let foreground = theme.foreground;
        let muted = theme.muted_foreground;
        let info = theme.info;
        let row_border = theme.table_row_border;
        let mode_check = self.mode_check;
        let is_unchecked = self.tool.current_tag.is_none() && self.tool.current_version.is_none();

        // `.phead`：名称 + 源 chip + 版本态（当前 →? 目标）。贴边 11/13 padding + 底分隔线，
        // gap 9（spec .phead{gap:9px;padding:11px 13px;border-bottom:1px dotted?}）。
        // 当前版本优先 release tag，缺失时回退本地探测版本（D-001）。
        let cur = self.tool.display_version().unwrap_or_else(|| "—".into());
        let target = self
            .target_tag
            .clone()
            .filter(|t| self.tool.current_tag.as_deref() != Some(t.as_str()));
        let header = h_flex()
            .items_center()
            .gap(px(9.))
            .px(px(13.))
            .py(px(11.))
            .border_b_1()
            .border_color(row_border)
            .child(
                div()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(style::font::PX_12_5))
                    .child(self.tool.name.clone()),
            )
            .child(src_chip(
                self.tool.source.kind_label(),
                SrcChipVariant::Display,
                cx,
            ))
            .child(div().flex_1())
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .font_family(mono.clone())
                    // spec `.vp` 11px(LABEL)，与右键菜单头同元素一致（原误用 BODY 12.5）。
                    .text_size(px(style::font::PX_11))
                    .flex_shrink_0()
                    .child(div().text_color(muted).child(cur))
                    .when_some(target, |this, t| {
                        this.child(
                            Icon::empty()
                                .path("icons/arrow.svg")
                                .size(px(style::dims::ICON_XS))
                                .text_color(muted),
                        )
                        .child(
                            div()
                                .text_color(info)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(t),
                        )
                    }),
            );

        // `.pseg`：段控（下载并安装 / 仅检查）+ ? 提示。贴边 padding 11/13/12、内 `.seg-row`
        // 是 seg2(flex_1) + qmark 并排（spec gap:8px）。
        // P-004 落地：灰槽 + **白滑块横移**——白块绝对定位，按 `seg_thumb.progress`（0=贴左
        // 「下载并安装」，1=贴右「仅检查」）在两段间滑动；两段文字色随进度在 muted⇄foreground
        // 间同步淡变（`lerp_rgb`）。进度由 `render` 逐帧驱动（见 `SegThumb`），非 `with_animation`。
        //
        // **几何**：外层 track 留 3px padding；内层 `inner` 不留 padding（relative 定位基准明确），
        // 白块 `left = progress·50%`、`w = 50%` 正好覆盖一段；两段按钮 flex_1 等分内层，故
        // progress=0/1 时白块严丝合缝盖住对应段。白块作 inner 首个子元素（先绘），文字按钮后绘
        // 叠其上（gpui 按文档序绘制）。
        let progress = self.seg_thumb.progress;
        // 段按钮：透明底、仅图标+文字；`t`=该段激活度（0=未激活 muted，1=激活 foreground），
        // 颜色随进度淡变。字重按已选目标 `active` 即时定（避免随进度在 medium/normal 间抖动）。
        let seg_button = |id: &'static str,
                          label: &'static str,
                          icon: &'static str,
                          t: f32,
                          active: bool,
                          check: bool| {
            let color = style::lerp_rgb(muted, foreground, t.clamp(0.0, 1.0));
            h_flex()
                .id(id)
                .relative()
                .flex_1()
                .h_full()
                .gap(px(5.))
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(style::font::PX_12_5))
                .text_color(color)
                .when(active, |s| s.font_weight(FontWeight::MEDIUM))
                .child(Icon::empty().path(icon).size(px(style::dims::ICON_XS)))
                .child(label)
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.mode_check = check;
                    // 从眼下可见位置平滑滑向目标段。只设目标 + notify：触发重渲染后由 `render`
                    // 在 paint 阶段请求动画帧逐帧推进（与列宽 grip 同手法）。**不可**在此直接
                    // `window.request_animation_frame()`——该方法只能在 request_layout/prepaint/paint
                    // 期间调用，在事件监听器里调会 panic（STATUS_STACK_BUFFER_OVERRUN）。
                    this.seg_thumb.retarget(if check { 1.0 } else { 0.0 });
                    cx.notify();
                }))
        };
        let seg = h_flex()
            // `.pseg` 上下 11、上下偏 12；内 `.seg-row` gap 8
            .px(px(13.))
            .pt(px(11.))
            .pb(px(12.))
            .gap(px(8.))
            .items_center()
            .child(
                // track：灰槽 + 3px padding（对齐 .seg2{padding:3px}）。
                div().flex_1().p(px(3.)).rounded_md().bg(secondary).child(
                    // inner：无 padding 的 relative 行，作白块绝对定位与两段等分的基准。
                    h_flex()
                        .relative()
                        .w_full()
                        .h(px(style::dims::CONTROL_SM))
                        // 白滑块：绝对定位，宽半个内层、按 progress 横移；圆角 + 轻阴影对齐
                        // my.html `.seg2 button.on`。
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(relative(progress * 0.5))
                                .w(relative(0.5))
                                .rounded(px(style::radius::SM))
                                .bg(background)
                                .shadow_sm(),
                        )
                        .child(seg_button(
                            "mode-install",
                            "下载并安装",
                            "icons/down.svg",
                            1.0 - progress,
                            !mode_check,
                            false,
                        ))
                        .child(seg_button(
                            "mode-check",
                            "仅检查",
                            "icons/refresh.svg",
                            progress,
                            mode_check,
                            true,
                        )),
                ),
            )
            .child(help_hint(
                self,
                "seg",
                if mode_check {
                    "只比对版本、取最新日志，不下载文件（对应「检查」）。"
                } else {
                    "检测 → 下载平台资源 → 解压到安装目录。"
                },
                HelpHintPlacement::OpenLeft,
                cx,
            ));

        // `.pbody`：两个开关行（备份 / 测试版通道）。贴边 padding 3/13/6；每行 `.swrow` 自带
        // padding 8px 0、第二行 `border-top`，故父容器不设 gap（间距由 swrow 自身 padding 承担）。
        // `.swrow .h`：12.5px / 字重 500 / gap 7（图标 + 标题 + BETA + ?）。
        let switches = v_flex()
            // `.pbody` padding 3px 13px 6px。
            .px(px(13.))
            .pt(px(3.))
            .pb(px(6.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .py(px(8.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                Icon::empty()
                                    .path("icons/save.svg")
                                    .size(px(style::dims::ICON_XS))
                                    .text_color(muted),
                            )
                            .child(
                                div()
                                    .text_size(px(style::font::PX_12_5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("更新前备份"),
                            )
                            .child(help_hint(
                                self,
                                "backup",
                                "更新前先把安装目录打包到 backup/，更新失败可一键回滚。",
                                HelpHintPlacement::OpenRight,
                                cx,
                            )),
                    )
                    .child(
                        Switch::new("backup")
                            .checked(self.backup)
                            .on_click(cx.listener(|this, checked: &bool, _w, cx| {
                                this.backup = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(row_border)
                    .py(px(8.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                Icon::empty()
                                    .path("icons/flask.svg")
                                    .size(px(style::dims::ICON_XS))
                                    .text_color(muted),
                            )
                            .child(
                                div()
                                    .text_size(px(style::font::PX_12_5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("测试版通道"),
                            )
                            .child(beta_tag(cx))
                            .child(help_hint(
                                self,
                                "beta",
                                "允许更新到 pre-release 预发布版本（含 beta / rc）。",
                                HelpHintPlacement::OpenRight,
                                cx,
                            )),
                    )
                    .child(Switch::new("beta").checked(self.beta).on_click(cx.listener(
                        |this, checked: &bool, _w, cx| {
                            this.beta = *checked;
                            cx.notify();
                        },
                    ))),
            );

        // `.pmenu`：导航项（选择版本 / 查看更新日志 / 编辑…）。贴边 padding 6、顶分隔线；
        // 各 `.pm-item` 自带 padding 9/8，父容器不设 gap（spec `.pmenu` 无 gap）。
        // 「未检查」空态引导块**不在此**（逻辑上不是菜单项），见下方 `unchecked_hint`。
        let target_text = self.target_tag.clone().unwrap_or_else(|| "最新".into());
        let menu = v_flex()
            .px(px(6.))
            .py(px(6.))
            .border_t_1()
            .border_color(row_border)
            .child(self.nav_item(
                "nav-versions",
                "icons/clock.svg",
                "选择版本",
                Some(target_text),
                CardPanel::Versions,
                cx,
            ))
            .child(self.nav_item(
                "nav-notes",
                "icons/note.svg",
                "查看更新日志",
                None,
                CardPanel::Notes,
                cx,
            ))
            .child(self.nav_item(
                "nav-edit",
                "icons/edit.svg",
                "编辑…",
                None,
                CardPanel::Edit,
                cx,
            ));

        // 「未检查」空态引导块：项目自主设计（设计稿无），逻辑上是「引导用户先检查/探测」而非
        // 菜单项，故作**独立分区**挨在 `.pbody`（switches）与 `.pmenu`（menu）之间——自己带 `p_3`
        // 软底、不进 pmenu（否则会叠 pmenu 的 padding6 + border_t、左右上下边距与 nav_item 不齐）。
        // 仅 `is_unchecked`（无当前版本也无探测版本）时渲染。
        let unchecked_hint =
            if is_unchecked {
                let tint = crate::ui::style::soft_tint(info);
                Some(
                div()
                    .px(px(13.))
                    .py(px(11.))
                    .bg(tint.bg)
                    .border_1()
                    .border_color(tint.border)
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(style::font::PX_12_5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(info)
                                    .child("这个工具还没有本地版本记录"),
                            )
                            .child(div().text_size(px(style::font::PX_11)).text_color(muted).child(
                                "先检查更新或检测本地版本，Upgrada 才能判断是否需要升级。",
                            ))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        btn("idle-check")
                                            .sm()
                                            .primary()
                                            .label("检查更新")
                                            .icon("icons/refresh.svg")
                                            .on_click(cx.listener(|this, _ev, window, cx| {
                                                this.run_trigger(Mode::Check, None, window, cx);
                                            })),
                                    )
                                    .child(
                                        btn("idle-probe")
                                            .sm()
                                            .label("检测本地")
                                            .icon("icons/search.svg")
                                            .on_click(cx.listener(|this, _ev, window, cx| {
                                                this.run_local_probe(window, cx);
                                            })),
                                    ),
                            ),
                    )
                    .into_any_element(),
            )
            } else {
                None
            };

        // 对齐 my.html `panelMain` / `.panel`：无 gap——各分区 `.phead/.pseg/.pbody/.pmenu` 贴边自
        // 带 padding、区间隔靠它们各自的 padding + border（phead/pmenu 各有 border 分隔线、
        // pseg/pbody 靠自身 padding 衔接），**根容器不设 gap** 否则会叠双层间距、与设计稿不符。
        // 执行入口在行内快捷按钮（检查/更新）与右键菜单；⋯ 卡主面板只配置意图，无底部执行按钮。
        // 空态引导块（unchecked_hint）挨在 pbody 与 pmenu 之间，自带软底分区。
        let mut root = v_flex()
            .w(px(CARD_W))
            .child(header)
            .child(seg)
            .child(switches);
        if let Some(hint) = unchecked_hint {
            root = root.child(hint);
        }
        root.child(menu).into_any_element()
    }

    /// 主菜单的一个导航项：图标 + 文案 +（值）+（卡内导航项才有的）chevR。
    /// chevR(`>`) 语义是「点进卡内子面板」，故仅卡内导航项（选择版本 / 查看更新日志）渲染；
    /// 「编辑…」走 `request_edit` 跳出到独立模态、不进子面板，`…` 已表「打开对话框」，不加 `>`。
    fn nav_item(
        &self,
        id: &'static str,
        icon: &'static str,
        label: &'static str,
        value: Option<String>,
        to: CardPanel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let faint = crate::ui::style::faint(theme);
        let mono = theme.mono_font_family.clone();
        let hover_bg = theme.secondary;
        // my.html `.pm-item`：gap 11 / padding 9px 8px / 文案 12.5px；值 .mv 走 faint + mono 11px。
        h_flex()
            .id(id)
            .items_center()
            .gap(px(11.))
            .px_2()
            .py(px(9.))
            .rounded_md()
            .cursor_pointer()
            .hover(move |h| h.bg(hover_bg))
            .child(
                Icon::empty()
                    .path(icon)
                    .size(px(style::dims::ICON_SM))
                    .text_color(muted),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(style::font::PX_12_5))
                    .child(label),
            )
            .when_some(value, |this, v| {
                this.child(
                    div()
                        .font_family(mono)
                        .text_size(px(style::font::PX_11))
                        .text_color(faint)
                        .child(v),
                )
            })
            // chevR(`>`) 仅给「卡内进子面板」的项（选择版本 / 查看更新日志）。
            // 「编辑…」的 on_click 走 `request_edit` —— 关弹卡、弹独立编辑模态，并不进卡内子层级；
            // `>` 会误读成「展开子菜单」，且与 `…`（打开对话框的通用约定）语义冲突，故去掉。
            .when(!matches!(to, CardPanel::Edit), |this| {
                this.child(
                    Icon::empty()
                        .path("icons/chevR.svg")
                        .size(px(style::dims::ICON_SM))
                        .text_color(faint),
                )
            })
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                if matches!(to, CardPanel::Edit) {
                    this.request_edit(cx);
                } else {
                    this.set_panel(to, cx);
                }
            }))
    }

    // ---------------- 选择版本面板 ----------------
    fn render_versions(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let faint = crate::ui::style::faint(theme);
        let row_border = theme.table_row_border;
        let mono = theme.mono_font_family.clone();

        // 展示条数（仅用于副标题计数）：滑动动画帧里只数个数，不再每帧 clone 一串 tag。
        // 最新稳定 tag 改在下方 list 的 `Loaded` 分支内**借用**算出（生命周期随 all），不再 clone。
        let shown_count = match &self.releases {
            ReleasesState::Loaded(all) => self.shown_releases(all).len(),
            _ => 0,
        };
        let sub = match &self.releases {
            ReleasesState::Loaded(_) => format!("最近 {shown_count} 个"),
            ReleasesState::Loading | ReleasesState::NotLoaded => "加载中…".into(),
            ReleasesState::Err(_) => "加载失败".into(),
        };

        // `.phead`：返回键 + 标题（12.5px / 600）+ 副标题（11px faint）。
        // 先构造 back 再用 cx 算 head：`back_button` 返回的 `impl IntoElement` 捕获 cx 借用，
        // 与 `panel_phead` 内部取 theme 冲突，故 helper 改吃已算好的 row_border/faint、不碰 cx。
        let back = self.back_button(cx);
        let header = panel_phead(back, Some(("选择版本", Some(sub))), row_border, faint);

        // `.vtools`：含测试版 + 开关。11px muted，开关 `margin-left:auto`（用 flex_1 推右），
        // 底分隔线把工具行与版本列表切开。
        let vtools = h_flex()
            .items_center()
            .gap(px(8.))
            .px(px(13.))
            .py(px(9.))
            .border_b_1()
            .border_color(row_border)
            .text_size(px(style::font::PX_11))
            .text_color(muted)
            .child(
                Icon::empty()
                    .path("icons/flask.svg")
                    .size(px(style::dims::ICON_XS))
                    .text_color(muted),
            )
            .child("含测试版")
            .child(div().flex_1())
            .child(
                Switch::new("beta-toggle")
                    .checked(self.beta)
                    .on_click(cx.listener(|this, checked: &bool, _w, cx| {
                        this.beta = *checked;
                        cx.notify();
                    })),
            );

        // `.pscroll`：纯滚动容器，无 padding（每行 `.vrow` 自带 padding 9/13 + 底分隔线）。
        let list: AnyElement = match &self.releases {
            ReleasesState::NotLoaded | ReleasesState::Loading => div()
                .p_2()
                .text_size(px(style::font::PX_12_5))
                .text_color(muted)
                .child("加载版本中…")
                .into_any_element(),
            ReleasesState::Err(e) => div()
                .p_2()
                .text_size(px(style::font::PX_12_5))
                .text_color(danger)
                .child(SharedString::from(format!("加载失败：{e}")))
                .into_any_element(),
            ReleasesState::Loaded(all) => {
                let shown = self.shown_releases(all);
                if shown.is_empty() {
                    div()
                        .p_2()
                        .text_size(px(style::font::PX_12_5))
                        .text_color(muted)
                        .child("暂无版本")
                        .into_any_element()
                } else {
                    // 最新稳定 tag：在此**借用**算出（生命周期随 all），传 `&str` 给 ver_row，不 clone。
                    let latest_stable = all.iter().find(|r| !r.prerelease).map(|r| r.tag.as_str());
                    // 行间无 gap——间距靠每行 py(9) + border_b 承担（对齐 my.html `.vrow`）。
                    let mut list = v_flex().id("vlist").max_h(px(SCROLL_MAX_H));
                    for (ix, r) in shown.into_iter().enumerate() {
                        list = list.child(self.ver_row(ix, r, latest_stable, mono.clone(), cx));
                    }
                    list.overflow_y_scrollbar().into_any_element()
                }
            }
        };

        // 根容器不设 gap：各分区自带 padding + border，对齐 my.html `.panel` 结构
        // （与主面板 `.phead/.pseg/.pbody/.pmenu` 同款手法）。
        v_flex()
            .w(px(CARD_W))
            .child(header)
            .child(vtools)
            .child(list)
            .into_any_element()
    }

    /// 选择版本面板里的一行：tag + 徽标 + meta + 操作（日志 / 用此版|回退 或 当前版本）。
    fn ver_row(
        &self,
        ix: usize,
        r: &ReleaseVm,
        latest_stable: Option<&str>,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let row_border = theme.table_row_border;
        let success = theme.success;

        // tag 比较走借用，不 clone（每帧每行省一次 String 分配）；clone 仅留给需 own 的 listener。
        let is_current = self.tool.current_tag.as_deref() == Some(r.tag.as_str());
        let is_latest_stable = !r.prerelease && latest_stable == Some(r.tag.as_str());

        // 徽标（最新稳定 / BETA / 当前 / 当前·最新）。统一走 `tag_mini`（10px 语义浅底），
        // 与 my.html `.tag-mini` 一致：当前=success / 最新稳定=info / BETA=magenta。
        let badge: Option<AnyElement> = if is_current && is_latest_stable {
            Some(tag_mini(theme.success, "当前·最新").into_any_element())
        } else if is_current {
            Some(tag_mini(theme.success, "当前").into_any_element())
        } else if is_latest_stable {
            Some(tag_mini(theme.info, "最新稳定").into_any_element())
        } else if r.prerelease {
            Some(tag_mini(theme.magenta, "BETA").into_any_element())
        } else {
            None
        };

        // meta 在 `ReleaseVm::from_release` 加载时已拼好（日期 · 体积），这里直接读，
        // 不在滑动动画帧里重复 format + clone。
        let meta = r.meta.clone();

        // 右侧操作区。
        let actions: AnyElement = if is_current {
            div()
                .text_size(px(style::font::PX_11))
                .text_color(muted)
                .child("当前版本")
                .into_any_element()
        } else {
            let is_rollback = is_rollback(r.tag.as_str(), self.tool.current_tag.as_deref());
            let verb = if is_rollback { "回退" } else { "用此版" };
            let tag_note = r.tag.clone();
            let tag_pick = r.tag.clone();
            h_flex()
                .gap_1()
                .child(
                    btn(("vnote", ix))
                        .label("日志")
                        .xs()
                        .ghost()
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.notes_tag = Some(tag_note.to_string());
                            this.set_panel(CardPanel::Notes, cx);
                        })),
                )
                .child(
                    // my.html `verRow`（行 1283）：日志=.btn.ghost.xs，用此版/回退**都是裸 .btn.xs**
                    // （有边框默认变体），不是 primary。照图纸两态同款。
                    btn(("vpick", ix)).label(verb).xs().on_click(cx.listener(
                        move |this, _ev, _window, cx| {
                            // P-007: 只回填目标版本，不立即触发更新
                            this.target_tag = Some(tag_pick.to_string());
                            this.set_panel(CardPanel::Main, cx);
                        },
                    )),
                )
                .into_any_element()
        };

        h_flex()
            .items_center()
            .gap(px(8.))
            .py(px(9.))
            .px(px(13.))
            .border_b_1()
            .border_color(row_border)
            .when(is_current, |this| {
                // 当前版本行：success 极淡底（HTML color-mix success 6%）。
                this.bg(crate::ui::style::wash(success))
            })
            .child(
                v_flex()
                    .flex_1()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .font_family(mono)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(style::font::PX_12_5))
                                    .child(r.tag.clone()),
                            )
                            .when_some(badge, |this, b| this.child(b)),
                    )
                    .when(!meta.is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(px(style::font::PX_10))
                                .text_color(crate::ui::style::faint(theme))
                                .child(meta),
                        )
                    }),
            )
            .child(actions)
    }

    // ---------------- 更新日志面板 ----------------
    fn render_notes(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let faint = crate::ui::style::faint(theme);
        let row_border = theme.table_row_border;
        let mono_chip = theme.mono_font_family.clone();
        let muted_chip = theme.muted_foreground;

        // `.phead`：返回键 + 标题（无副标题）。
        let back = self.back_button(cx);
        let header = panel_phead(back, Some(("更新日志", None)), row_border, faint);

        // 数据区：加载/错误/空 → 占位段；就绪 → nchips + nbody 两段。
        // 拆掉原中间 `body` 容器：nchips / nbody 升为根直接子段，各自贴边 padding + 分隔线，
        // 对齐 my.html `.nchips`（padding 10/13 + border-b + flex-wrap）与 `.nbody`（padding 12/15）。
        enum NotesBody {
            Loading,
            Err(String),
            Empty,
            Ready { chips: AnyElement, body: AnyElement },
        }
        let body_kind = match &self.releases {
            ReleasesState::NotLoaded | ReleasesState::Loading => NotesBody::Loading,
            ReleasesState::Err(e) => NotesBody::Err(format!("加载失败：{e}")),
            ReleasesState::Loaded(all) => {
                let shown = self.shown_releases(all);
                if shown.is_empty() {
                    NotesBody::Empty
                } else {
                    // 选中版本：notes_tag 命中则用之，否则取列表首条。
                    let selected = self
                        .notes_tag
                        .clone()
                        .filter(|t| shown.iter().any(|r| r.tag.as_str() == t))
                        .or_else(|| shown.first().map(|r| r.tag.to_string()));

                    // `.nchips`：版本药丸行（mono / 11px）。padding 10/13 + 底分隔线 + flex-wrap。
                    let mut chips = h_flex()
                        .gap(px(6.))
                        .flex_wrap()
                        .px(px(13.))
                        .py(px(10.))
                        .border_b_1()
                        .border_color(row_border);
                    for (ix, r) in shown.iter().enumerate() {
                        let tag = r.tag.clone();
                        let active = selected.as_deref() == Some(tag.as_str());
                        let tag_click = tag.clone();
                        chips = chips.child(
                            // my.html `.nchip`：mono 字体、11px；未选中=有边框药丸 + muted 字，
                            // 选中=primary 药丸（白字）。btn 的 primary 变体 border 默认即 primary 色，
                            // 与设计 `.nchip.on{border-color:primary-bg}` 一致。
                            btn(("nchip", ix))
                                .label(tag)
                                .xs()
                                .px(px(9.)) // my.html `.nchip` padding 4·9（xs 默认 px8/py3）
                                .py(px(4.))
                                .rounded_full()
                                .font_family(mono_chip.clone())
                                .map(|b| {
                                    if active {
                                        b.primary()
                                    } else {
                                        b.text_color(muted_chip)
                                    }
                                })
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    this.notes_tag = Some(tag_click.to_string());
                                    cx.notify();
                                })),
                        );
                    }
                    let chips = chips.into_any_element();
                    // 正文（选中 release 的 body）。`.nbody` padding 12/15（左右 15，比其他段宽）。
                    let sel = shown
                        .iter()
                        .find(|r| selected.as_deref() == Some(r.tag.as_str()));
                    let title = sel
                        .map(|r| format!("{} {}", self.tool.name, r.tag))
                        .unwrap_or_default();
                    let notes_body = sel
                        .and_then(|r| r.notes.as_ref())
                        .map(|notes| render_release_notes_body(notes, cx))
                        .unwrap_or_else(|| {
                            div()
                                .w_full()
                                .text_size(px(style::font::PX_12_5))
                                .text_color(muted)
                                .child("（无 release notes）")
                                .into_any_element()
                        });
                    let body = div()
                        .id("nbody")
                        .max_h(px(SCROLL_MAX_H))
                        .px(px(15.))
                        .py(px(12.))
                        .child(
                            v_flex()
                                .gap_1()
                                .when(!title.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(SharedString::from(title)),
                                    )
                                })
                                // release notes 走扁平纯文本渲染（绕开 TextView::markdown 栈溢出）。
                                .child(notes_body),
                        )
                        .overflow_y_scrollbar()
                        .into_any_element();

                    NotesBody::Ready { chips, body }
                }
            }
        };

        // `.pfoot`：「在对话框中看全文」按钮区，顶分隔线、按钮 flex:1 居中。
        // my.html 行 1321 = `.btn.sm` + `.pfoot .btn{flex:1;justify-content:center}`。
        let fulllog_handler = cx.listener(|this, _ev, window, cx| {
            let picked = if let ReleasesState::Loaded(all) = &this.releases {
                let shown = this.shown_releases(all);
                let selected = this
                    .notes_tag
                    .clone()
                    .filter(|t| shown.iter().any(|r| r.tag.as_str() == t))
                    .or_else(|| shown.first().map(|r| r.tag.to_string()));
                selected
                    .and_then(|tag| all.iter().find(|r| r.tag.as_str() == tag))
                    .map(|r| (r.tag.to_string(), r.raw_body.clone()))
            } else {
                None
            };
            if let Some((tag, body)) = picked {
                let name = this.tool.name.clone();
                show_release_notes(window, cx, &name, &tag, body.as_deref());
            }
        });
        let footer = div()
            .px(px(13.))
            .py(px(10.))
            .border_t_1()
            .border_color(row_border)
            .child(
                btn("fulllog")
                    .sm()
                    .w_full()
                    .label("在对话框中看全文")
                    .icon("icons/ext.svg")
                    .on_click(fulllog_handler),
            );

        // 根容器不设 gap：各分区自带 padding + border，对齐 my.html `.panel` 结构。
        let mut root = v_flex().w(px(CARD_W)).child(header);
        match body_kind {
            NotesBody::Loading => root = root.child(placeholder("加载更新日志中…", muted)),
            NotesBody::Err(e) => root = root.child(placeholder_err(e, danger)),
            NotesBody::Empty => root = root.child(placeholder("暂无更新日志", muted)),
            NotesBody::Ready { chips, body } => {
                root = root.child(chips).child(body);
            }
        }
        root.child(footer).into_any_element()
    }

    // ---------------- 编辑设置面板 ----------------
    fn render_edit_panel(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let radius = theme.radius;
        let secondary = theme.secondary;
        let border = theme.border;
        let target = self
            .tool
            .entry
            .clone()
            .unwrap_or_else(|| "未选择".to_string());
        let probe = self
            .tool
            .probe
            .as_ref()
            .map(|p| format!("{} · {}", p.version, p.timestamp))
            .unwrap_or_else(|| "尚未探测".to_string());

        v_flex()
            .w(px(CARD_W))
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(self.back_button(cx))
                    .child(div().font_weight(FontWeight::MEDIUM).child("编辑设置")),
            )
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded(radius)
                    .bg(secondary)
                    .border_1()
                    .border_color(border)
                    .child(summary_row(
                        "安装目录",
                        self.tool.install_dir.display().to_string(),
                        cx,
                    ))
                    .child(summary_row("目标程序", target, cx))
                    .child(summary_row("本地版本", probe, cx))
                    .child(summary_row(
                        "资源规则",
                        self.tool
                            .asset_pattern
                            .clone()
                            .unwrap_or_else(|| "自动匹配".to_string()),
                        cx,
                    )),
            )
            .child(
                div()
                    .text_size(px(style::font::PX_11))
                    .text_color(muted)
                    .child("完整字段、目标程序选择和资源匹配预览在编辑表单中处理。"),
            )
            .child(
                btn("open-full-edit")
                    .primary()
                    .w_full()
                    .label("打开完整编辑表单")
                    .icon("icons/edit.svg")
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.request_edit(cx);
                    })),
            )
            .into_any_element()
    }

    /// 子面板左上角的「返回主菜单」按钮。my.html `.back`：26×26 无边框、muted、hover 显形。
    fn back_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("card-back")
            .size(px(style::dims::CONTROL_SM))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(style::radius::SM))
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .hover(|s| s.bg(cx.theme().secondary))
            .child(
                Icon::empty()
                    .path("icons/chevL.svg")
                    .size(px(style::dims::ICON_2XS)),
            )
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.set_panel(CardPanel::Main, cx);
            }))
    }
}

impl Render for ToolCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 进入数据面板时懒加载 releases（已加载/加载中则跳过）。
        // 动画期间旧面板若是数据面板也要懒加载，否则横移时旧面板空白。
        if matches!(self.panel, CardPanel::Versions | CardPanel::Notes)
            || matches!(
                self.prev_panel,
                Some(CardPanel::Versions | CardPanel::Notes)
            )
        {
            self.ensure_releases(cx);
        }

        // 段控白滑块逐帧推进：把进度更新到本帧位置；若仍在过渡则请求下一帧。
        // 与列宽 grip 同手法（闭式插值、不依赖 with_animation）。段控只在主面板可见
        // （含切走时主面板作 outgoing 横滑出），故仅当主面板在屏才请求动画帧——否则用户
        // 在 200ms 窗口内切到版本/日志面板时，滑块过渡会徒劳地驱动那些面板每帧重绘。
        // 进度仍照常推进（闭式插值与帧无关，切回主面板时位置自然正确）。
        self.seg_thumb.progress = self.seg_thumb.step();
        let main_on_screen =
            self.panel == CardPanel::Main || self.prev_panel == Some(CardPanel::Main);
        if self.seg_thumb.active() && main_on_screen {
            window.request_animation_frame();
        }

        // 面板主体：动画期间走「双面板并排横移 + 高度形变」，否则静态单面板。
        let body = self.render_panel_stack(window, cx);

        // 卡片根：测量自身 bounds（供气泡换算相对坐标）+ 内容 + 置顶气泡（最后子元素）。
        // 气泡作为根的**最后一个子元素**，画在所有内容与其边框之上（gpui border 画在子元素之后，
        // 故必须把气泡抬到带边框容器之外才能盖住分割线/右边框，见 help_hint 模块头注）。
        let entity = cx.entity();
        div()
            .relative()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        // 仅当变化时 notify：首次测得触发一次重渲染（气泡据此定位），之后不回流。
                        entity.update(cx, |c, cx| {
                            if c.card_bounds != Some(bounds) {
                                c.card_bounds = Some(bounds);
                                cx.notify();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(body)
            .children(self.render_active_tip(cx))
    }
}

impl ToolCard {
    /// 渲染单个面板内容（按 `panel` 分发）。`measure=true` 时在末尾挂一个高度测量 canvas，
    /// 把该面板自然高度回写 `panel_heights`（高度形变的目标值来源）。
    ///
    /// **谁测高**：静态渲染的当前面板、以及切换动画里的 **incoming（目标）面板** 都传
    /// `measure=true`——incoming 在正常流内、`.left()` 只位移绘制不扰动布局，测得的仍是自然高度，
    /// 故首切就能把目标高度记进 `panel_heights`，下次进入即可升级为平滑形变。
    /// **outgoing（旧）面板** 走 `absolute` 叠加、不参与高度，传 `measure=false` 不测。
    fn render_panel(
        &self,
        panel: CardPanel,
        measure: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = match panel {
            CardPanel::Main => self.render_main(window, cx),
            CardPanel::Versions => self.render_versions(window, cx),
            CardPanel::Notes => self.render_notes(cx),
            CardPanel::Edit => self.render_edit_panel(window, cx),
        };
        if !measure {
            return div().w(px(CARD_W)).child(content).into_any_element();
        }
        let entity = cx.entity();
        div()
            .relative()
            .w(px(CARD_W))
            .child(content)
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let h = f32::from(bounds.size.height);
                        entity.update(cx, |c, cx| {
                            if (c.panel_heights.get(&panel).copied().unwrap_or(0.0) - h).abs() > 0.5
                            {
                                c.panel_heights.insert(panel, h);
                                cx.notify();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }

    /// 面板栈渲染：静态时只渲染当前面板（并经 `render_panel` 测高）；切换动画期间叠两面板做
    /// 横滑（`.pop-track` 等价）+ 可选高度形变（`.pop-nav` 等价）。
    ///
    /// **结构（关键，根治「首切塌 0 高度猛弹」）**：incoming（目标）面板放进**正常流**撑起容器
    /// 高度，outgoing（旧）面板走 `absolute` 叠在其上——故容器高度恒等于目标面板自然高度，
    /// 与「目标高度是否已测得」无关，**结构上永不塌 0**。这与旧实现的本质差别：旧版两面板都
    /// `absolute`、容器靠 `h_full` 取被动画约束的高度，一旦缺测高 fallback 不设高度就塌成 0。
    ///
    /// **横滑**：两面板各自挂同一 `delta` 的 `.left()`——incoming 从 `enter_from`(±w) 滑到 0、
    /// outgoing 从 0 滑到 `-enter_from`，外层 `overflow_hidden` 裁掉滑出部分。incoming 在流内、
    /// `.left()` 只位移绘制不扰动布局测量，故 `measure=true` 仍测得自然高度（见 `render_panel`）。
    ///
    /// **高度形变（渐进增强）**：仅当本次切换 `panel_morph=true`（在 `set_panel` 冻结：两端高度
    /// 都已测得）才插值约束容器高度；否则不约束、由流内 incoming 面板瞬时定到目标高（首切走此路，
    /// 只横滑不形变——用户选定行为）。冻结而非每帧实时判断，杜绝「动画中途才测到目标高、形变半途
    /// 接管 → 跳变」。
    ///
    /// **方向**：`panel_level`（Main=0 / Versions·Notes=1）之差 >0=进深层（新面板从右滑入）、
    /// <0=返回（新面板从左滑入）、=0=同级（不横滑，直接静态）。
    ///
    /// **时长**：统一取 `dur::POP_NAV`(280ms)，偏离 my.html 横滑 300ms 仅 20ms，视觉无差。
    fn render_panel_stack(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let current = self.panel;
        // 静态：只渲染当前面板（含测高 canvas）。
        let Some(prev) = self.prev_panel.filter(|_| self.panel_animating) else {
            return self.render_panel(current, true, window, cx);
        };

        let dir = panel_level(current) as i32 - panel_level(prev) as i32;
        if dir == 0 {
            // 同级切换（理论上不经此路径）：直接静态，不横滑。
            return self.render_panel(current, true, window, cx);
        }
        let w = CARD_W;
        // 新面板进入侧：dir>0（进深层）从右(+w)入；dir<0（返回）从左(-w)入。
        let enter_from = dir.signum() as f32 * w;
        let seq = self.panel_seq;

        // incoming（目标）面板：在正常流内、`measure=true` 撑起容器高度并测高（首切即记目标高，
        // 下次进入升级为平滑形变）。outgoing（旧）面板：absolute 叠加、不测高。
        let cur_panel = self.render_panel(current, true, window, cx);
        let prev_panel = self.render_panel(prev, false, window, cx);

        // 高度形变（渐进增强）：仅 panel_morph 时插值约束高度；否则不约束（流内 incoming 瞬时定高）。
        let morph = self.panel_morph;
        let prev_h = self.panel_heights.get(&prev).copied();
        let cur_h = self.panel_heights.get(&current).copied();

        // incoming：流内，横滑 enter_from→0。relative + `.left()` 只位移绘制，不扰动布局测量。
        let cur_layer = div().relative().w(px(w)).child(cur_panel).with_animation(
            ("pop-stack-cur", seq),
            Animation::new(style::motion::dur::POP_NAV).with_easing(style::motion::ease_primary()),
            move |this, delta| this.left(px(enter_from * (1.0 - delta))),
        );

        // outgoing：absolute 叠在 incoming 之上，横滑 0→-enter_from（与 incoming 同向同速错开一个身位）。
        let prev_layer = div()
            .absolute()
            .top_0()
            .w(px(w))
            .child(prev_panel)
            .with_animation(
                ("pop-stack-prev", seq),
                Animation::new(style::motion::dur::POP_NAV)
                    .with_easing(style::motion::ease_primary()),
                move |this, delta| this.left(px(-enter_from * delta)),
            );

        // 外层裁剪视口：装 incoming（流内、定高）+ outgoing（absolute 叠加）。
        // 高度形变开启时，最后接高度动画把容器从 prev_h 插值到 cur_h；否则容器高度自然 = incoming 高。
        let viewport = div()
            .relative()
            .w(px(w))
            .overflow_hidden()
            .child(cur_layer)
            .child(prev_layer);

        if morph && let (Some(ph), Some(ch)) = (prev_h, cur_h) {
            viewport
                .with_animation(
                    ("pop-stack-h", seq),
                    Animation::new(style::motion::dur::POP_NAV)
                        .with_easing(style::motion::ease_primary()),
                    move |this, delta| {
                        // 全程钉死插值高度（delta=1 时精确 = cur_h），与流内 incoming 自然高度一致，
                        // 交接给静态渲染时高度连续、无跳变。
                        this.h(px(ph + (ch - ph) * delta))
                    },
                )
                .into_any_element()
        } else {
            viewport.into_any_element()
        }
    }
}

impl ToolCard {
    /// 把激活的 `?` 气泡定位为卡片根的最后子元素（置顶）。需已测得该 `?` 与卡片的 bounds。
    fn render_active_tip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hint = self.active_hint.clone()?;
        let tip = self.hint_bounds.get(hint.key)?;
        let card = self.card_bounds.as_ref()?;
        // `?` 相对卡片的坐标。
        let rel_x = f32::from(tip.origin.x - card.origin.x);
        let rel_y = f32::from(tip.origin.y - card.origin.y);
        let card_w = f32::from(card.size.width);
        let card_h = f32::from(card.size.height);
        const BUBBLE_W: f32 = 212.0;
        // 水平：OpenRight 左缘对齐 `?`；OpenLeft 右缘对齐 `?`。再钳进卡片宽内——不越过卡片
        // 右边框区（从而也不会被 popover 右边框盖住）。
        let left = match hint.placement {
            HelpHintPlacement::OpenRight => rel_x,
            HelpHintPlacement::OpenLeft => rel_x + 15.0 - BUBBLE_W,
        };
        let left = left.clamp(0.0, (card_w - BUBBLE_W).max(0.0));
        // 垂直：气泡底贴在 `?` 上方约 5px，向上展开（高度自适应，用 bottom inset 定位）。
        let bottom = (card_h - (rel_y - 5.0)).max(0.0);
        // 进场（对齐 my.html `.qtip transition .14s`）：淡入 + 上移 QTIP(3px) 收敛，
        // id 含 hint_seq → 每次悬停（含切换不同 `?`）重播。出场当前瞬时（hover 离开即 None），
        // 与「hover 底色无缓动」同属接受差异。
        let seq = self.hint_seq;
        Some(
            div()
                .absolute()
                .left(px(left))
                .bottom(px(bottom))
                .child(tip_bubble(hint.text, cx))
                .with_animation(
                    ("qtip-in", seq),
                    Animation::new(style::motion::dur::QTIP)
                        .with_easing(style::motion::ease_primary()),
                    move |this, delta| {
                        this.opacity(delta)
                            .bottom(px(bottom - (1.0 - delta) * style::motion::offset::QTIP))
                    },
                )
                .into_any_element(),
        )
    }
}

/// 子面板通用 `.phead`：返回键 + 标题（12.5px / 600）+ 可选副标题（11px faint）+ 底分隔线。
///
/// 主面板 `render_main` 的 `.phead` 因含源 chip / 版本态而结构不同，不走此 helper；
/// Versions / Notes 子面板标题区结构一致，统一从这儿出，避免三处手搓 drift。gap 与 padding
/// 取自 my.html `.phead{gap:9px;padding:11px 13px;border-bottom:1px solid row-border}`。
/// `title = (文案, 可选副标题)`；副标题走第三级 faint（非 muted），本函数自取 theme，调用方无需传。
/// 子面板通用 `.phead`：返回键 + 标题（12.5px / 600）+ 可选副标题（11px faint）+ 底分隔线。
///
/// 主面板 `render_main` 的 `.phead` 因含源 chip / 版本态而结构不同，不走此 helper；
/// Versions / Notes 子面板标题区结构一致，统一从这儿出，避免三处手搓 drift。gap 与 padding
/// 取自 my.html `.phead{gap:9px;padding:11px 13px;border-bottom:1px solid row-border}`。
/// `title = (文案, 可选副标题)`；副标题走第三级 faint（非 muted）。
/// 不取 `cx`：调用方先算好 `row_border` / `faint` 传入，避免与 `back_button(cx)` 的 `cx` 借用冲突。
fn panel_phead(
    back: impl IntoElement,
    title: Option<(&'static str, Option<String>)>,
    row_border: Hsla,
    faint: Hsla,
) -> AnyElement {
    h_flex()
        .items_center()
        .gap(px(9.))
        .px(px(13.))
        .py(px(11.))
        .border_b_1()
        .border_color(row_border)
        .child(back)
        .when_some(title, |this, (label, sub)| {
            this.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(style::font::PX_12_5))
                    .child(label),
            )
            .when_some(sub, |this, s| {
                this.child(
                    div()
                        .text_size(px(style::font::PX_11))
                        .text_color(faint)
                        .child(s),
                )
            })
        })
        .into_any_element()
}

/// 面板内加载/空态占位段：muted 文字、贴边 padding 13（与 `.phead` 同宽，但无 border）。
fn placeholder(text: &str, muted: Hsla) -> AnyElement {
    div()
        .px(px(13.))
        .py(px(11.))
        .text_size(px(style::font::PX_12_5))
        .text_color(muted)
        .child(text.to_string())
        .into_any_element()
}

/// 面板内错误占位段：danger 文字。与 [`placeholder`] 同结构，仅换色。
fn placeholder_err(text: String, danger: Hsla) -> AnyElement {
    div()
        .px(px(13.))
        .py(px(11.))
        .text_size(px(style::font::PX_12_5))
        .text_color(danger)
        .child(SharedString::from(text))
        .into_any_element()
}

fn summary_row(label: &'static str, value: String, cx: &mut Context<ToolCard>) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(64.))
                .text_size(px(style::font::PX_11))
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .truncate()
                .text_size(px(style::font::PX_12_5))
                .font_family(theme.mono_font_family.clone())
                .child(value),
        )
}

/// 字节数 → 人类可读体积（与 downloader/probe 同口径）。
fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// my.html `.tag-mini`：9px / padding .5·4 / 胶囊圆角 / 600 字重 / 语义浅底（soft_tint）。
/// 统一 BETA / 最新稳定 / 当前 / 当前·最新 四种徽标——避免各处用 `Tag` 变体导致尺寸不齐，
/// 且语义浅底走 [`style::soft_tint`]，根治暗色下 magenta_light 浅底 + magenta 浅字糊成一团的坑。
fn tag_mini(color: Hsla, label: impl Into<SharedString>) -> impl IntoElement {
    let tint = crate::ui::style::soft_tint(color);
    div()
        .flex_shrink_0()
        .px(px(4.))
        .py(px(0.5))
        .rounded_full()
        .bg(tint.bg)
        .text_size(px(style::font::PX_9))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tint.fg)
        .child(label.into())
}

/// 测试版通道开关旁的 BETA 小徽标（magenta 语义浅底）。
fn beta_tag(cx: &App) -> impl IntoElement {
    tag_mini(cx.theme().magenta, "BETA")
}

/// 选中的 tag 相对当前已装版本是否为「回退」（更旧）。current 为 None（未装）时不算回退。
fn is_rollback(tag: &str, current: Option<&str>) -> bool {
    match current {
        // is_up_to_date(Some(tag), cur) == (tag >= cur)；取反即 tag < cur。
        Some(cur) => !version::is_up_to_date(Some(tag), cur),
        None => false,
    }
}
