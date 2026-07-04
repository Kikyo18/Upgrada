//! 自绘下拉控件 —— 全应用三处下拉（设置「默认安装目录」/「时区」、编辑模态「目标程序」）
//! 统一走这一套。**三层分离、各自高内聚**：
//!
//! - **状态** [`DropdownState`]：展开标志 + 进场动画序号 + 触发器窗口 bounds。每个下拉持一个。
//! - **外观** [`dropdown_trigger`] / [`dropdown_option`] / [`dropdown_divider`]：纯渲染，my.html
//!   `.set-trigger` / `.set-opt` / `.set-divider` 的唯一实现。
//! - **机制** [`dropdown_overlay`]：浮层骨架（提到上层避免被滚动裁剪/被后续兄弟覆盖、`anchored`
//!   按触发器 bounds 定位、下方空间不足上翻、全屏捕获层点外即关、进场只位移不透明）。
//!
//! **与具体视图解耦**：全部泛型于宿主视图 `V`，交互经调用方传入的闭包回流（`cx.listener`），
//! 模块不认识 `AppView`。故任意 `Render` 视图都能复用；新增下拉只需加一个 `DropdownState` 字段。
//!
//! 浮层挂载点由调用方决定（设置页挂 app 根、exe 挂模态层——因二者所在层级不同），但浮层
//! **骨架**这一份在此，不再各处复制（曾经设置/exe 两份 ~90% 雷同的退场）。

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::{ActiveTheme, Icon, h_flex, v_flex};

use crate::ui::style;

/// 下拉进退场时长，对齐 my.html `.set-menu` 的 `ctxin .14s`（crisp、不拖沓）。进场 150ms：
/// 预热帧已先承载菜单首次布局/文本 shaping（时区 38 项 + check SVG），故无需再靠拉长时长去
/// 吸收首帧重排；配 `ease_primary`（ease-out 快起步）读作「弹开即落定」。退场更利落（120ms）：
/// my.html 关闭本是 `display:none` 瞬时消失，这里给一段极短淡出收尾，避免突兀。
const ENTER_DUR: Duration = Duration::from_millis(150);
const EXIT_DUR: Duration = Duration::from_millis(120);
const DROPDOWN_MARGIN: f32 = 8.;
const DROPDOWN_GAP: f32 = 6.; // 触发器与菜单的固定缝隙（对齐 my.html `.set-menu top:calc(100% + 6px)`）。

#[derive(Clone, Copy, Debug, PartialEq)]
struct DropdownAnchor {
    corner: Corner,
    position: Point<Pixels>,
    open_up: bool,
}

/// 单个下拉的可变状态 —— **帧驱动动画状态机**（与 `ModalAnim` 同款工艺：预热帧 + retarget 续接）。
///
/// `progress` 0=完全收起（不渲染菜单）、1=完全展开。`open`/`close` 不再瞬时摘除菜单，而是
/// `retarget` 目标进度；菜单只要 `progress>0` 就保留渲染，落到 0 才真正卸载 → **退场动画得以播放**。
/// 中途反向（开到一半又关 / 多次点击）从当前 `progress` 平滑续接，不再硬切（治「多次点击粗糙」）。
///
/// **预热帧**（`warmup_pending`）：从全关打开时先以 progress=0 不可见地渲染一帧，让菜单子树完成
/// 首次布局 / 文本 shaping / SVG 栅格化，下一帧才开始计时进场——否则首帧重排撞进可见入场，读作
/// 「弹出」而非滑入（与 `ModalAnim::enter_warmup_pending` 同源）。
///
/// `bounds`：触发器窗口坐标（canvas 静默回写，供浮层 `anchored` 定位）。
/// `seq`：chevron 旋转动画 id（每次改向 +1 触发重播）。
pub struct DropdownState {
    progress: f32,
    /// 本段过渡的起点进度。`retarget` 改向时快照当前 `progress`，使中途反向从眼下位置续接。
    from: f32,
    target: f32,
    /// 本段过渡的起始时刻（`retarget` 改向时重置）。
    start: Instant,
    /// 从全关（progress≈0）打开时先渲染一帧不可见预热帧，下一帧才真正计时。
    warmup_pending: bool,
    pub seq: usize,
    pub bounds: Option<Bounds<Pixels>>,
    /// 菜单上一帧实测高度（canvas 回写）。它用于判断下方空间是否足够；首开未测得→保守下展。
    pub menu_h: Option<f32>,
}

impl Default for DropdownState {
    fn default() -> Self {
        Self {
            progress: 0.,
            from: 0.,
            target: 0.,
            start: Instant::now(),
            warmup_pending: false,
            seq: 0,
            bounds: None,
            menu_h: None,
        }
    }
}

impl DropdownState {
    /// 是否处于「展开意图」（target 朝 1）。供互斥判断 / chevron 朝向用。
    pub fn is_open(&self) -> bool {
        self.target > 0.5
    }

    /// 是否仍需渲染菜单（展开中 / 已展开 / 退场未播完 / 预热帧）。`progress` 落到 0 才不再渲染。
    pub fn is_visible(&self) -> bool {
        self.warmup_pending || self.progress > 0.001 || self.target > 0.001
    }

    /// 是否处于「退场中」（target 已是关、但 progress 还没落到 0、动画在播）。
    /// 供浮层在退场期放行捕获层点击——见 [`dropdown_overlay`] 的 `closing` gate
    /// （同 `modal_shell` 的退场期放行：避免「关下拉后立刻点别处」那一击被还没卸载的捕获层吞掉）。
    pub fn is_closing(&self) -> bool {
        self.target <= 0.001 && self.progress > 0.001
    }

    /// 改向到目标进度（1=展开，0=收起）。目标未变则不打断；变了则快照当前 progress 为新起点、
    /// 以此刻为过渡起点，并 bump `seq` 让 chevron 旋转重播。返回是否真的改了向。
    /// 从全关打开（target=1 且 progress≈0）时置预热帧。
    fn retarget(&mut self, target: f32) -> bool {
        if (self.target - target).abs() < f32::EPSILON {
            return false;
        }
        self.from = self.progress;
        self.target = target;
        self.warmup_pending = target > 0.5 && self.progress <= 0.001;
        self.start = Instant::now();
        self.seq = self.seq.wrapping_add(1);
        true
    }

    /// 翻转展开/收起。
    pub fn toggle(&mut self) {
        let t = if self.is_open() { 0.0 } else { 1.0 };
        self.retarget(t);
    }

    /// 收起。返回是否发生了改向（已收起则 false，调用方据此决定是否 `notify`）。
    pub fn close(&mut self) -> bool {
        self.retarget(0.0)
    }

    /// 推进动画一帧，返回当前 `progress`。
    /// - 预热帧：第一次调用返回 0（不可见），并把计时起点挪到此刻，下帧起真正进场。
    /// - 进退场统一走 `ease_primary_value`（`--ease` = ease-out 快起步减速收尾），对齐 my.html
    ///   `.set-menu` 的 `transition .14s var(--ease)`——快起步让「点击即弹开」跟手、不犹豫。
    ///   （此前进场误用 emphasized S 形：平缓慢起步在帧驱动下读作「先迟疑再蹦出」=「打开粗糙」根因。）
    ///   与帧率无关的闭式插值。
    fn step(&mut self) -> f32 {
        if self.warmup_pending {
            self.warmup_pending = false;
            self.from = self.progress;
            self.start = Instant::now();
            return self.progress;
        }
        if (self.progress - self.target).abs() <= 0.001 {
            self.progress = self.target;
            return self.progress;
        }
        let enter = self.target > self.from;
        let dur = if enter { ENTER_DUR } else { EXIT_DUR };
        let t = (self.start.elapsed().as_secs_f32() / dur.as_secs_f32()).min(1.0);
        let e = style::motion::ease_primary_value(t);
        self.progress = self.from + (self.target - self.from) * e;
        if (self.progress - self.target).abs() <= 0.001 {
            self.progress = self.target;
        }
        self.progress
    }

    /// 渲染路径每帧调用：推进动画一帧并返回 `(progress, 是否仍在过渡)`。
    /// 调用方据 `progress` 算菜单 opacity/位移、据第二项决定是否 `request_animation_frame`。
    pub fn tick(&mut self) -> (f32, bool) {
        let p = self.step();
        (p, self.animating())
    }

    /// 是否还在过渡中（需请求下一帧）。预热帧也算（下一帧要真正起播）。
    fn animating(&self) -> bool {
        self.warmup_pending || (self.progress - self.target).abs() > 0.001
    }

    /// canvas 回写触发器窗口 bounds；仅当变化时写入并返回 `true`（供调用方据此决定是否 `notify`，
    /// 避免每帧无谓回流）。
    pub fn set_bounds(&mut self, b: Bounds<Pixels>) -> bool {
        if self.bounds != Some(b) {
            self.bounds = Some(b);
            true
        } else {
            false
        }
    }

    /// canvas 回写菜单实测高度；仅当变化超过 0.5px 才写入并返回 `true`（供调用方决定是否 `notify`）。
    /// 上翻判断用它确认菜单真实高度，避免首帧未知高度时误判方向。
    pub fn set_menu_h(&mut self, h: f32) -> bool {
        if self.menu_h.map(|cur| (cur - h).abs() > 0.5).unwrap_or(true) {
            self.menu_h = Some(h);
            true
        } else {
            false
        }
    }
}

fn dropdown_anchor(
    bounds: Bounds<Pixels>,
    menu_h: Option<f32>,
    max_h: f32,
    viewport_h: f32,
) -> DropdownAnchor {
    let trigger_top = f32::from(bounds.origin.y);
    let trigger_bottom = f32::from(bounds.bottom());

    // 上翻判据：下方放不下「实测菜单高（未知则用 max_h 估）」。上翻还要求**已实测到高度**——
    // 否则无法确认菜单真实高度，首开先下展，下一帧测得后若需上翻自动归位。
    let est_h = menu_h.unwrap_or(max_h);
    let space_below = viewport_h - trigger_bottom - DROPDOWN_MARGIN;
    let open_up = menu_h.is_some() && space_below < est_h + DROPDOWN_GAP;

    // `Corner` 表示子元素哪个角贴到 `position`：下展让菜单左上角贴触发器左下方；
    // 上翻让菜单左下角贴触发器左上方。这样菜单边缘和触发器之间始终保留 GAP。
    let (corner, position) = if open_up {
        (
            Corner::BottomLeft,
            point(bounds.origin.x, px(trigger_top - DROPDOWN_GAP)),
        )
    } else {
        (
            Corner::TopLeft,
            point(bounds.origin.x, px(trigger_bottom + DROPDOWN_GAP)),
        )
    };

    DropdownAnchor {
        corner,
        position,
        open_up,
    }
}

/// 浮层菜单的可调外观（不同下拉仅这几项有别：底色、最大高度、内边距、`deferred` 优先级）。
pub struct MenuStyle {
    /// 菜单底色（设置页用 `theme.popover`，模态内用 `theme.background` 贴合卡面）。
    pub bg: Hsla,
    /// 菜单滚动区最大高度（项多时内部滚动）。
    pub max_h: f32,
    /// 菜单滚动区内边距。
    pub inner_pad: f32,
    /// `deferred` 绘制优先级（越大越靠上；与其他浮层共存时用）。
    pub priority: usize,
}

/// 旋转 chevron 图标（展开 180° / 收起 0°），对齐 my.html `.chev transition:transform .2s`。
///
/// 每帧按 `delta` 重建 Icon 设**绝对**角度（不叠加）；`seq` 作 id 触发重播。`seq==0`（首帧、
/// 从未 toggle）静态到位，避免首次挂载从反方向自旋。下拉触发器与「高级折叠区」头部共用。
pub fn chev_rotating(key: &'static str, seq: usize, expanded: bool, color: Hsla) -> AnyElement {
    use std::f32::consts::PI;
    let icon = move |angle: f32| {
        Icon::empty()
            .path("icons/chevron-down.svg")
            .size(px(style::dims::ICON_SM))
            .text_color(color)
            .rotate(radians(angle))
    };
    if seq == 0 {
        let rest = if expanded { PI } else { 0. };
        return div().child(icon(rest)).into_any_element();
    }
    div()
        .with_animation(
            (key, seq),
            Animation::new(style::motion::dur::CHEVRON).with_easing(style::motion::ease_primary()),
            move |this, delta| {
                let angle = if expanded {
                    delta * PI
                } else {
                    (1. - delta) * PI
                };
                this.child(icon(angle))
            },
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actual_menu_bounds(anchor: DropdownAnchor, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::from_corner_and_size(anchor.corner, anchor.position, size(px(width), px(height)))
    }

    #[::core::prelude::v1::test]
    fn dropdown_anchor_opens_below_trigger_without_overlap() {
        let trigger = Bounds::new(point(px(40.), px(100.)), size(px(280.), px(36.)));

        let anchor = dropdown_anchor(trigger, Some(220.), 220., 600.);
        let menu = actual_menu_bounds(anchor, 280., 220.);

        assert_eq!(anchor.corner, Corner::TopLeft);
        assert!(!anchor.open_up);
        assert_eq!(menu.top(), trigger.bottom() + px(DROPDOWN_GAP));
    }

    #[::core::prelude::v1::test]
    fn dropdown_anchor_flips_above_trigger_without_overlap() {
        let trigger = Bounds::new(point(px(40.), px(500.)), size(px(280.), px(36.)));

        let anchor = dropdown_anchor(trigger, Some(220.), 220., 600.);
        let menu = actual_menu_bounds(anchor, 280., 220.);

        assert_eq!(anchor.corner, Corner::BottomLeft);
        assert!(anchor.open_up);
        assert_eq!(menu.bottom(), trigger.top() - px(DROPDOWN_GAP));
    }

    #[::core::prelude::v1::test]
    fn dropdown_anchor_waits_for_measured_height_before_flipping() {
        let trigger = Bounds::new(point(px(40.), px(500.)), size(px(280.), px(36.)));

        let anchor = dropdown_anchor(trigger, None, 220., 600.);

        assert_eq!(anchor.corner, Corner::TopLeft);
        assert!(!anchor.open_up);
    }
}

/// 下拉触发器（my.html `.set-trigger`）：前导图标 + 主名（占位时 faint 弱灰）+ 旋转 chevron。
/// 展开态描边走 `ring` + ring 软光圈。`w_full`（宽度由调用方外层决定）。
///
/// 末尾挂一个 `canvas` 把自身窗口 bounds 经 `on_measure` 回写宿主（供浮层定位）；点击经
/// `on_toggle` 回流，并把**渲染期快照** `open`（点击那一刻是否已展开）作参数传出——调用方据它
/// 决定开/关，**不要**在回调里再读实时 `is_open()`：浮层的全屏捕获层绘制在触发器之上、冒泡时先
/// fire 其 `close` 把实时状态改成「已关」，触发器随后再读就会误判又重开（同钮永远关不掉，正是
/// `tool_table` kebab 注释里记的那个竞态）。两个回调都泛型于宿主 `V`，模块不认识具体视图。
#[allow(clippy::too_many_arguments)]
pub fn dropdown_trigger<V, FToggle, FMeasure>(
    id: impl Into<ElementId>,
    chev_key: &'static str,
    icon_path: &'static str,
    name: impl Into<SharedString>,
    is_placeholder: bool,
    state: &DropdownState,
    on_toggle: FToggle,
    on_measure: FMeasure,
    cx: &mut Context<V>,
) -> AnyElement
where
    V: 'static,
    FToggle: Fn(&mut V, bool, &mut Window, &mut Context<V>) + 'static,
    FMeasure: Fn(&mut V, Bounds<Pixels>, &mut Context<V>) + 'static,
{
    let open = state.is_open();
    let seq = state.seq;
    let theme = cx.theme();
    let name_color = if is_placeholder {
        style::faint(theme)
    } else {
        theme.foreground
    };
    let ring = theme.ring;
    let border = theme.border;
    let muted = theme.muted_foreground;
    let bg = theme.background;
    let radius = theme.radius;
    let entity = cx.entity();

    // 内层触发器：带 padding/border 的可见控件本体（border-box 由外层 wrapper 决定宽度）。
    let inner = h_flex()
        .id(id.into())
        .w_full()
        .items_center()
        .gap(px(8.))
        .px(px(11.))
        .py(px(8.))
        .rounded(radius)
        .bg(bg)
        .border_1()
        .text_size(px(style::font::PX_12_5))
        .cursor_pointer()
        .map(|b| {
            if open {
                b.border_color(ring).shadow(vec![BoxShadow {
                    color: ring.opacity(0.18),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(3.),
                }])
            } else {
                b.border_color(border).hover(|s| s.border_color(muted))
            }
        })
        .child(
            Icon::empty()
                .path(icon_path)
                .size(px(style::dims::ICON_SM))
                .text_color(muted),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(name_color)
                .text_ellipsis()
                .overflow_hidden()
                .child(name.into()),
        )
        .child(chev_rotating(chev_key, seq, open, muted))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, _ev, window, cx| on_toggle(v, open, window, cx)),
        );

    // 外层 wrapper：**无 padding/border**，宽度 = 调用方给的 `w_full`（撑满 280 定宽框）。
    // canvas 测量层挂在这里——量到的就是 280 外框（origin=真实左缘、width=280），不被内层
    // padding 内缩。测量层必须 `.absolute().inset_0()` 钉住父盒；若只 `.absolute().size_full()`，
    // GPUI 会保留绝对元素的静态位置，测得的 y 可能落在触发器后方，导致菜单多出一整个触发器高度的缝隙。
    // **根因**：canvas 若挂在带
    // px(11) 内距的内层，量到的是偏右、偏窄的内盒，菜单 1:1 拿它定位定宽 → 右移且变窄。
    // （`.relative()` 不是关键：gpui Style 默认就是 `Position::Relative`，每个 div 本就是定位
    // 祖先；关键是被测盒须无 padding/border，对齐 tool_table kebab 那个无内距方块的成立条件。）
    div()
        .relative()
        .w_full()
        .child(inner)
        .child(
            canvas(
                move |bounds, _, cx| {
                    entity.update(cx, |v, cx| on_measure(v, bounds, cx));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .into_any_element()
}

/// 下拉单个选项（my.html `.set-opt`）：18px 勾选列（选中显 success 勾）+ 主名/副说明两行
/// + 可选尾部 meta（右对齐，如 exe 的文件大小）。点击经 `on_click` 回流宿主。
#[allow(clippy::too_many_arguments)]
pub fn dropdown_option<V, F>(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    sub: impl Into<SharedString>,
    meta: Option<SharedString>,
    selected: bool,
    on_click: F,
    cx: &mut Context<V>,
) -> AnyElement
where
    V: 'static,
    F: Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
{
    let theme = cx.theme();
    let faint = style::faint(theme);
    let mono = theme.mono_font_family.clone();
    h_flex()
        .id(id.into())
        .w_full()
        .items_center()
        .gap(px(9.))
        .px(px(9.))
        .py(px(8.))
        .rounded(theme.radius)
        .cursor_pointer()
        .hover(|s| s.bg(theme.secondary))
        .child(
            // 18px 勾选列（对齐 my.html grid 首列）。
            div()
                .w(px(style::ctxmenu::LEAD_W))
                .flex_shrink_0()
                .when(selected, |this| {
                    this.child(
                        Icon::empty()
                            .path("icons/check.svg")
                            .size(px(style::dims::ICON_XS))
                            .text_color(theme.success),
                    )
                }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(style::font::PX_12_5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .text_ellipsis()
                        .overflow_hidden()
                        .child(name.into()),
                )
                .child(
                    div()
                        .text_size(px(style::font::PX_10))
                        .font_family(mono.clone())
                        .text_color(faint)
                        .text_ellipsis()
                        .overflow_hidden()
                        .child(sub.into()),
                ),
        )
        .when_some(meta, |this, m| {
            this.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(style::font::PX_11))
                    .font_family(mono)
                    .text_color(faint)
                    .child(m),
            )
        })
        .on_click(cx.listener(move |v, _ev, window, cx| on_click(v, window, cx)))
        .into_any_element()
}

/// 菜单内分隔线：1px 高、左右留边的细线（如时区「跟随系统」与手动档之间）。
/// 上下留白保持克制，让它读作“线分隔”，而不是另起一组的大块留白隔离。
pub fn dropdown_divider(color: Hsla) -> AnyElement {
    div()
        .h(px(1.))
        .flex_shrink_0()
        .mx(px(9.))
        .my(px(2.))
        .bg(color)
        .into_any_element()
}

/// 下拉浮层骨架（机制层，三处共用）。把已渲染好的 `items` 包成浮层：
/// 全屏捕获层点外即关（`on_close`）+ `deferred(anchored())` 按触发器 `bounds` 定位
/// + 下方空间不足时上翻 + **帧驱动进退场**（opacity 淡入淡出 + 位移收敛，由 `progress` 直接映射）。
///
/// **动画**：`progress`（0=收起、1=展开，调用方每帧 `DropdownState::tick` 算出）直接映射成
/// opacity + 位移——**不再用 `with_animation`**。好处：退场（progress 1→0）也能播（菜单只要
/// `progress>0` 就渲染），且多次点击 / 中途反向从当前 progress 平滑续接（治「开关粗糙、连点卡顿」）。
///
/// **定位**：`anchored().anchor(corner).position(pos)` 的语义是「子元素的 `corner` 贴到
/// `pos`」。因此下展必须用 `TopLeft + 触发器底部 + GAP`，上翻必须用 `BottomLeft + 触发器顶部 - GAP`；
/// 不能把 `BottomLeft` 当成“菜单顶端”锚点，否则菜单会整体上移一个菜单高度并覆盖选择框。
/// `relative().top()` 只承载进场滑移（`(1-p)·offset`），不参与基准定位。`on_measure_menu`
/// 由 canvas 回写菜单实测高度给调用方的 `DropdownState`，供下一帧判断是否需要上翻。
///
/// **不负责挂载**：返回的 `AnyElement` 由调用方挂到合适的层（设置页→app 根；exe→模态层）。
#[allow(clippy::too_many_arguments)]
pub fn dropdown_overlay<V, F, FMenuH>(
    bounds: Bounds<Pixels>,
    items: Vec<AnyElement>,
    progress: f32,
    closing: bool,
    menu: MenuStyle,
    menu_h: Option<f32>,
    on_close: F,
    on_measure_menu: FMenuH,
    window: &mut Window,
    cx: &mut Context<V>,
) -> AnyElement
where
    V: 'static,
    F: Fn(&mut V, &mut Window, &mut Context<V>) + Clone + 'static,
    FMenuH: Fn(&mut V, f32, &mut Context<V>) + 'static,
{
    let theme = cx.theme();
    let border = theme.border;
    let p = progress.clamp(0.0, 1.0);
    let entity = cx.entity();

    let viewport_h = f32::from(window.viewport_size().height);
    let menu_w = f32::from(bounds.size.width);
    let anchor = dropdown_anchor(bounds, menu_h, menu.max_h, viewport_h);
    // 进场滑移：下展从上方收敛下滑（-offset→0），上翻从下方收敛上滑（+offset→0）；缝隙已烘进 anchor。
    let enter_sign = if anchor.open_up { 1.0 } else { -1.0 };
    let dy = (1.0 - p) * enter_sign * style::motion::offset::DROPDOWN;

    let menu_el = div()
        .w(px(menu_w))
        .bg(menu.bg)
        .rounded(px(style::radius::LG))
        .border_1()
        .border_color(border)
        .shadow_lg()
        .overflow_hidden()
        .child(
            v_flex()
                .id("dropdown-menu-scroll")
                .p(px(menu.inner_pad))
                .max_h(px(menu.max_h))
                .overflow_y_scroll()
                .children(items),
        )
        // 回写菜单实测高度给调用方 `DropdownState`，供上翻定位（下一帧生效）。
        .child(
            canvas(
                move |b, _, cx| {
                    let h = f32::from(b.size.height);
                    entity.update(cx, |v, cx| on_measure_menu(v, h, cx));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );

    let close_left = on_close.clone();
    div()
        .absolute()
        .inset_0()
        // 全屏捕获层：左/右键点空白处 → 关菜单。
        // **退场期（closing）放行**：菜单关闭是 120ms 动画，期间捕获层还全屏铺着。若仍拦截，
        // 「关下拉后立刻点别处」那一击会落在还没卸载的捕获层上被吞（触发 on_close 对已关菜单无害、
        // 但点击没到目标元素 → 得再点一次）。closing 时不挂 handler，让该击穿到下方目标。
        // 同 `modal_shell` 退场期放行的同源修法。
        .when(!closing, |d| {
            d.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _ev, window, cx| close_left(v, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, _ev, window, cx| on_close(v, window, cx)),
            )
        })
        .child(
            deferred(
                anchored()
                    .anchor(anchor.corner)
                    .position(anchor.position)
                    .snap_to_window_with_margin(px(DROPDOWN_MARGIN))
                    .child(
                        // 吞掉菜单本体 mouse_down，避免冒泡到捕获层立即关闭。
                        // relative + top 只做进场滑移，不扰动 anchored 的定位测量。
                        div()
                            .relative()
                            .on_mouse_down(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
                            .top(px(dy))
                            .opacity(p)
                            .child(menu_el),
                    ),
            )
            .with_priority(menu.priority),
        )
        .into_any_element()
}
