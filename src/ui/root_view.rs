use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::{
    ActiveTheme, Icon, IndexPath, InteractiveElementExt, Root, Theme, ThemeMode, WindowExt,
    button::{Button, ButtonVariants},
    description_list::{DescriptionItem, DescriptionList},
    h_flex,
    input::{Input, InputState},
    notification::Notification,
    scroll::ScrollableElement,
    select::SelectState,
    table::TableState,
    v_flex,
};

use crate::core::{
    config, github, local_probe,
    models::{InstallDir, TrackedTool},
    platform,
};
use crate::ui::btn::btn;
use crate::ui::src_chip::{SrcChipVariant, src_chip};
use crate::ui::style;
use crate::ui::tool_card::ToolCard;
use crate::ui::tool_table::{TableHost, ToolRow, ToolStatus, ToolTableDelegate};

// TODO(future): E-002 - 编辑表单其他两种形态（⋯ 子面板 / 整页钻取）
// 当前只实现居中模态对话框，其他形态需要更复杂的架构改动

// TODO(future): E-007 - 安装目录字段提示文案和文件夹图标按钮
// 目标："更新时解压到此目录..."，浏览按钮有文件夹图标

// TODO(future): E-008 - 目标程序字段提示文案
// 目标："用于读取本地版本；选错可随时改"

// TODO(toast): E-027 - 反馈形式改为底部中间 toast
// 当前用 window.push_notification，目标是自定义底部 toast

// TODO(scan): E-026 - 新增工具已做零副作用 exe 扫描；首次探测仍需用户保存后显式触发

/// toast 语义类型——决定左侧图标与语义色（底色统一 primary，对齐 my.html `.toast`）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

impl ToastKind {
    /// 左侧语义图标（已在 `assets::ICONS` 注册）。
    fn icon(self) -> &'static str {
        match self {
            ToastKind::Info => "icons/info.svg",
            ToastKind::Success => "icons/check.svg",
            ToastKind::Error => "icons/alert-circle.svg",
        }
    }
}

/// 底部居中 toast 消息（自绘，取代 gpui-component 右上角 notification；E-027）。
#[derive(Clone)]
pub struct ToastMsg {
    pub text: SharedString,
    pub kind: ToastKind,
    /// 推送序号——与 `AppView.toast_seq` 对照，定时器到期时据此判断是否已被后续推送顶替。
    pub seq: usize,
}

/// toast 在屏停留时长（my.html 未规定；取与 gpui-component notification 默认量级一致的 2.5s）。
const TOAST_DWELL: Duration = Duration::from_millis(2500);
/// 窗口尺寸落盘防抖时长：resize 停手 500ms 后才真正写一次盘（拖动期每帧都回调）。
const WINDOW_SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// 自绘标题栏高度。所有“避开标题栏命中区”的模态遮罩都必须引用同一高度，避免视觉和 hitbox 脱节。
const TITLE_BAR_H: f32 = 34.;

/// 编辑模态进出场动画的逐帧驱动状态（仿 `tool_table::GripAnim` 范式）。
///
/// **为什么不用 `with_animation`**：gpui 0.2.2 的 `with_animation` 靠「改 ElementId 触发重播」，
/// 而进场不需要（模态条件挂载，新挂载的 `AnimationState` 天然从 0 起），唯独**出场反向播**在
/// 该模型下只能靠自增 seq 改 id 来强制重播。但改 id ⟹ 整个子树 `GlobalElementId` 变 ⟹ 子树里
/// `overflow_y_scrollbar` 的滚动状态（按 `use_keyed_state(GlobalElementId)` 存）丢失被重置回顶
/// ⟹ 关闭首帧「闪一下跳回顶部再播淡出」。这是双向可中断动画硬塞进单向 id 模型的必然代价。
///
/// 改用**视图持有 progress、逐帧闭式插值**（与 col-width grip pill 同范式）：元素树结构全程稳定、
/// 无 `AnimationElement` 这层污染子树 id，滚动状态自然不丢；进场/出场/中途反向统一为「改 target」，
/// 不再靠 id hack，也不再需要 seq 或卸载定时器（progress 落到 0 即真正卸载）。
///
/// 从完全关闭打开时额外保留一个不可见预热帧：Input / 图标 / 滚动壳等子组件会先完成一次布局、
/// prepaint 与文本 shaping，下一帧再启动可见入场。这样进场首帧就是稳定布局，不暴露组件首帧跳变。
///
/// 当前激活的居中模态。`None` = 无模态。
///
/// 「编辑/添加工具」与「添加/编辑目录」共用同一套 `ModalAnim` + `modal_fill` 动画机和
/// `modal_shell` 外壳，本枚举只表达**当前渲染哪一个模态的内容**。两者各自的下标语义
/// （被编辑工具 / 被编辑目录）分别存在 `edit_tool_idx` / `dir_edit_idx`，不塞进枚举 payload，
/// 避免 match 处处解包。单一状态机天然互斥：同一时刻只渲染一个模态。
#[derive(Clone, Copy, PartialEq)]
enum ActiveModal {
    /// 无模态。
    None,
    /// 编辑/添加工具（下标见 `edit_tool_idx`）。
    EditTool,
    /// 添加/编辑目录（下标见 `dir_edit_idx`）。
    DirForm,
}

/// `progress`：0 = 完全关闭（不可见），1 = 完全打开。渲染据它算 top（进场）/ opacity（退场）/ scrim。
#[derive(Clone, Copy)]
struct ModalAnim {
    progress: f32,
    /// 本段过渡的起点进度。`retarget` 改向时快照当前 `progress` 写入，使中途反向从眼下位置续接。
    from: f32,
    target: f32,
    /// 本段过渡的起始时刻。`retarget` 改向时重置为此刻。
    start: Instant,
    /// 从完全关闭状态打开时，先把完整子树以 progress=0 渲染一帧，下一帧再真正计时进场。
    enter_warmup_pending: bool,
}

impl ModalAnim {
    /// 进场时长 + 曲线（target=1）：减速滑入，承载整卡刚体上移就位。
    const ENTER_DURATION: Duration = style::motion::dur::MODAL_ENTER;
    /// 退场时长 + 曲线（target=0）：保持原 440ms 减速曲线，不动。
    const EXIT_DURATION: Duration = style::motion::dur::MODAL_FADE;

    /// 空闲初值：完全关闭、无过渡在跑。
    fn idle() -> Self {
        Self {
            progress: 0.,
            from: 0.,
            target: 0.,
            start: Instant::now(),
            enter_warmup_pending: false,
        }
    }

    /// 改向：快照当前显示进度为新起点、设新目标、以此刻为过渡起点。目标未变则不打断。
    fn retarget(&mut self, target: f32) {
        if self.target == target {
            return;
        }
        self.from = self.progress;
        self.target = target;
        self.enter_warmup_pending = target > self.from && self.progress <= 0.001;
        self.start = Instant::now();
    }

    /// 是否还需要继续推进（progress 没追上 target）。
    fn active(&self) -> bool {
        self.enter_warmup_pending || (self.progress - self.target).abs() > 0.001
    }

    /// 按已逝时间闭式插值：`from → target`，与帧率无关。
    ///
    /// **进退场分流**：
    /// - 从 0 打开时先预热一帧，避免可见入场期间暴露子组件首帧布局 / 文本 shaping 的细小跳变。
    /// - 进场 (target=1) 用 `ENTER_DURATION` + M3 Emphasized `ease_emphasized_value` 慢起步曲线。
    ///   进场已不做整卡 opacity 淡入（见 `modal_visual`：gpui 逐图元相乘的 opacity 会让内部不同
    ///   底色块分层浮现），缓动只作用在整卡上滑位移上 —— 慢起步让卡从下方从容滑入、末段平稳就位。
    /// - 退场 (target=0) 保持 `EXIT_DURATION`(440ms) + `ease_primary`，原观感不动。
    fn step(&mut self) -> f32 {
        if self.enter_warmup_pending {
            self.enter_warmup_pending = false;
            self.from = self.progress;
            self.start = Instant::now();
            return self.progress;
        }
        if !self.active() {
            return self.target;
        }
        let enter = self.target > self.from;
        let dur = if enter {
            Self::ENTER_DURATION
        } else {
            Self::EXIT_DURATION
        };
        let t = (self.start.elapsed().as_secs_f32() / dur.as_secs_f32()).min(1.0);
        let e = if enter {
            style::motion::ease_emphasized_value(t)
        } else {
            style::motion::ease_primary_value(t)
        };
        self.from + (self.target - self.from) * e
    }
}

#[derive(Clone, Copy, Debug)]
struct ModalVisual {
    /// 整卡 opacity（相对暗遮罩淡入；负责「面板整体浮入」的淡入质感）。
    card_opacity: f32,
    /// 整卡纵向位移（进场从下方 `MODAL_ENTER` 上滑就位，退场轻微下沉）。
    card_dy: f32,
    /// 暗遮罩压暗强度。
    scrim_alpha: f32,
    /// **色块上色进度** 0..1：0=模态内所有高对比色块（黑 pill / 灰块 / 语义 chip）底色全部融入卡
    /// 背景色、彼此零色差；1=各自恢复本色。供 `card_fill_color` 把任意目标色 `lerp_rgb` 向卡背景色融。
    card_fill: f32,
}

/// 把模态内高对比色块的目标色 `target` 按上色进度 `fill` 做 **alpha 淡入**（而非向卡背景色 lerp）：
/// `fill=0` → 全透明（该块不画第二层、卡白底单层透出 → 与周围卡面**逐像素相等**、零分层）；
/// `fill=1` → 原样 `target`。`card_bg` 形参留作签名兼容/可读性，alpha 方案下不再参与计算。
///
/// **为何不用「向 `card_bg` 融色」**：lerp 出来的是**不透明**色，叠在同样不透明的卡白底之上、二者
/// 又都被整卡 `opacity(p)` 各自乘一遍（gpui 逐 quad 独立混合，见 window.rs `paint_quad`）→ 块区域
/// 有效不透明度 `1-(1-p)²=2p-p² > p`，比周围卡面更实 → 淡入时浮出更亮的矩形（实测「没改善」的真凶，
/// 与 gamma 无关）。alpha 淡入令块在 `fill=0` 处**不贡献任何像素**，从根上消除这块二次作画矩形。
fn card_fill_color(target: Hsla, _card_bg: Hsla, fill: f32) -> Hsla {
    target.opacity(fill.clamp(0.0, 1.0))
}

fn modal_visual(progress: f32, closing: bool) -> ModalVisual {
    let p = progress.clamp(0.0, 1.0);
    if closing {
        // 关闭：整卡淡出 + 轻微下沉；色块同步融回卡背景色（避免黑实底 pill 比卡晚退、留残影）。
        // 背景压暗**瞬间变亮**（scrim=0）：关闭是用户主动行为，压暗慢淡出只有延迟感、无信息量；
        // 卡在亮背景上退场（macOS/iOS 做法）更干脆。
        ModalVisual {
            card_opacity: (p / 0.8).min(1.0),
            card_dy: (1.0 - p) * 8.0,
            scrim_alpha: 0.0,
            card_fill: (p / 0.8).clamp(0.0, 1.0),
        }
    } else {
        // 打开：**明显淡入 + 上滑，且色块不分层**——靠两个正交旋钮并存达成。
        //
        // 先懂 gpui 0.2.2 的硬约束：它没有「离屏分组合成」，`.opacity(a)` 是把 element_opacity 沿树
        // 逐层相乘、每块背景 quad / 每段文字 / 每个 SVG 各自乘 a 再分别叠加（见 window.rs
        // `with_element_opacity` / `paint_quad`）。故**单**用一个整卡 opacity 做淡入时，深色 pill / 灰块 /
        // 白面板各自相对其背景在 sRGB gamma 空间以不同进度达到最终对比 → 肉眼读成「各色块分层浮现」
        // （与退场黑 pill 同根因，见记忆 `gamma-alpha-fade-lag.md`）。「淡入足」与「不分层」用单一
        // opacity 数学上互斥，调数值/曲线/时长都治不了——这是前几轮反复失败的真正原因。
        //
        // 解法是加**第二个旋钮**让二者解耦（即 commit 7aa87ba 退场 `pill_fade` 的进场推广）：
        // - `card_opacity` 0→1 全程淡入：负责「面板整体浮入」的淡入质感（你要的那种淡入）。
        // - `card_fill` 0→1 上色：把所有高对比色块（黑 pill / 灰盒 / 语义 chip）的底色/描边/字色按
        //   **alpha 淡入**显形（见 `card_fill_color`）。fill=0 时各色块**全透明、根本不画**，那块区域
        //   就是卡白底本身、与周围卡面逐像素相等 → 构造上不可能分层；fill→1 各块才显本色。
        // 两旋钮各管一件事、互不打架 → 明显淡入 + 零分层兼得。
        //
        // **为何不能「向卡背景色 lerp」**（前一版的坑，实测「没改善」）：lerp 出的是**不透明**色，叠在
        // 同样不透明的卡白底上、二者各被整卡 `opacity(p)` 乘一遍 → 灰盒区域有效不透明度 `2p-p² > p`、
        // 比卡面更实而浮出矩形，且与 fill 取值无关、调曲线治不了。alpha 方案让色块作为卡的**子元素**，
        // 实际不透明度 = 卡 `opacity(p)` × 块 `fill`，块永不会比卡面更实。
        //
        // **fill 必须「门控延后」、不能与 opacity 锁步**——这是前几轮反复「没改善」的关键。
        // gpui 无分组合成下，「卡片淡入」+「灰盒最终是灰的」两个目标，在**调色层面无解**：只要灰盒终态
        // 是灰、整卡又在暗遮罩上做 opacity 淡入，灰盒在淡入过程中就**必然**从白逐渐偏向灰，任何连续 fill
        // 曲线（p、p³…）都只是挪动这个偏离的时刻、消不掉它。锁步 `fill=p` 时 p=0.5 灰盒已半灰、全程可辨；
        // 锁步 `p³` 时 p=0.5 仍有 0.13 的灰在悄悄爬 → 都看着「白卡上浮着灰方块」。
        // 唯一的结构解是**前段把 fill 真正钉在 0**（灰盒全透明、根本不画 → 与卡面逐像素相等、绝无偏离），
        // 只在 `p>=FILL_GATE`（临近就位）后用 smoothstep 平滑拉到 1：观感是「纯白卡淡入上滑 → 落定时灰盒
        // 静静显出」。注意是**硬 0**而非「很小的值」，中段才不会有灰悄悄爬升（这是与 p³ 的本质差别）。
        //
        // 预热帧（progress 恰为 0）仍须隐身：p≈0 时 opacity 归零，让那一帧（子组件首次布局 / 文本
        // shaping）不可见；第一真实帧 p>0 起整卡从透明浮现（此刻 fill=0、色块全透明、只见纯白卡面）。
        const FILL_GATE: f32 = 0.7;
        let fill = if p <= FILL_GATE {
            0.0
        } else {
            // smoothstep(FILL_GATE→1)：门后平滑起步、就位处导数归零，无突现感。
            let t = (p - FILL_GATE) / (1.0 - FILL_GATE);
            t * t * (3.0 - 2.0 * t)
        };
        ModalVisual {
            card_opacity: p,
            card_dy: (1.0 - p) * style::motion::offset::MODAL_ENTER,
            scrim_alpha: ((p - 0.1) / 0.9).clamp(0.0, 1.0),
            card_fill: fill,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ModalAnim, modal_visual};

    #[test]
    fn modal_enter_uses_invisible_warmup_frame() {
        let mut anim = ModalAnim::idle();

        anim.retarget(1.0);

        assert!(anim.enter_warmup_pending);
        assert_eq!(anim.step(), 0.0);
        assert!(!anim.enter_warmup_pending);
        assert!(anim.active());
    }

    #[test]
    fn modal_reopen_mid_transition_skips_warmup() {
        let mut anim = ModalAnim::idle();
        anim.progress = 0.4;
        anim.from = 1.0;
        anim.target = 0.0;

        anim.retarget(1.0);

        assert!(!anim.enter_warmup_pending);
        assert!(anim.active());
    }

    #[test]
    fn modal_open_fades_in_with_synced_fill() {
        // 进场 = 明显淡入 + 上滑 + 色块 alpha **门控延后**显形：
        // - card_opacity 全程 0→1 淡入（承载「面板整体浮入」）；
        // - card_fill 在 p<=FILL_GATE(0.7) 期间**硬钉 0**（色块全透明、根本不画 → 与卡面逐像素相等、
        //   绝无灰盒偏离），仅 p>0.7 后 smoothstep 平滑拉到 1。这是消除「白卡上浮着灰方块」的结构解，
        //   不是连续曲线（p、p³ 都会让中段有灰悄悄爬升 → 实测没改善）。
        let warmup = modal_visual(0.0, false);
        let early = modal_visual(0.2, false);
        let mid = modal_visual(0.5, false);
        let gate = modal_visual(0.7, false);
        let late = modal_visual(0.85, false);
        let done = modal_visual(1.0, false);

        // opacity 全程淡入：p=0 透明、单调递增、p=1 满。
        assert_eq!(warmup.card_opacity, 0.0, "起点透明（兼作预热帧隐身）");
        assert!(early.card_opacity < mid.card_opacity, "opacity 随进度递增（淡入）");
        assert!((done.card_opacity - 1.0).abs() < 1e-6, "就位时整卡不透明");
        // 门控前 fill 必须**硬 0**：色块全透明、不画第二层 → 灰盒在前大半程绝不显灰（结构解的核心）。
        assert_eq!(warmup.card_fill, 0.0, "起点色块全透明");
        assert_eq!(early.card_fill, 0.0, "门控前(p=0.2)色块硬钉 0、不画");
        assert_eq!(mid.card_fill, 0.0, "门控前(p=0.5)色块仍硬钉 0——与卡面逐像素相等");
        assert_eq!(gate.card_fill, 0.0, "恰在门控点(p=0.7)仍为 0");
        // 门控后才显形并单调拉到本色。
        assert!(late.card_fill > 0.0, "过门控后(p=0.85)色块开始显形");
        assert!(late.card_fill < 1.0, "过门控后但未就位时尚未满色");
        assert!((done.card_fill - 1.0).abs() < 1e-6, "就位时色块恢复本色");
        // fill 在前段与 opacity **解耦**（不再锁步）：这正是修复点——锁步必然让灰盒中段浮现。
        assert!(mid.card_fill < mid.card_opacity, "中段 fill 远低于 opacity（门控延后）");
        // 位移仍随进度收敛：越靠后越接近就位（dy→0）。
        assert!(early.card_dy > mid.card_dy);
        assert!(mid.card_dy > done.card_dy);
    }
}

/// 更新源的类型选项（添加表单的下拉值）。
const SOURCE_KINDS: [&str; 5] = ["GitHub", "GitLab", "Gitee", "Website", "Manual"];

/// 设置页「时区」可选项：(UTC 偏移分钟, 区域描述)，对齐 my.html 的时区列表。
/// 下拉项首位另加「跟随系统」（偏移随系统探测、存为 None）。
const TIMEZONES: &[(i32, &str)] = &[
    (-720, "贝克岛 / 豪兰岛"),
    (-660, "美属萨摩亚 / 纽埃"),
    (-600, "夏威夷"),
    (-570, "马克萨斯群岛"),
    (-540, "阿拉斯加"),
    (-480, "美西（太平洋时间）"),
    (-420, "美国山区时间"),
    (-360, "美国中部 / 墨西哥城"),
    (-300, "美东（纽约 / 多伦多）"),
    (-240, "大西洋时间 / 智利"),
    (-210, "纽芬兰"),
    (-180, "巴西 / 阿根廷"),
    (-120, "南乔治亚岛"),
    (-60, "亚速尔群岛 / 佛得角"),
    (0, "UTC / 英国 / 葡萄牙"),
    (60, "中欧（德国 / 法国）"),
    (120, "东欧 / 南非 / 埃及"),
    (180, "莫斯科 / 沙特 / 土耳其"),
    (210, "伊朗"),
    (240, "阿联酋 / 阿塞拜疆"),
    (270, "阿富汗"),
    (300, "巴基斯坦 / 乌兹别克"),
    (330, "印度 / 斯里兰卡"),
    (345, "尼泊尔"),
    (360, "孟加拉 / 哈萨克"),
    (390, "缅甸 / 科科斯群岛"),
    (420, "泰国 / 越南 / 印尼西部"),
    (480, "中国 / 香港 / 新加坡"),
    (525, "澳大利亚 Eucla"),
    (540, "日本 / 韩国"),
    (570, "澳大利亚中部"),
    (600, "澳大利亚东部 / 关岛"),
    (630, "豪勋爵岛"),
    (660, "所罗门群岛 / 新喀里多尼亚"),
    (720, "新西兰 / 斐济"),
    (765, "查塔姆群岛"),
    (780, "汤加 / 萨摩亚"),
    (840, "基里巴斯线岛"),
];

/// 「跟随系统」下拉项的显示文案（带探测到的系统偏移），如 `跟随系统（UTC+08:00）`。
fn follow_system_label() -> String {
    format!(
        "跟随系统（{}）",
        crate::core::timefmt::offset_label(platform::system_utc_offset_minutes())
    )
}

/// 构造时区下拉的全部显示项（首位「跟随系统」，其余 `UTC±HH:MM 区域`）。
fn timezone_items() -> Vec<SharedString> {
    let mut items = vec![SharedString::from(follow_system_label())];
    for (off, region) in TIMEZONES {
        items.push(SharedString::from(format!(
            "{} {region}",
            crate::core::timefmt::offset_label(*off)
        )));
    }
    items
}

/// 应用的页面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Tools,
    Library,
    Settings,
    About,
}

enum AssetPreview {
    Good(String),
    Neutral(String),
    Bad(String),
}

impl Page {
    /// 在左侧导航里的从上到下序号（用于算高亮 pill 的 y 坐标）。
    fn nav_slot(self) -> usize {
        match self {
            Page::Tools => 0,
            Page::Library => 1,
            Page::Settings => 2,
            Page::About => 3,
        }
    }
}

/// 导航项固定高度 + 项间距，二者之和即「相邻两项的中心间距」，
/// 高亮 pill 的 y 坐标 = 页序号 × `NAV_STRIDE`，无需手量行高。
/// 数值真相源在 `style::dims`（避免与之平行定义而漂移）。
const NAV_STRIDE: f32 = style::dims::NAV_ITEM_H + style::dims::NAV_GAP;

pub struct AppView {
    config: crate::core::models::AppConfig,
    /// 配置文件路径（exe 同目录，入口算一次）。
    config_path: PathBuf,
    current_page: Page,
    /// 高亮 pill 滑动的「起点页」：切页时记下旧页，pill 从这里动画到 `current_page`。
    nav_anim_from: Page,
    /// 切页计数：作为动画元素的 id 一部分，每次切页 +1 → 动画从头重播。
    nav_anim_seq: usize,
    table: Entity<TableState<ToolTableDelegate>>,
    /// 表格渲染宿主。它把自绘表格包装成独立 view，供 `.cached()` 隔离弹卡动画重渲染。
    table_host: Entity<TableHost>,
    // 「编辑工具」/「目录表单」共用的居中模态对话框
    /// 当前激活的居中模态（None=无 / EditTool=编辑工具 / DirForm=目录表单）。
    active_modal: ActiveModal,
    /// 当前编辑的工具索引（None = 添加新工具，Some(idx) = 编辑已有工具）
    edit_tool_idx: Option<usize>,
    /// 当前编辑的目录库索引（None = 添加新目录，Some(idx) = 编辑已有目录）。
    dir_edit_idx: Option<usize>,
    /// 编辑模态进出场动画的逐帧驱动状态（progress 0=关闭 1=打开）。取代旧的
    /// `edit_modal_seq` 与 `edit_modal_closing` 的 `with_animation` 方案——见 `ModalAnim` 文档。
    /// 关闭时 retarget(0)，progress 落回 0 即在渲染中触发真正卸载（不再用 seq 改 id，故子树滚动状态全程稳定不丢）。
    modal_anim: ModalAnim,
    edit_name_input: Entity<InputState>,
    edit_dir_input: Entity<InputState>,
    edit_repo_input: Entity<InputState>,
    edit_pattern_input: Entity<InputState>,
    /// 编辑表单的源类型下拉
    edit_source_kind_select: Entity<SelectState<Vec<SharedString>>>,
    /// 目标程序下拉是否展开（多 exe 时）
    edit_exe_expanded: bool,
    /// exe 下拉 chevron 旋转动画序号：每次 toggle +1，作为 `with_animation` id 触发重播（E-010）。
    edit_exe_seq: usize,
    /// 高级折叠区（资源匹配）是否展开
    edit_adv_expanded: bool,
    /// 高级区 chevron 旋转动画序号：每次 toggle +1，作为 `with_animation` id 触发重播（E-020）。
    edit_adv_seq: usize,
    /// 当前选中的目标程序文件名（用于多 exe 下拉选择）
    edit_entry_selected: Option<String>,
    /// 待处理的编辑行索引（用于从 ToolTableDelegate 传递编辑事件）
    pub(crate) pending_edit_idx: Option<usize>,
    // 设置页
    mirror_input: Entity<InputState>,
    /// 设置页「默认安装目录」自绘下拉的暂存选中目录名（None=未选/无目录）。
    /// 与现有「点选暂存、保存按钮落盘」模型一致：点选项只改它，`save_settings` 时才写回 config。
    default_dir_selected: Option<String>,
    /// 「默认安装目录」自绘下拉是否展开。
    default_dir_open: bool,
    /// 「默认安装目录」下拉 chevron 旋转动画序号：每次 toggle +1，作为 `with_animation` id 触发重播。
    default_dir_seq: usize,
    /// 设置页「时区」自绘下拉的暂存选中索引（0=跟随系统，1.. 对应 `TIMEZONES[idx-1]`）。
    timezone_sel_idx: usize,
    /// 「时区」自绘下拉是否展开。
    timezone_open: bool,
    /// 「时区」下拉 chevron 旋转动画序号：每次 toggle +1，作为 `with_animation` id 触发重播。
    timezone_seq: usize,
    // 库页面「新增目录」弹窗里的表单输入框
    lib_name_input: Entity<InputState>,
    lib_path_input: Entity<InputState>,
    lib_desc_input: Entity<InputState>,
    /// 底部居中 toast（app 级反馈，取代 push_notification；E-027）。None=无。
    toast: Option<ToastMsg>,
    /// toast 进场动画序号：每次推送 +1，作为 `with_animation` id 触发重播。
    toast_seq: usize,
    /// 居中模态进出场动画的「色块上色进度」（0=所有高对比色块融入卡背景色、不分层；1=各自本色）。
    /// 每帧由 `render_active_modal` 据 `modal_visual().card_fill` 写入，供模态内各色块渲染读取，
    /// 实现「整卡 opacity 淡入 + 色块同步融色」二者并存而不分层（见 `modal_visual` 注释）。
    /// 瞬态渲染态，故不参与持久化；非模态期间值无意义（默认 1.0=本色）。
    modal_fill: f32,
    /// 窗口尺寸落盘的防抖世代号：每次 resize 回调 +1，延时 task 到点比对，仅最后一次真正写盘。
    win_save_gen: u64,
}

impl AppView {
    /// 构造主视图。`config`/`config_path` 由入口（`main`）算好传入——窗口尺寸要在开窗时
    /// 就用上 `config.window_size`，故配置加载提前到了 `main`，这里不再自行 `config::load`。
    pub fn new(
        mut config: crate::core::models::AppConfig,
        config_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        log::info!("从配置加载了 {} 个工具", config.tools.len());

        // 启动时只做零副作用候选刷新：目录多 exe 时不自动选择、不执行任何目标程序。
        for tool in &mut config.tools {
            if tool.exes.is_empty() && tool.install_dir.exists() {
                local_probe::refresh_candidates(tool);
            }
        }

        // 首次缺失则探测平台并写回（Q6：首次缺失才探测）。
        if config.platform.is_none() {
            let profile = platform::detect();
            log::info!("首次运行，已探测平台：{profile:?}");
            config.platform = Some(profile);
            if let Err(e) = config::save(&config, &config_path) {
                log::error!("写入平台信息失败: {e:#}");
            }
        }

        // 应用持久化的主题偏好（None 跟随系统默认；light/dark 两套配色已在 main 启动时填好）。
        match config.theme.as_deref() {
            Some("light") => {
                Theme::change(ThemeMode::Light, Some(window), cx);
                log::info!("应用持久化主题：light");
            }
            Some("dark") => {
                Theme::change(ThemeMode::Dark, Some(window), cx);
                log::info!("应用持久化主题：dark");
            }
            _ => {}
        }

        let mut delegate = ToolTableDelegate::new(config_path.clone());
        for tool in &config.tools {
            delegate.rows.push(ToolRow::new(tool.clone()));
        }
        let table = cx.new(|cx| TableState::new(delegate, window, cx));

        // 为每行建一张有状态的 ⋯ 高级卡。卡需 `WeakEntity<TableState>` 回流触发更新，
        // 而表在 delegate 之后才建，故在此（表建好后）按行同序回填 `cards`。
        let weak = table.downgrade();
        table.update(cx, |t, cx| {
            for ix in 0..t.delegate().rows.len() {
                let tool = t.delegate().rows[ix].tool.clone();
                let card = cx.new(|_| ToolCard::new(weak.clone(), ix, tool));
                t.delegate_mut().cards.push(card);
            }
        });
        let table_host = cx.new(|_| TableHost::new(table.clone()));

        // 默认安装目录自绘下拉的初始选中目录名：按 config.default_install_dir 反查目录库名。
        let default_dir_selected = config
            .install_dirs
            .iter()
            .find(|d| d.path == config.default_install_dir)
            .map(|d| d.name.clone());

        // 时区自绘下拉的初始选中索引：config.timezone == None → 0（跟随系统）；
        // 否则按偏移在 TIMEZONES 中定位（+1 让位给首项「跟随系统」），找不到回退 0。
        let timezone_sel_idx = match config.timezone {
            None => 0,
            Some(off) => TIMEZONES
                .iter()
                .position(|(o, _)| *o == off)
                .map(|i| i + 1)
                .unwrap_or(0),
        };

        let mirror_input = cx.new(|cx| {
            let s = InputState::new(window, cx).placeholder("留空表示直接从 GitHub 下载");
            if let Some(mirror) = &config.mirror_prefix
                && !mirror.is_empty()
            {
                return s.default_value(mirror.clone());
            }
            s
        });

        let lib_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("名称，如 开发工具"));
        let lib_path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("路径，如 D:\\dev\\bin"));
        let lib_desc_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("描述（可选），如 命令行工具"));

        // 编辑表单的输入框
        let edit_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("工具名称"));
        let edit_dir_input = cx.new(|cx| InputState::new(window, cx).placeholder("安装目录"));
        let edit_repo_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("如 https://github.com/owner/repo"));
        let edit_pattern_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("留空自动匹配，或填写子串/正则"));

        // 源类型下拉，默认 GitHub。
        let kind_names: Vec<SharedString> = SOURCE_KINDS
            .iter()
            .map(|s| SharedString::from(*s))
            .collect();
        let edit_source_kind_select =
            cx.new(|cx| SelectState::new(kind_names.clone(), Some(IndexPath::new(0)), window, cx));

        // 监听窗口缩放：仅在「窗口化」状态记尺寸（最大化/全屏跳过，保留上次窗口化尺寸），
        // 变化时走防抖落盘——resize 拖动每帧都回调，绝不能每帧 config::save。
        cx.observe_window_bounds(window, |this, window, cx| {
            if let WindowBounds::Windowed(b) = window.window_bounds() {
                let next = (f32::from(b.size.width), f32::from(b.size.height));
                if this.config.window_size != Some(next) {
                    this.config.window_size = Some(next);
                    this.schedule_window_size_save(cx);
                }
            }
        })
        .detach();

        Self {
            config,
            config_path,
            current_page: Page::Tools,
            nav_anim_from: Page::Tools,
            nav_anim_seq: 0,
            table,
            table_host,
            active_modal: ActiveModal::None,
            modal_anim: ModalAnim::idle(),
            edit_tool_idx: None,
            dir_edit_idx: None,
            edit_name_input,
            edit_dir_input,
            edit_repo_input,
            edit_pattern_input,
            edit_source_kind_select,
            edit_exe_expanded: false,
            edit_adv_expanded: false,
            edit_exe_seq: 0,
            edit_adv_seq: 0,
            edit_entry_selected: None,
            pending_edit_idx: None,
            mirror_input,
            default_dir_selected,
            default_dir_open: false,
            default_dir_seq: 0,
            timezone_sel_idx,
            timezone_open: false,
            timezone_seq: 0,
            lib_name_input,
            lib_path_input,
            lib_desc_input,
            toast: None,
            toast_seq: 0,
            modal_fill: 1.0,
            win_save_gen: 0,
        }
    }

    /// 防抖落盘窗口尺寸：每次 resize 回调 +1 世代号并起一个延时 task，到点比对——
    /// 期间又有 resize（世代号被顶替）则本次作废，停手 `WINDOW_SAVE_DEBOUNCE` 后才真正写一次盘。
    /// 与主题/时区等共用 `config::save`，无新依赖；窗口尺寸纯 UI 状态，不进 e2e/检查路径。
    fn schedule_window_size_save(&mut self, cx: &mut Context<Self>) {
        self.win_save_gen = self.win_save_gen.wrapping_add(1);
        let my_gen = self.win_save_gen;
        cx.spawn(async move |this, cx| {
            smol::Timer::after(WINDOW_SAVE_DEBOUNCE).await;
            let _ = this.update(cx, |app, _| {
                if app.win_save_gen != my_gen {
                    return; // 期间又 resize 了，留给最后一次保存。
                }
                if let Err(e) = config::save(&app.config, &app.config_path) {
                    log::error!("保存窗口尺寸失败: {e:#}");
                }
            });
        })
        .detach();
    }

    /// 推送一条底部居中 toast（取代 `push_notification`；E-027）。
    ///
    /// `kind` 决定左侧语义小图标（底色统一 primary，对齐 my.html `.toast`）。每次推送 `toast_seq +1`
    /// 触发进场动画重播，并 `cx.spawn` 起一个 `TOAST_DWELL` 定时器：到期后若仍是同一条（seq 未被
    /// 后续推送顶替）则清空。多条快速推送时，只有最后一条的定时器会真正清空（前者 seq 已过期）。
    pub fn push_toast(
        &mut self,
        text: impl Into<SharedString>,
        kind: ToastKind,
        cx: &mut Context<Self>,
    ) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let my_seq = self.toast_seq;
        self.toast = Some(ToastMsg {
            text: text.into(),
            kind,
            seq: my_seq,
        });
        cx.notify();
        // 自动消失：TOAST_DWELL 后若仍是这条（未被新 toast 顶替）则清空。
        cx.spawn(async move |this, cx| {
            smol::Timer::after(TOAST_DWELL).await;
            let _ = this.update(cx, |this, cx| {
                if this.toast.as_ref().map(|t| t.seq) == Some(my_seq) {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 目录库的名称列表（下拉项）。
    fn dir_names(&self) -> Vec<SharedString> {
        self.config
            .install_dirs
            .iter()
            .map(|d| SharedString::from(d.name.clone()))
            .collect()
    }

    /// 库变更（增/删/改）后，把默认目录下拉的暂存选中项与最新目录库对齐：
    /// 自绘下拉的选项每帧从 `config.install_dirs` 实时渲染，故这里只需把暂存选中名
    /// 重新按已保存的 `config.default_install_dir` 反查回填——目录被删/改名后自动归位，
    /// 引用落空则清空。
    fn refresh_dir_selects(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.default_dir_selected = self
            .config
            .install_dirs
            .iter()
            .find(|d| d.path == self.config.default_install_dir)
            .map(|d| d.name.clone());
        cx.notify();
    }

    /// 在目录库里按名称查实际路径。
    fn dir_path_by_name(&self, name: &str) -> Option<PathBuf> {
        self.config
            .install_dirs
            .iter()
            .find(|d| d.name == name)
            .map(|d| d.path.clone())
    }

    /// 打开「添加 / 编辑目录」模态表单。`idx` = None 为添加（空白表单），Some(i) 为编辑
    /// （预填第 i 个目录的名称/路径/描述）。走与编辑工具一致的自绘模态外壳 `modal_shell`，
    /// 共用同一套 `ModalAnim`，进出场动画统一。
    fn open_dir_form(&mut self, idx: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.dir_edit_idx = idx;
        self.active_modal = ActiveModal::DirForm;
        // 进场：目标进度设为 1（中途反向打开会从眼下 progress 平滑续接，见 ModalAnim）。
        self.modal_anim.retarget(1.0);

        match idx {
            Some(i) => {
                // 编辑：预填该目录的字段。
                if let Some(d) = self.config.install_dirs.get(i) {
                    let name = d.name.clone();
                    let path = d.path.to_string_lossy().to_string();
                    let description = d.description.clone();
                    self.lib_name_input
                        .update(cx, |s, cx| s.set_value(name, window, cx));
                    self.lib_path_input
                        .update(cx, |s, cx| s.set_value(path, window, cx));
                    self.lib_desc_input
                        .update(cx, |s, cx| s.set_value(description, window, cx));
                }
            }
            None => {
                // 添加：清空呈现空白表单。
                self.clear_library_inputs(window, cx);
            }
        }
        cx.notify();
    }

    /// 提交目录表单（添加或就地编辑）：读三输入 → 校验非空（空则不提交、保持打开）→
    /// 按 `dir_edit_idx` 决定 push 新条目还是就地更新 → 默认目录跟随（编辑改了 path 且旧 path
    /// 正是默认目录时一并更新）→ 保存配置 → 刷新下拉 → 关闭模态 → 成功 toast。
    fn commit_dir_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.lib_name_input.read(cx).value().trim().to_string();
        let path = self.lib_path_input.read(cx).value().trim().to_string();
        let description = self.lib_desc_input.read(cx).value().trim().to_string();
        // 必填校验：名称/路径任一为空则不提交，保持模态打开（用户继续填）。
        if name.is_empty() || path.is_empty() {
            return;
        }
        let new_path = PathBuf::from(&path);

        match self.dir_edit_idx {
            Some(i) if i < self.config.install_dirs.len() => {
                // 就地编辑：若旧 path 正是当前默认目录，改后让默认目录跟随到新 path，
                // 避免默认目录引用落空（refresh_dir_selects 按 path 匹配选中项）。
                let old_path = self.config.install_dirs[i].path.clone();
                if self.config.default_install_dir == old_path {
                    self.config.default_install_dir = new_path.clone();
                }
                let d = &mut self.config.install_dirs[i];
                d.name = name.clone();
                d.path = new_path;
                d.description = description;
            }
            _ => {
                // 添加。
                self.config.install_dirs.push(InstallDir {
                    name: name.clone(),
                    path: new_path,
                    description,
                });
            }
        }

        if let Err(e) = config::save(&self.config, &self.config_path) {
            log::error!("保存配置失败: {e:#}");
            self.push_toast(format!("保存失败: {e}"), ToastKind::Error, cx);
            return;
        }
        self.refresh_dir_selects(window, cx);
        self.request_close_edit_modal(cx);
        self.push_toast(format!("已保存：{name}"), ToastKind::Success, cx);
    }

    /// 清空「新增目录」弹窗的三个输入框。
    fn clear_library_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lib_name_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.lib_path_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.lib_desc_input
            .update(cx, |s, cx| s.set_value("", window, cx));
    }

    /// 「库」页面：删除第 `ix` 条命名目录。
    fn remove_library_dir(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.config.install_dirs.len() {
            return;
        }
        self.config.install_dirs.remove(ix);
        if let Err(e) = config::save(&self.config, &self.config_path) {
            log::error!("保存配置失败: {e:#}");
        }
        self.refresh_dir_selects(window, cx);
        cx.notify();
    }

    fn check_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            t.delegate_mut().check_all(window, cx);
        });
    }

    fn update_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            t.delegate_mut().update_all(window, cx);
        });
    }

    fn switch_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == self.current_page {
            return;
        }
        // 记下旧页作为 pill 滑动起点，并自增序号让动画重播。
        self.nav_anim_from = self.current_page;
        self.nav_anim_seq = self.nav_anim_seq.wrapping_add(1);
        // 离开工具页时清空 grip 动画 + hover 态，避免切回来时握把冻结残留高亮。
        if self.current_page == Page::Tools {
            self.table
                .update(cx, |t, _cx| t.delegate_mut().reset_grip());
        }
        self.current_page = page;
        cx.notify();
    }

    /// 切换明暗主题：翻转当前模式 → `Theme::change` 即时套用 → 写回 `config.theme` 持久化。
    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let to_dark = !cx.theme().is_dark();
        let mode = if to_dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, Some(window), cx);
        self.config.theme = Some(if to_dark { "dark" } else { "light" }.to_string());
        if let Err(e) = config::save(&self.config, &self.config_path) {
            log::error!("保存主题偏好失败: {e:#}");
        }
        cx.notify();
    }

    fn save_settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let mirror = self.mirror_input.read(cx).value().trim().to_string();
        // 默认目录来自自绘下拉的暂存选中目录名（名称 → 路径）。
        let default_dir = self
            .default_dir_selected
            .as_deref()
            .and_then(|name| self.dir_path_by_name(name));

        // 时区：暂存索引 0 = 跟随系统（存 None）；其余按列表偏移存分钟值。
        self.config.timezone = match self.timezone_sel_idx {
            i if i >= 1 => Some(TIMEZONES[i - 1].0),
            _ => None,
        };

        self.config.mirror_prefix = if mirror.is_empty() {
            None
        } else {
            Some(mirror)
        };
        if let Some(dir) = default_dir {
            self.config.default_install_dir = dir;
        }

        if let Err(e) = config::save(&self.config, &self.config_path) {
            log::error!("保存设置失败: {e:#}");
        } else {
            log::info!("设置已保存");
        }
        cx.notify();
    }

    /// 设置侧栏角标外形并立即持久化（段控点击即生效，实时预览）。
    fn set_badge_style(&mut self, style: &str, cx: &mut Context<Self>) {
        self.config.badge_style = Some(style.to_string());
        if let Err(e) = config::save(&self.config, &self.config_path) {
            log::error!("保存角标样式失败: {e:#}");
        }
        cx.notify();
    }

    /// 当前生效的展示时区偏移（分钟）：config 显式值优先，否则跟随系统探测。
    fn effective_offset(&self) -> i32 {
        self.config
            .timezone
            .unwrap_or_else(platform::system_utc_offset_minutes)
    }

    /// 侧栏角标样式段控（my.html `.esrc`：药丸按钮，选中走 primary 实底；点击即时生效）。
    fn badge_seg(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted_foreground;
        let primary = theme.primary;
        let primary_fg = theme.primary_foreground;
        let bg = theme.background;
        let cur = self
            .config
            .badge_style
            .as_deref()
            .unwrap_or("sat")
            .to_string();

        let opts = [("sat", "卫星浮标"), ("square", "方形角标"), ("dot", "圆点")];
        let mut row = h_flex().gap(px(5.)).flex_wrap();
        for (key, label) in opts {
            let active = cur == key;
            row = row.child(
                h_flex()
                    .id(key)
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded_full()
                    .border_1()
                    .text_size(px(style::font::PX_12_5))
                    .cursor_pointer()
                    .map(|b| {
                        if active {
                            b.bg(primary)
                                .text_color(primary_fg)
                                .border_color(primary)
                                .font_weight(FontWeight::MEDIUM)
                        } else {
                            b.bg(bg)
                                .text_color(muted)
                                .border_color(border)
                                .hover(|s| s.border_color(muted))
                        }
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _ev, _w, cx| this.set_badge_style(key, cx))),
            );
        }
        row
    }

    // —— 设置页自绘下拉（my.html `.set-select`：触发器 + 浮层菜单，统一替代 gpui-component Select）——

    /// 展开/收起「默认安装目录」下拉。打开它的同时收起时区下拉（同一时刻只展开一个），
    /// chevron 序号 +1 触发旋转重播。
    fn toggle_default_dir(&mut self, cx: &mut Context<Self>) {
        self.default_dir_open = !self.default_dir_open;
        self.default_dir_seq += 1;
        if self.default_dir_open {
            self.timezone_open = false;
        }
        cx.notify();
    }

    /// 暂存「默认安装目录」选中项（点选即收起；落盘仍由「保存设置」统一触发）。
    fn select_default_dir(&mut self, name: String, cx: &mut Context<Self>) {
        self.default_dir_selected = Some(name);
        self.default_dir_open = false;
        self.default_dir_seq += 1;
        cx.notify();
    }

    /// 展开/收起「时区」下拉。打开它的同时收起目录下拉。
    fn toggle_timezone(&mut self, cx: &mut Context<Self>) {
        self.timezone_open = !self.timezone_open;
        self.timezone_seq += 1;
        if self.timezone_open {
            self.default_dir_open = false;
        }
        cx.notify();
    }

    /// 暂存「时区」选中索引（0=跟随系统；点选即收起；落盘由「保存设置」触发）。
    fn select_timezone(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.timezone_sel_idx = idx;
        self.timezone_open = false;
        self.timezone_seq += 1;
        cx.notify();
    }

    /// 自绘下拉触发器（my.html `.set-trigger`）：前导图标 + 主名（占位时 faint）+ 旋转 chevron。
    /// `open` 态描边走 ring + ring 软光圈，对齐 `.set-trigger.open`。
    fn set_trigger(
        &self,
        icon_path: &'static str,
        name: impl Into<SharedString>,
        is_placeholder: bool,
        open: bool,
        chev: (&'static str, usize),
        cx: &mut Context<Self>,
    ) -> Div {
        let (chev_key, chev_seq) = chev;
        let theme = cx.theme();
        let name_color = if is_placeholder {
            style::faint(theme)
        } else {
            theme.foreground
        };
        h_flex()
            .w_full()
            .items_center()
            .gap(px(8.))
            .px(px(11.))
            .py(px(8.))
            .rounded(theme.radius)
            .bg(theme.background)
            .border_1()
            .text_size(px(style::font::PX_12_5))
            .cursor_pointer()
            .map(|b| {
                if open {
                    b.border_color(theme.ring)
                        .shadow(vec![BoxShadow {
                            color: theme.ring.opacity(0.18),
                            offset: point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(3.),
                        }])
                } else {
                    b.border_color(theme.border)
                        .hover(|s| s.border_color(theme.muted_foreground))
                }
            })
            .child(
                Icon::empty()
                    .path(icon_path)
                    .size(px(style::dims::ICON_SM))
                    .text_color(theme.muted_foreground),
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
            .child(chev_rotating(
                chev_key,
                chev_seq,
                open,
                theme.muted_foreground,
            ))
    }

    /// 自绘下拉单个选项（my.html `.set-opt`）：18px 勾选列 + 主名/副说明两行。
    /// 选中项左侧显示 success 勾，hover 走 secondary 底。
    fn set_option(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        sub: impl Into<SharedString>,
        selected: bool,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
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
                            .font_family(theme.mono_font_family.clone())
                            .text_color(style::faint(theme))
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(sub.into()),
                    ),
            )
            .on_click(cx.listener(move |this, _ev, window, cx| on_click(this, window, cx)))
            .into_any_element()
    }

    /// 自绘下拉浮层外壳（my.html `.set-menu`）：绝对定位贴触发器下方、popover 底 + 圆角 + 阴影，
    /// 内部最高 220px 滚动。`seq` 作为 spring 进场动画 id（每次展开重播，从上方收敛滑入，
    /// 对齐 exe 下拉：浮层只滑入、不做 opacity，避免不透明浮层与浅底混合褪色）。
    fn set_menu(
        &self,
        seq: usize,
        anim_key: &'static str,
        items: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let popover = theme.popover;
        let border = theme.border;
        div()
            .absolute()
            .top_full()
            .left_0()
            .right_0()
            .bg(popover)
            .rounded(px(style::radius::LG))
            .border_1()
            .border_color(border)
            .shadow_lg()
            .child(
                v_flex()
                    .id(anim_key)
                    .p(px(5.))
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .children(items),
            )
            .with_animation(
                (anim_key, seq),
                Animation::new(style::motion::dur::DROPDOWN)
                    .with_easing(style::motion::ease_primary()),
                |this, delta| {
                    // 菜单已 absolute + top_full 定位，animator 不写 .top（会覆盖定位）；
                    // 位移用 mt：基线 6px 再叠加 spring 收敛位移，overshoot 自然回弹。
                    let s = style::motion::spring_value(delta);
                    this.mt(px(6.0 + (1.0 - s) * -style::motion::offset::DROPDOWN))
                },
            )
            .into_any_element()
    }

    /// 自绘「默认安装目录」下拉（my.html 默认目录 `.set-select`）。
    /// 值=目录库条目名，副说明=该目录的实际路径；触发器前导用 folder 图标。
    fn render_default_dir_select(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // 暂存选中目录名（保存时才落 config）；为空时显示占位。
        let selected = self.default_dir_selected.clone();
        let trigger_name = selected
            .clone()
            .unwrap_or_else(|| "选择默认目录".to_string());
        let is_placeholder = selected.is_none();

        let menu = if self.default_dir_open {
            let items: Vec<AnyElement> = self
                .config
                .install_dirs
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    let name = d.name.clone();
                    let is_sel = selected.as_deref() == Some(name.as_str());
                    let name_for_click = name.clone();
                    self.set_option(
                        ("dir-opt", i),
                        name.clone(),
                        d.path.display().to_string(),
                        is_sel,
                        move |this, _w, cx| this.select_default_dir(name_for_click.clone(), cx),
                        cx,
                    )
                })
                .collect();
            Some(self.set_menu(self.default_dir_seq, "dir-menu", items, cx))
        } else {
            None
        };

        div()
            .w(px(style::dims::SETTINGS_SELECT_W))
            .relative()
            .child(
                self.set_trigger(
                    "icons/folder.svg",
                    trigger_name,
                    is_placeholder,
                    self.default_dir_open,
                    ("chev-dir", self.default_dir_seq),
                    cx,
                )
                .id("dir-trigger")
                .on_click(cx.listener(|this, _ev, _w, cx| this.toggle_default_dir(cx))),
            )
            .children(menu)
    }

    /// 自绘「时区」下拉（my.html 时区 `.set-select`）：首项「跟随系统（探测偏移）」，
    /// 其后接一条分隔线，再列全部 `UTC±HH:MM 区域` 档；触发器前导用 clock 图标。
    fn render_timezone_select(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sel = self.timezone_sel_idx;
        let follow_label = follow_system_label();
        // 触发器显示当前选中项的主名。
        let trigger_name = if sel == 0 {
            follow_label.clone()
        } else {
            crate::core::timefmt::offset_label(TIMEZONES[sel - 1].0)
        };

        let menu = if self.timezone_open {
            let divider_color = cx.theme().table_row_border;
            let mut items: Vec<AnyElement> = Vec::with_capacity(TIMEZONES.len() + 2);
            // 首项：跟随系统（副说明=自动检测系统时区）。
            items.push(self.set_option(
                ("tz-opt", 0usize),
                follow_label.clone(),
                "自动检测系统时区",
                sel == 0,
                move |this, _w, cx| this.select_timezone(0, cx),
                cx,
            ));
            // 分隔线（my.html `.set-divider`）：跟随系统与手动档之间。
            items.push(
                div()
                    .h(px(1.))
                    .mx(px(7.))
                    .my(px(5.))
                    .bg(divider_color)
                    .into_any_element(),
            );
            // 全部手动时区档。
            for (i, (off, region)) in TIMEZONES.iter().enumerate() {
                let idx = i + 1;
                items.push(self.set_option(
                    ("tz-opt", idx),
                    crate::core::timefmt::offset_label(*off),
                    *region,
                    sel == idx,
                    move |this, _w, cx| this.select_timezone(idx, cx),
                    cx,
                ));
            }
            Some(self.set_menu(self.timezone_seq, "tz-menu", items, cx))
        } else {
            None
        };

        div()
            .w(px(style::dims::SETTINGS_SELECT_W))
            .relative()
            .child(
                self.set_trigger(
                    "icons/clock.svg",
                    trigger_name,
                    false,
                    self.timezone_open,
                    ("chev-tz", self.timezone_seq),
                    cx,
                )
                .id("tz-trigger")
                .on_click(cx.listener(|this, _ev, _w, cx| this.toggle_timezone(cx))),
            )
            .children(menu)
    }

    /// 重新探测平台并写回配置（关于页按钮；Q6：连微架构一起刷）。
    fn redetect_platform(&mut self, cx: &mut Context<Self>) {
        let profile = platform::detect();
        log::info!("已重新探测平台：{profile:?}");
        self.config.platform = Some(profile);
        if let Err(e) = config::save(&self.config, &self.config_path) {
            log::error!("保存平台信息失败: {e:#}");
        }
        cx.notify();
    }

    /// 把模态内某高对比色块的目标色按当前 `modal_fill` 融向卡背景色（`theme.background`）。
    /// `fill<1`（进出场动画期间）时各色块趋同于卡面、彼此零对比 → 整卡 opacity 淡入而不分层；
    /// `fill=1`（静止展开）时原样返回。所有带独立底色的块（灰块 / 语义 chip / 方式徽标）统一走它。
    /// 见 `modal_visual` 头注。
    fn modal_block_color(&self, target: Hsla, cx: &App) -> Hsla {
        card_fill_color(target, cx.theme().background, self.modal_fill)
    }

    /// 渲染编辑表单（居中模态对话框）。
    ///
    /// **逐帧驱动**（见 `ModalAnim`）：每次渲染先推进 `modal_anim` 一帧，据 `progress` 算
    /// opacity/top/scrim 作为普通样式直接应用——不再用 `with_animation`，元素树结构全程稳定，
    /// 故子树里 `overflow_y_scrollbar` 的滚动状态不会因 id 变动而丢失（治「关闭闪回顶部」）。
    /// 从完全关闭打开时，第一帧保持 progress=0 只做不可见预热；仍在过渡中则请求下一帧；
    /// progress 落到 0（关闭到底）则真正卸载。
    /// 渲染当前激活的居中模态：先推进动画一帧、必要时（关闭到底）卸载，再按 `active_modal`
    /// 分派到具体内容（编辑工具 / 目录表单）。外壳骨架与动画包络由 `modal_shell` 统一提供。
    ///
    /// **本帧渲染哪个**用进入时快照的 `which`，而非卸载后的 `active_modal`：卸载会把
    /// `active_modal` 置 `None`（同帧外层 `.when` 已按旧值求值、仍要渲染这一不可见残影帧），
    /// 用 `which` 才能保证残影帧渲染的是正在退场的那个模态、不串内容。
    fn render_active_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let which = self.active_modal;

        // 推进动画一帧：用推进后的 progress 渲染本帧。
        let progress = self.modal_anim.step();
        self.modal_anim.progress = progress;
        // 关闭 = 目标为 0；用于错峰映射的方向判定与「到底卸载」。
        let closing = self.modal_anim.target == 0.0;
        if self.modal_anim.active() {
            // 仍在过渡：请求下一帧继续推进。
            window.request_animation_frame();
        } else if closing && self.active_modal != ActiveModal::None {
            // 关闭动画已播完（progress 落到 0）：此刻才真正卸载。
            // 本帧外层 `.when(active_modal != None)` 已用旧的非 None 求值过、仍渲染了（不可见的）modal；
            // 必须 `cx.notify()` 主动调度下一帧，否则 `.when` 不会重新求值 → 这层全屏
            // `inset_0 + stop_propagation` 的遮罩透明赖在树上、吞掉所有点击（关闭后 UI 点不动）。
            // 置 None 后下一帧 `.when` 为假即移除，render_active_modal 不再被调、notify 不再触发，
            // 故只多一帧、自然终止。两套模态的瞬态选择都在此统一清掉。
            self.active_modal = ActiveModal::None;
            self.edit_tool_idx = None;
            self.dir_edit_idx = None;
            self.edit_exe_expanded = false;
            self.edit_adv_expanded = false;
            self.edit_entry_selected = None;
            cx.notify();
        }

        // 由统一 progress（0=关闭 1=打开，step 已含方向对应的缓动曲线）派生视觉态。
        let visual = modal_visual(progress, closing);
        // 把「色块上色进度」落到字段，供各高对比色块读取（见 modal_visual 头注）：
        // 整卡 opacity 淡入 + 色块底色同步 lerp 向卡背景色，二者并存而不分层。
        self.modal_fill = visual.card_fill;

        match which {
            ActiveModal::DirForm => self.render_dir_modal_inner(visual, cx).into_any_element(),
            // EditTool 及 None（卸载残影帧）都渲染编辑工具内容。
            _ => self.render_edit_modal_inner(visual, cx).into_any_element(),
        }
    }

    /// 「编辑/添加工具」模态的具体内容（标题 / 来源 chip / 表单 / 取消保存按钮）。
    /// 动画推进与卸载在 `render_active_modal`，外壳骨架在 `modal_shell`。
    fn render_edit_modal_inner(
        &mut self,
        visual: ModalVisual,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_new = self.edit_tool_idx.is_none();
        let title = if is_new {
            "添加工具"
        } else {
            "编辑工具"
        };

        let theme = cx.theme();
        let border = theme.border;

        // 头部附加元素：编辑（非新增）时显示来源 chip。
        let header_extra: Option<AnyElement> = if is_new {
            None
        } else {
            Some(src_chip("GitHub", SrcChipVariant::Display, cx).into_any_element())
        };

        // 底部按钮：取消 / 保存。
        let footer = h_flex()
            .flex_shrink_0()
            .justify_end()
            .gap_2()
            .p(px(style::dims::MODAL_PAD))
            .border_t_1()
            .border_color(border)
            .child(
                btn("cancel-edit")
                    .label("取消")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.request_close_edit_modal(cx);
                    })),
            )
            .child(
                btn("save-edit")
                    .primary()
                    .icon("icons/save.svg")
                    .label("保存")
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.save_edit_form(window, cx);
                    })),
            )
            .into_any_element();

        modal_shell(
            SharedString::from(title),
            style::dims::MODAL_W,
            header_extra,
            self.render_edit_form(cx).into_any_element(),
            footer,
            visual,
            Box::new(cx.listener(|this, _ev, _window, cx| {
                this.request_close_edit_modal(cx);
            })),
            cx,
        )
    }

    /// 「添加/编辑目录」模态的具体内容（标题 / 三字段表单 / 取消提交按钮）。
    /// 动画推进与卸载在 `render_active_modal`，外壳骨架在 `modal_shell`。
    fn render_dir_modal_inner(
        &mut self,
        visual: ModalVisual,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_new = self.dir_edit_idx.is_none();
        let title = if is_new { "添加目录" } else { "编辑目录" };

        let theme = cx.theme();
        let border = theme.border;

        // 底部按钮：取消 / 添加或保存。新增用 plus 图标 + 「添加」，编辑用 save 图标 + 「保存」。
        let footer = h_flex()
            .flex_shrink_0()
            .justify_end()
            .gap_2()
            .p(px(style::dims::MODAL_PAD))
            .border_t_1()
            .border_color(border)
            .child(
                btn("cancel-dir")
                    .label("取消")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.request_close_edit_modal(cx);
                    })),
            )
            .child(
                btn("save-dir")
                    .primary()
                    .icon(if is_new {
                        "icons/plus.svg"
                    } else {
                        "icons/save.svg"
                    })
                    .label(if is_new { "添加" } else { "保存" })
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.commit_dir_form(window, cx);
                    })),
            )
            .into_any_element();

        modal_shell(
            SharedString::from(title),
            style::dims::MODAL_W,
            None, // 目录表单头部无附加 chip
            self.render_dir_form(cx).into_any_element(),
            footer,
            visual,
            Box::new(cx.listener(|this, _ev, _window, cx| {
                this.request_close_edit_modal(cx);
            })),
            cx,
        )
    }

    /// 渲染目录表单内容（三字段：名称 / 路径+浏览 / 描述）。全部复用既有 `render_form_field*` helper，
    /// 与编辑工具表单同一套留白/字号/必填星号规范。
    fn render_dir_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_4()
            .p(px(style::dims::MODAL_PAD))
            // 名称（必填）
            .child(self.render_form_field(
                "名称",
                &self.lib_name_input,
                Some("如 开发工具"),
                true,
                cx,
            ))
            // 路径（必填，带浏览按钮）
            .child(self.render_form_field_with_browse(
                "路径",
                &self.lib_path_input,
                true,
                Some("如 D:\\dev\\bin"),
                cx,
            ))
            // 描述（可选）
            .child(self.render_form_field(
                "描述（可选）",
                &self.lib_desc_input,
                None,
                false,
                cx,
            ))
    }

    /// 渲染编辑表单内容。
    fn render_edit_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tool = self
            .edit_tool_idx
            .and_then(|idx| self.config.tools.get(idx));

        // 宽度回归 `w_full`：本表单恒被 `scroll_form` 包裹，确定宽度基准由那层统一提供
        // （见 `scroll_form` 文档）。这里不再钉死像素宽，表单本身与具体宽度解耦、可复用。
        v_flex()
            .w_full()
            .gap_4()
            .p(px(style::dims::MODAL_PAD))
            // 名称
            .child(self.render_form_field("名称", &self.edit_name_input, None, true, cx)) // E-006: 必填
            // 安装目录
            .child(self.render_form_field_with_browse(
                "安装目录",
                &self.edit_dir_input,
                true,
                Some("更新时会把资源解压到此目录；也是读取本地版本的锚点。"),
                cx,
            )) // E-004 / E-006
            // 目标程序（三种状态）
            .child(self.render_entry_field(tool, cx))
            // 探测结果回显
            .child(self.render_probe_box(tool, cx))
            // 更新源段控
            .child(self.render_source_segment(cx))
            // 仓库URL
            .child(self.render_repo_url_field(cx))
            // 高级折叠区：资源匹配
            .child(self.render_asset_matching(tool, cx))
    }

    /// 渲染普通表单字段（标签 + 输入框）。
    fn render_form_field(
        &self,
        label: &'static str,
        input: &Entity<InputState>,
        hint: Option<&'static str>,
        required: bool, // E-006: 新增必填参数
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let danger = theme.danger;
        let muted = theme.muted_foreground;
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .gap_0p5()
                    .child(div().text_size(px(style::font::PX_12_5)).child(label))
                    .when(required, |this| {
                        // V-002: 必填星号用主题 danger token，不再硬编码红色。
                        this.child(
                            div()
                                .text_size(px(style::font::PX_12_5))
                                .text_color(danger)
                                .child("*"),
                        )
                    }),
            )
            .when_some(hint, |this, h| {
                this.child(
                    div()
                        .text_size(px(style::font::PX_11))
                        .text_color(muted)
                        .child(h),
                )
            })
            .child(spec_input(input))
    }

    /// 渲染带浏览按钮的表单字段。
    fn render_form_field_with_browse(
        &self,
        label: &'static str,
        input: &Entity<InputState>,
        required: bool, // E-006: 新增必填参数
        hint: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let danger = theme.danger;
        let muted = theme.muted_foreground;
        let input_for_btn = input.clone();
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .gap_0p5()
                    .child(div().text_size(px(style::font::PX_12_5)).child(label))
                    .when(required, |this| {
                        this.child(
                            div()
                                .text_size(px(style::font::PX_12_5))
                                .text_color(danger)
                                .child("*"),
                        )
                    }),
            )
            // E-004: 安装目录提示文案。
            .when_some(hint, |this, h| {
                this.child(
                    div()
                        .text_size(px(style::font::PX_11))
                        .text_color(muted)
                        .child(h),
                )
            })
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(spec_input(input)))
                    .child(
                        // E-004: 浏览按钮带文件夹图标。my.html `.ebtn-side`：font12 → 用 .sm()。
                        btn("browse-edit-dir")
                            .sm()
                            .flex_shrink_0()
                            .icon("icons/folder.svg")
                            .label("浏览…")
                            .on_click(move |_ev, window, cx| {
                                pick_dir_into(&input_for_btn, window, cx);
                            }),
                    ),
            )
    }

    /// 渲染目标程序字段（三种状态：未扫描 / 单exe锁定 / 多exe下拉）。
    fn render_entry_field(
        &self,
        tool: Option<&TrackedTool>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let danger = theme.danger;
        let muted = theme.muted_foreground;
        let info = theme.info;
        // 填充块的底/描边走融色（进出场动画期向卡背景色趋同、不分层；静止时原样）。
        // 卡面上的普通文字（标签/提示/星号）不融色，交给整卡 opacity 一起淡入即可。
        let block_bg = self.modal_block_color(theme.secondary, cx);
        let block_border = self.modal_block_color(theme.border, cx);
        let empty_vec = Vec::new();
        let exes = tool.map(|t| &t.exes).unwrap_or(&empty_vec);

        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_0p5()
                    .child(div().text_size(px(style::font::PX_12_5)).child("目标程序"))
                    // V-002: 必填星号用 danger token。
                    .child(
                        div()
                            .text_size(px(style::font::PX_12_5))
                            .text_color(danger)
                            .child("*"),
                    ),
            )
            // E-005: 目标程序用途提示。
            .child(
                div()
                    .text_size(px(style::font::PX_11))
                    .text_color(muted)
                    .child("用于读取本地版本；选错可随时改。"),
            )
            .when(exes.len() > 1, |this| {
                // E-006: field-note 浅 info 软底。统一走 style::soft_tint（替代手写 opacity）。
                let tint = style::soft_tint(info);
                let tint_bg = self.modal_block_color(tint.bg, cx);
                let tint_border = self.modal_block_color(tint.border, cx);
                let tint_fg = self.modal_block_color(tint.fg, cx);
                this.child(
                    div()
                        .p_2()
                        .rounded(theme.radius)
                        .bg(tint_bg)
                        .border_1()
                        .border_color(tint_border)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Icon::empty()
                                        .path("icons/info.svg")
                                        .size(px(style::dims::ICON_XS))
                                        .text_color(tint_fg),
                                )
                                .child(
                                    div()
                                        .text_size(px(style::font::PX_11))
                                        .text_color(tint_fg)
                                        .child(format!(
                                            "目录里有 {} 个可执行文件，请选择一个",
                                            exes.len()
                                        )),
                                ),
                        ),
                )
            })
            .child(if exes.is_empty() {
                // 状态3：未扫描提示
                div()
                    .p_3()
                    .rounded(theme.radius)
                    .bg(block_bg)
                    .border_1()
                    .border_color(block_border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Icon::empty()
                                    .path("icons/file.svg")
                                    .size(px(style::dims::ICON_SM))
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .text_size(px(style::font::PX_12_5))
                                    .text_color(theme.muted_foreground)
                                    .child("先选好安装目录，再扫描可执行文件"),
                            ),
                    )
                    .into_any_element()
            } else if exes.len() == 1 {
                // 状态1：单exe锁定态
                let exe = &exes[0];
                div()
                    .p_3()
                    .rounded(theme.radius)
                    .bg(block_bg)
                    .border_1()
                    .border_color(block_border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Icon::empty()
                                    .path("icons/file.svg")
                                    .size(px(style::dims::ICON_SM)),
                            )
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_size(px(style::font::PX_12_5))
                                            .font_family(theme.mono_font_family.clone())
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(exe.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(style::font::PX_11))
                                            .text_color(theme.muted_foreground)
                                            .child(format!(
                                                "{} · {}",
                                                exe.size.as_deref().unwrap_or("—"),
                                                exe.sub_path
                                            )),
                                    ),
                            ),
                    )
                    .into_any_element()
            } else {
                // 状态2：多exe下拉选择器
                self.render_exe_dropdown(tool.unwrap(), cx)
                    .into_any_element()
            })
    }

    /// 渲染多exe下拉选择器。
    fn render_exe_dropdown(&self, tool: &TrackedTool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        // E-008: 选中态读「暂存选择」(edit_entry_selected，存 rel_key)，不读 live config；
        // 暂存为空时回退工具已存的 entry，再回退首个候选。先按 rel_key 匹配、再按文件名兜底。
        let staged = self.edit_entry_selected.as_deref();
        let resolve = |key: &str| {
            tool.exes
                .iter()
                .find(|e| e.rel_key() == key)
                .or_else(|| tool.exes.iter().find(|e| e.name == key))
        };
        let selected = staged
            .and_then(resolve)
            .or_else(|| tool.entry.as_deref().and_then(resolve))
            .or_else(|| tool.exes.first());
        let selected_key = selected.map(|e| e.rel_key());
        // 进出场动画：下拉边框（低对比灰）随其余色块一同融向卡背景色，保持整卡同步。
        let block_border = self.modal_block_color(theme.border, cx);

        div()
            .relative()
            .child(
                // E-010: 触发器改为带边框的输入型下拉控件
                div()
                    .id("exe-dropdown-trigger")
                    .w_full()
                    .p_3()
                    .rounded(theme.radius)
                    .bg(theme.background)
                    .border_1()
                    .border_color(block_border)
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme.ring))
                    .when(self.edit_exe_expanded, |s| {
                        s.border_color(theme.ring).shadow_sm()
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        Icon::empty()
                                            .path("icons/file.svg")
                                            .size(px(style::dims::ICON_SM)),
                                    )
                                    .when_some(selected, |this, exe| {
                                        this.child(
                                            v_flex()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_size(px(style::font::PX_12_5))
                                                        .font_family(theme.mono_font_family.clone())
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(exe.name.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(style::font::PX_11))
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!(
                                                            "{} · {}",
                                                            exe.size.as_deref().unwrap_or("—"),
                                                            exe.sub_path
                                                        )),
                                                ),
                                        )
                                    }),
                            )
                            .child(chev_rotating(
                                "chev-exe",
                                self.edit_exe_seq,
                                self.edit_exe_expanded,
                                if self.edit_exe_expanded {
                                    theme.primary
                                } else {
                                    theme.muted_foreground
                                },
                            )),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            this.edit_exe_expanded = !this.edit_exe_expanded;
                            this.edit_exe_seq += 1; // E-010: 触发 chevron 旋转重播
                            cx.notify();
                        }),
                    ),
            )
            .when(self.edit_exe_expanded, |container| {
                let exe_seq = self.edit_exe_seq;
                container.child(
                    // 下拉菜单：spring 进场（淡入 + 从上方 DROPDOWN 位移收敛回弹），
                    // id 含 edit_exe_seq（每次展开自增）→ 重播。
                    div()
                        .absolute()
                        .top_full()
                        .left_0()
                        .right_0()
                        .bg(theme.background)
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .child(
                            v_flex().children(tool.exes.iter().enumerate().map(|(i, exe)| {
                                let exe_key = exe.rel_key();
                                let is_selected = selected_key.as_deref() == Some(exe_key.as_str());
                                let exe_sub = exe.sub_path.clone();
                                let exe_size = exe.size.clone();
                                let exe_key_for_click = exe_key.clone();
                                Button::new(("exe-item", i))
                                    .ghost()
                                    .w_full()
                                    .when(i > 0, |b| b.border_t_1().border_color(theme.border))
                                    .when(is_selected, |b| b.primary())
                                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                                        // E-008: 只暂存选择（rel_key），保存时才写回 config；取消则丢弃。
                                        this.edit_entry_selected = Some(exe_key_for_click.clone());
                                        log::info!("暂存目标程序选择: {}", exe_key_for_click);
                                        this.edit_exe_expanded = false;
                                        cx.notify();
                                    }))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_2()
                                            .items_center()
                                            .child(div().w(px(style::dims::ICON_SM)).when(
                                                is_selected,
                                                |this| {
                                                    this.child(
                                                        Icon::empty()
                                                            .path("icons/check.svg")
                                                            .size(px(style::dims::ICON_XS))
                                                            .text_color(theme.primary),
                                                    )
                                                },
                                            ))
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_size(px(style::font::PX_12_5))
                                                            .font_family(
                                                                theme.mono_font_family.clone(),
                                                            )
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .child(exe.name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(style::font::PX_11))
                                                            .text_color(theme.muted_foreground)
                                                            .child(exe_sub),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(style::font::PX_11))
                                                    .text_color(theme.muted_foreground)
                                                    .child(
                                                        exe_size.unwrap_or_else(|| "—".to_string()),
                                                    ),
                                            ),
                                    )
                            })),
                        )
                        // 进场：**只 spring 滑入、不做 opacity**（不透明 popover 与浅色表单 opacity
                        // 淡入会轻微混合褪色；统一原则——浮层只滑入、永远不透明）。从上方 DROPDOWN
                        // 位移 spring 收敛到位（id 含 edit_exe_seq → 每次展开重播）。
                        .with_animation(
                            ("exe-menu-in", exe_seq),
                            Animation::new(style::motion::dur::DROPDOWN)
                                .with_easing(style::motion::ease_primary()),
                            |this, delta| {
                                // 菜单已 absolute + top_full 定位，animator 不写 .top（会覆盖定位）；
                                // 位移用 mt（margin-top）：基线 4px 再叠加收敛位移，spring overshoot 自然回弹。
                                // ⚠️ spring 放进闭包算位移，easing 用 ease_primary（输出 ∈[0,1]）——
                                // 否则触发 gpui easing 的 debug_assert(delta∈[0,1]) 而 panic。
                                let s = style::motion::spring_value(delta);
                                this.mt(px(4.0 + (1.0 - s) * -style::motion::offset::DROPDOWN))
                            },
                        ),
                )
            })
    }

    /// 渲染探测结果回显。
    fn render_probe_box(
        &self,
        tool: Option<&TrackedTool>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let probe = tool.and_then(|t| t.probe.as_ref());
        // 进出场动画：填充块底/描边、方式徽标的实心底与白字均融向卡背景色（fill<1 时不分层）。
        let block_bg = self.modal_block_color(theme.secondary, cx);
        let block_border = self.modal_block_color(theme.border, cx);
        let badge_fg = self.modal_block_color(theme.background, cx);

        v_flex()
            .gap_1()
            .child(div().text_size(px(style::font::PX_12_5)).child("本地版本"))
            .child(
                div()
                    .p_3()
                    .rounded(theme.radius)
                    .bg(block_bg)
                    .border_1()
                    .border_color(block_border)
                    .child(if let Some(p) = probe {
                        // E-013: 两行结构布局
                        v_flex()
                            .gap_2()
                            .child(
                                // 第一行：版本 + 方式芯片
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(style::font::STRONG))
                                            .font_family(theme.mono_font_family.clone())
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(p.version.clone()),
                                    )
                                    .child(
                                        div()
                                            .px(px(8.))
                                            .py(px(3.))
                                            .text_size(px(style::font::PX_10))
                                            .rounded_full()
                                            // E-016: 使用主题 token 而非硬编码（底色融向卡背景，不分层）
                                            .bg(self.modal_block_color(
                                                match p.method {
                                                    crate::core::models::ProbeMethod::PE => {
                                                        theme.info
                                                    }
                                                    crate::core::models::ProbeMethod::Exec => {
                                                        theme.warning
                                                    }
                                                },
                                                cx,
                                            ))
                                            .text_color(badge_fg)
                                            // E-015: 使用实际 flag 而非固定 --version
                                            .child(match p.method {
                                                crate::core::models::ProbeMethod::PE => {
                                                    "PE 资源".to_string()
                                                }
                                                crate::core::models::ProbeMethod::Exec => {
                                                    format!(
                                                        "执行 {}",
                                                        p.flag.as_deref().unwrap_or("--version")
                                                    )
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                // 第二行：时间戳 + 重新探测按钮
                                h_flex()
                                    .gap_3()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(style::font::PX_11))
                                            .text_color(theme.muted_foreground)
                                            .child(format!(
                                                "探测于 {}",
                                                crate::core::timefmt::local_from_utc_string(
                                                    &p.timestamp,
                                                    self.effective_offset()
                                                )
                                            )),
                                    )
                                    .child(
                                        // my.html `.reprobe`：font11 / padding4·10 / muted 字
                                        // （独立类，非 .btn；用 xs 档 + 覆盖 px/py + muted 文字）。
                                        btn("reprobe")
                                            .xs()
                                            .px(px(10.))
                                            .py(px(4.))
                                            .text_color(theme.muted_foreground)
                                            .icon("icons/refresh.svg")
                                            .label("重新探测")
                                            .on_click(cx.listener(|this, _ev, window, cx| {
                                                this.probe_current_edit_tool(window, cx);
                                            })),
                                    ),
                            )
                            .into_any_element()
                    } else {
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(style::font::PX_12_5))
                                    .text_color(theme.muted_foreground)
                                    .child("尚未探测本地版本"),
                            )
                            .child(
                                btn("probe")
                                    .xs()
                                    .px(px(10.))
                                    .py(px(4.))
                                    .text_color(theme.muted_foreground)
                                    .icon("icons/refresh.svg")
                                    .label("探测")
                                    .on_click(cx.listener(|this, _ev, window, cx| {
                                        this.probe_current_edit_tool(window, cx);
                                    })),
                            )
                            .into_any_element()
                    }),
            )
    }

    /// 渲染更新源段控。
    fn render_source_segment(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        // 进出场动画的色块上色进度（见 modal_visual 头注）：fill<1 时 pill 融向卡背景色、不分层。
        let fill = self.modal_fill;

        // E-017: 5 个源 pill。**与设置页角标段控 `badge_seg` 是 my.html 同一个 `.esrc` 类**
        // （`#editSrc` / `#badgeSeg` 共用），故两者样式应完全一致。样式集中到 `src_chip`
        // 工厂的 `Selector` 变体，这里只声明 5 个源的 (label, active, soon, icon)。
        // 图标对齐 my.html:1416-1420：github/gitlab/gitee=box / 网站=link / 手动=无。
        // 目前仅 GitHub 接通（激活），其余标「即将」占位、非交互。
        let github = src_chip(
            "GitHub",
            SrcChipVariant::Selector {
                active: true,
                soon: false,
                icon: Some("icons/box.svg"),
                fill,
            },
            cx,
        );

        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_0p5()
                    .child(div().text_size(px(style::font::PX_12_5)).child("更新源"))
                    .child(
                        // V-002: 必填星号用 danger token。
                        div()
                            .text_size(px(style::font::PX_12_5))
                            .text_color(theme.danger)
                            .child("*"),
                    ),
            )
            .child(
                // gap5：对齐 `.esrc{gap:5px}`（与 badge_seg 一致）。
                h_flex()
                    .gap(px(5.))
                    .flex_wrap()
                    .child(github)
                    .child(src_chip(
                        "GitLab",
                        SrcChipVariant::Selector {
                            active: false,
                            soon: true,
                            icon: Some("icons/box.svg"),
                            fill,
                        },
                        cx,
                    ))
                    .child(src_chip(
                        "Gitee",
                        SrcChipVariant::Selector {
                            active: false,
                            soon: true,
                            icon: Some("icons/box.svg"),
                            fill,
                        },
                        cx,
                    ))
                    .child(src_chip(
                        "网站",
                        SrcChipVariant::Selector {
                            active: false,
                            soon: true,
                            icon: Some("icons/link.svg"),
                            fill,
                        },
                        cx,
                    ))
                    .child(src_chip(
                        "手动",
                        SrcChipVariant::Selector {
                            active: false,
                            soon: true,
                            icon: None,
                            fill,
                        },
                        cx,
                    )),
            )
    }

    /// 渲染仓库URL字段（带实时解析预览）。
    fn render_repo_url_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let url = self.edit_repo_input.read(cx).value();

        // 真实解析逻辑：直接调用 parse_source_url。除展示文案外，
        // 解析成功还附带仓库主页 URL（供 E-011 的「打开仓库」链接用）。
        let parse_result = if url.trim().is_empty() {
            None
        } else {
            match crate::core::source::parse_source_url(&url) {
                Some(src) => {
                    let repo_url = src.repo_url();
                    let (kind, owner, repo) = match &src {
                        crate::core::models::UpdateSource::GitHub { owner, repo } => {
                            ("GitHub", owner.clone(), repo.clone())
                        }
                        crate::core::models::UpdateSource::Gitee { owner, repo } => {
                            ("Gitee", owner.clone(), repo.clone())
                        }
                        crate::core::models::UpdateSource::GitLab { host, project } => {
                            ("GitLab", host.clone(), project.clone())
                        }
                        _ => ("Unknown", String::new(), String::new()),
                    };
                    Some((kind, owner, repo, repo_url))
                }
                None => Some(("Unknown", String::new(), String::new(), None)),
            }
        };

        v_flex()
            .gap_1()
            .child(div().text_size(px(style::font::PX_12_5)).child("仓库 URL"))
            .child(spec_input(&self.edit_repo_input))
            .when_some(parse_result, |this, (kind, owner, repo, repo_url)| {
                let is_valid = !owner.is_empty();
                let tint = style::soft_tint(if is_valid {
                    theme.success
                } else {
                    theme.danger
                });
                // 进出场动画：语义提示块的底/描边/字均融向卡背景色（fill<1 时不分层）。
                let block_bg = self.modal_block_color(tint.bg, cx);
                let block_border = self.modal_block_color(tint.border, cx);
                let block_fg = self.modal_block_color(tint.fg, cx);
                this.child(
                    div()
                        .mt_1()
                        .p_2()
                        .rounded(theme.radius)
                        .bg(block_bg)
                        .border_1()
                        .border_color(block_border)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .text_size(px(style::font::PX_11))
                                .text_color(block_fg)
                                .child(
                                    Icon::empty()
                                        .path(if is_valid {
                                            "icons/check.svg"
                                        } else {
                                            "icons/alert-circle.svg"
                                        })
                                        .size(px(style::dims::ICON_XS)),
                                )
                                .child(div().flex_1().child(if is_valid {
                                    format!("{} → {} / {}", kind, owner, repo)
                                } else {
                                    "无法解析，请检查URL格式".to_string()
                                }))
                                // E-011: 解析成功提供「打开仓库」跳转 affordance。
                                .when_some(repo_url.filter(|_| is_valid), |row, repo_url| {
                                    row.child(
                                        h_flex()
                                            .id("open-parsed-repo")
                                            .gap_1()
                                            .items_center()
                                            .cursor_pointer()
                                            .child("打开仓库")
                                            .child(
                                                Icon::empty()
                                                    .path("icons/ext.svg")
                                                    .size(px(style::dims::ICON_2XS)),
                                            )
                                            .on_click(move |_ev, _window, cx| {
                                                cx.open_url(&repo_url);
                                            }),
                                    )
                                }),
                        ),
                )
            })
    }

    /// 渲染资源匹配高级折叠区。
    fn render_asset_matching(
        &self,
        _tool: Option<&TrackedTool>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pattern = self.edit_pattern_input.read(cx).value().trim().to_string();
        let preview = self.asset_preview_message(pattern.as_str(), cx);
        let theme = cx.theme();
        let radius = theme.radius;
        let border = theme.border;
        let muted = theme.muted_foreground;
        let primary = theme.primary;
        let secondary = theme.secondary;
        let mono = theme.mono_font_family.clone();
        let success = theme.success;
        let info = theme.info;
        let danger = theme.danger;

        // E-020: 完整边框折叠容器
        div()
            .p_3()
            .rounded(radius)
            .border_1()
            .border_color(border)
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        // 折叠区头部
                        div()
                            .id("toggle-asset-matching")
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, _window, cx| {
                                    this.edit_adv_expanded = !this.edit_adv_expanded;
                                    this.edit_adv_seq += 1; // E-020: 触发 chevron 旋转重播
                                    cx.notify();
                                }),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                Icon::empty()
                                                    .path("icons/flask.svg")
                                                    .size(px(style::dims::ICON_SM))
                                                    .text_color(muted),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(style::font::PX_12_5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child("高级：资源匹配规则"),
                                            ),
                                    )
                                    .child(chev_rotating(
                                        "chev-adv",
                                        self.edit_adv_seq,
                                        self.edit_adv_expanded,
                                        if self.edit_adv_expanded {
                                            primary
                                        } else {
                                            muted
                                        },
                                    )),
                            ),
                    )
                    .when(self.edit_adv_expanded, |this| {
                        this.child(
                            v_flex()
                                .gap_3()
                                .child(
                                    v_flex()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(style::font::PX_12_5))
                                                .child("匹配规则"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(style::font::PX_11))
                                                .text_color(muted)
                                                .child("留空自动按平台匹配，或填写子串/正则覆盖"),
                                        )
                                        .child(spec_input(&self.edit_pattern_input)),
                                )
                                .child(
                                    v_flex()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(style::font::PX_12_5))
                                                .child("当前平台"),
                                        )
                                        .child(
                                            div()
                                                .p_2()
                                                .rounded(radius)
                                                .bg(secondary)
                                                .text_size(px(style::font::PX_11))
                                                .font_family(mono)
                                                .child(if let Some(p) = &self.config.platform {
                                                    format!(
                                                        "{} / {} / v{}",
                                                        p.os,
                                                        p.arch,
                                                        p.amd64_level.unwrap_or(1)
                                                    )
                                                } else {
                                                    "未探测".to_string()
                                                }),
                                        ),
                                )
                                .child(render_asset_preview(
                                    preview, radius, success, info, danger,
                                )),
                        )
                    }),
            )
    }

    fn asset_preview_message(&self, pattern: &str, cx: &App) -> AssetPreview {
        let Some(idx) = self.edit_tool_idx else {
            return AssetPreview::Neutral("保存并检查更新后可预览资源匹配".to_string());
        };
        let Some(platform) = self.config.platform.as_ref() else {
            return AssetPreview::Neutral("尚未探测当前平台".to_string());
        };
        let table = self.table.read(cx);
        let Some(row) = table.delegate().rows.get(idx) else {
            return AssetPreview::Bad("找不到当前工具行".to_string());
        };
        let Some(release) = row.latest.as_ref() else {
            return AssetPreview::Neutral("先检查更新，获取 release 资源后再预览".to_string());
        };
        match github::select_asset(release, &platform.os, &platform.arch, Some(pattern)) {
            Some(asset) => AssetPreview::Good(format!(
                "匹配预览：{}（{}）",
                asset.name,
                format_asset_size(asset.size)
            )),
            None => AssetPreview::Bad("没有匹配当前平台和规则的资源".to_string()),
        }
    }

    /// 同步表格行与对应 ⋯ 卡片快照。
    fn sync_table_tool(&mut self, idx: usize, tool: TrackedTool, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            if let Some(row) = t.delegate_mut().rows.get_mut(idx) {
                row.tool = tool;
            }
            t.delegate_mut().sync_card(idx, cx);
        });
    }

    /// 对当前编辑中的工具执行本地版本探测。
    fn probe_current_edit_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.edit_tool_idx else {
            self.push_toast("请先保存工具，再探测本地版本", ToastKind::Info, cx);
            return;
        };
        let Some(mut tool) = self.config.tools.get(idx).cloned() else {
            self.push_toast("找不到要探测的工具", ToastKind::Error, cx);
            return;
        };
        if let Some(entry) = self.edit_entry_selected.clone() {
            tool.entry = Some(entry);
        }
        let config_path = self.config_path.clone();

        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || {
                local_probe::probe_tool(&mut tool)?;
                Ok::<_, anyhow::Error>(tool)
            })
            .await;

            match result {
                Ok(tool) => {
                    let name = tool.name.clone();
                    let version = tool
                        .probe
                        .as_ref()
                        .map(|probe| probe.version.clone())
                        .unwrap_or_else(|| "未知".to_string());
                    let save_tool = tool.clone();
                    let _ = this.update(cx, |app, cx| {
                        if let Some(slot) = app.config.tools.get_mut(idx) {
                            *slot = tool.clone();
                        }
                        app.sync_table_tool(idx, tool, cx);
                        cx.notify();
                    });
                    let _ = smol::unblock(move || {
                        let mut cfg = config::load(&config_path).unwrap_or_default();
                        if let Some(slot) = cfg.tools.get_mut(idx) {
                            *slot = save_tool;
                        }
                        config::save(&cfg, &config_path)
                    })
                    .await;
                    let _ = this.update(cx, |app, cx| {
                        app.push_toast(
                            format!("{name} 本地版本：{version}"),
                            ToastKind::Success,
                            cx,
                        )
                    });
                }
                Err(e) => {
                    let _ = this.update(cx, |app, cx| {
                        app.push_toast(format!("本地版本探测失败：{e:#}"), ToastKind::Error, cx)
                    });
                }
            }
        })
        .detach();
    }

    /// 保存编辑表单。
    fn save_edit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.edit_name_input.read(cx).value().trim().to_string();
        let dir = self.edit_dir_input.read(cx).value().trim().to_string();
        let repo_url = self.edit_repo_input.read(cx).value().trim().to_string();
        let pattern_value = self.edit_pattern_input.read(cx).value();
        let asset_pattern = if pattern_value.trim().is_empty() {
            None
        } else {
            Some(pattern_value.trim().to_string())
        };

        if name.is_empty() || dir.is_empty() {
            log::info!("表单验证失败：名称或目录为空");
            self.push_toast("请填写名称和安装目录", ToastKind::Error, cx);
            return;
        }

        // 构建更新源
        let source = if !repo_url.is_empty() {
            match crate::core::source::parse_source_url(&repo_url) {
                Some(s) => s,
                None => {
                    log::warn!("解析仓库 URL 失败");
                    self.push_toast("无效的仓库 URL", ToastKind::Error, cx);
                    return;
                }
            }
        } else {
            log::info!("仓库 URL 为空，无法保存");
            self.push_toast("请填写仓库 URL", ToastKind::Error, cx);
            return;
        };

        // 添加新工具或更新现有工具
        if let Some(idx) = self.edit_tool_idx {
            // 编辑现有工具：目录不变时保留探测状态；目录改变时本地锚点已变，
            // 清掉所有与旧目录绑定的版本记录（tag/version/probe/检查时间）并重扫候选（D-002）。
            let mut dir_changed = false;
            if let Some(existing) = self.config.tools.get_mut(idx) {
                let old_dir = existing.install_dir.clone();
                existing.name = name.clone();
                existing.install_dir = std::path::PathBuf::from(dir.clone());
                existing.source = source;
                existing.asset_pattern = asset_pattern;
                if existing.install_dir != old_dir {
                    dir_changed = true;
                    existing.probe = None;
                    existing.current_version = None;
                    existing.current_tag = None;
                    existing.last_checked = None;
                    existing.ignored_tag = None;
                    existing.entry = None;
                    local_probe::refresh_candidates(existing);
                } else if let Some(entry) = self.edit_entry_selected.clone() {
                    existing.entry = Some(entry);
                }

                log::info!("更新工具：{}", existing.name);

                // 同步更新表格与卡片快照。
                let updated = existing.clone();
                self.sync_table_tool(idx, updated, cx);
            }
            // 目录变更：把该行运行态也清回 Idle，避免「版本/状态/上次检查」仍显示旧目录信息。
            if dir_changed {
                self.table.update(cx, |t, cx| {
                    if let Some(row) = t.delegate_mut().rows.get_mut(idx) {
                        row.latest = None;
                        row.status = ToolStatus::Idle;
                    }
                    cx.notify();
                });
            }
        } else {
            // 添加新工具时先做零副作用候选扫描；多 exe 仍需用户显式选择后再探测。
            let mut tool = crate::core::models::TrackedTool {
                name: name.clone(),
                install_dir: std::path::PathBuf::from(dir.clone()),
                source,
                asset_pattern,
                current_tag: None,
                current_version: None,
                last_checked: None,
                exes: Vec::new(),
                entry: None,
                probe: None,
                ignored_tag: None,
            };
            local_probe::refresh_candidates(&mut tool);

            self.config.tools.push(tool.clone());
            log::info!("添加工具：{}", tool.name);

            // 添加到表格
            let weak = self.table.downgrade();
            self.table.update(cx, |t, cx| {
                let row_idx = t.delegate().rows.len();
                t.delegate_mut().rows.push(ToolRow::new(tool.clone()));

                // 为新行创建卡片
                let card = cx.new(|_| ToolCard::new(weak.clone(), row_idx, tool.clone()));
                t.delegate_mut().cards.push(card);
            });
        }

        // 保存配置到文件
        if let Err(e) = crate::core::config::save(&self.config, &self.config_path) {
            log::error!("保存配置失败：{}", e);
            window.push_notification(Notification::error(format!("保存失败: {}", e)), cx);
            return;
        }

        self.request_close_edit_modal(cx);

        // Toast 提示
        self.push_toast(format!("已保存：{}", name), ToastKind::Success, cx);
    }
    fn count_updates_available(&self, cx: &App) -> usize {
        self.table
            .read(cx)
            .delegate()
            .rows
            .iter()
            .filter(|r| matches!(r.status, ToolStatus::UpdateAvailable))
            .count()
    }

    /// 打开编辑表单（居中模态对话框）。
    fn open_edit_modal(
        &mut self,
        tool_idx: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_tool_idx = tool_idx;
        self.active_modal = ActiveModal::EditTool;
        // 进场：目标进度设为 1。若上一次关闭动画未播完就重新打开，retarget 会从眼下 progress
        // 平滑续接到 1（不跳变）；若已完全关闭（progress=0）则从头淡入。
        self.modal_anim.retarget(1.0);

        // 如果是编辑现有工具，预填表单
        if let Some(idx) = tool_idx {
            if let Some(tool) = self.config.tools.get(idx) {
                self.edit_name_input
                    .update(cx, |s, cx| s.set_value(tool.name.clone(), window, cx));
                self.edit_dir_input.update(cx, |s, cx| {
                    s.set_value(tool.install_dir.to_string_lossy().to_string(), window, cx)
                });

                // 预填源类型和仓库URL
                match &tool.source {
                    crate::core::models::UpdateSource::GitHub { owner, repo } => {
                        let url = format!("https://github.com/{}/{}", owner, repo);
                        self.edit_repo_input
                            .update(cx, |s, cx| s.set_value(url, window, cx));
                    }
                    crate::core::models::UpdateSource::Gitee { owner, repo } => {
                        let url = format!("https://gitee.com/{}/{}", owner, repo);
                        self.edit_repo_input
                            .update(cx, |s, cx| s.set_value(url, window, cx));
                    }
                    crate::core::models::UpdateSource::GitLab { host, project } => {
                        let url = format!("https://{}/{}", host, project);
                        self.edit_repo_input
                            .update(cx, |s, cx| s.set_value(url, window, cx));
                    }
                    crate::core::models::UpdateSource::Website { url, .. } => {
                        self.edit_repo_input
                            .update(cx, |s, cx| s.set_value(url.clone(), window, cx));
                    }
                    crate::core::models::UpdateSource::Manual => {
                        self.edit_repo_input
                            .update(cx, |s, cx| s.set_value("", window, cx));
                    }
                }

                // 预填资源匹配规则
                if let Some(pattern) = &tool.asset_pattern {
                    self.edit_pattern_input
                        .update(cx, |s, cx| s.set_value(pattern.clone(), window, cx));
                } else {
                    self.edit_pattern_input
                        .update(cx, |s, cx| s.set_value("", window, cx));
                }

                // 预填目标程序选择
                self.edit_entry_selected = tool.entry.clone();
            }
        } else {
            // 添加新工具，清空表单
            self.edit_name_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.edit_dir_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.edit_repo_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.edit_pattern_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.edit_entry_selected = None;
        }

        cx.notify();
    }

    /// 请求关闭当前模态（编辑工具 / 目录表单共用）：把动画目标设为 0（淡出 + 下沉），**不立即卸载**。
    ///
    /// 逐帧驱动下，卸载时机由 `render_active_modal` 在 `progress` 落到 0（出场播完）时决定——无需
    /// 定时器、无需 seq 防竞态：中途若再点开，`open_edit_modal` / `open_dir_form` 把 target 改回 1，
    /// progress 从眼下位置平滑回弹，天然续接。`cx.notify()` 触发一次渲染，由它发起后续 `request_animation_frame`。
    fn request_close_edit_modal(&mut self, cx: &mut Context<Self>) {
        self.modal_anim.retarget(0.0);
        cx.notify();
    }

    /// 自定义标题栏（对齐 my.html `.titlebar`：win-mark + 应用名 + 窗口控制三键）。
    ///
    /// 没用内置 `TitleBar`：它的 `WindowControls` 把每个控制键写死成 34×34 方块、
    /// 无宽度旋钮，而 my.html 的 caption 键是 46px 宽。所以这里自绘——但**保留原生行为**：
    /// 在 Windows 上给元素打 `window_control_area(...)` 标记后，命中区由系统接管（最小化/
    /// 最大化/关闭由窗口管理器触发，无需 click handler，见内置组件注释）；拖拽区打
    /// `WindowControlArea::Drag`。同时挂 click handler 兜底非 Windows 平台。
    /// 三键图标走 `icons/window-*.svg`（已在 `assets.rs` 补齐，否则渲染空白）。
    fn render_title_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mark_bg = theme.secondary;
        let mark_border = theme.table_row_border;
        let muted = theme.muted_foreground;
        let bar_bg = theme.title_bar;
        let bar_border = theme.title_bar_border;
        // 提前取出 owned 色值：`cx.theme()` 的引用会借住 cx，若被闭包捕获会与下面
        // `key(..., cx)` 的可变借用冲突（E0502），故先拷成 Hsla 再丢开 theme。
        let danger = theme.danger;
        let danger_fg = theme.danger_foreground;
        let secondary_hover = theme.secondary_hover;
        let foreground = theme.foreground;
        let is_maximized = window.is_maximized();

        // 单个控制键：比内置 34px 略窄于 my.html 的 46px——取 42px 折中（用户要求“稍小一点”）。
        let key = |id: &'static str,
                   icon: &'static str,
                   area: WindowControlArea,
                   is_close: bool,
                   cx: &mut Context<Self>| {
            let hover_bg = if is_close { danger } else { secondary_hover };
            let hover_fg = if is_close { danger_fg } else { foreground };
            div()
                .id(id)
                .w(px(42.))
                .h_full()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .text_color(muted)
                .window_control_area(area)
                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                .child(Icon::empty().path(icon).size(px(style::dims::ICON_SM)))
                .on_click(cx.listener(move |_this, _ev, window, _cx| {
                    // 非 Windows 兜底；Windows 上原生命中区已处理（这里再调一次也无害）。
                    match area {
                        WindowControlArea::Min => window.minimize_window(),
                        WindowControlArea::Max => window.zoom_window(),
                        WindowControlArea::Close => window.remove_window(),
                        WindowControlArea::Drag => {}
                    }
                }))
        };

        h_flex()
            .flex_shrink_0()
            .h(px(TITLE_BAR_H))
            .w_full()
            .items_center()
            .bg(bar_bg)
            .border_b_1()
            .border_color(bar_border)
            // 左侧拖拽区：win-mark + 应用名；整条打 Drag 命中区，支持拖动 + 双击最大化。
            .child(
                h_flex()
                    .id("titlebar-drag")
                    .flex_1()
                    .h_full()
                    .items_center()
                    .gap_2()
                    .pl(px(12.))
                    .window_control_area(WindowControlArea::Drag)
                    .on_double_click(|_ev, window, _cx| window.zoom_window())
                    .child(
                        // win-mark：18×18 圆角小块，承载 box 图标（my.html `.win-mark`）。
                        div()
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(style::radius::SM))
                            .bg(mark_bg)
                            .border_1()
                            .border_color(mark_border)
                            .text_color(muted)
                            .child(
                                Icon::empty()
                                    .path("icons/box.svg")
                                    .size(px(style::dims::ICON_2XS)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(style::font::PX_12_5))
                            .font_weight(FontWeight::MEDIUM)
                            .child("aForager"),
                    ),
            )
            // 右侧三键：最小化 / 最大化（最大化时换还原图标）/ 关闭。
            .child(
                h_flex()
                    .h_full()
                    .flex_shrink_0()
                    .child(key(
                        "win-min",
                        "icons/window-minimize.svg",
                        WindowControlArea::Min,
                        false,
                        cx,
                    ))
                    .child(key(
                        "win-max",
                        if is_maximized {
                            "icons/window-restore.svg"
                        } else {
                            "icons/window-maximize.svg"
                        },
                        WindowControlArea::Max,
                        false,
                        cx,
                    ))
                    .child(key(
                        "win-close",
                        "icons/window-close.svg",
                        WindowControlArea::Close,
                        true,
                        cx,
                    )),
            )
    }

    /// gpui-component Dialog 打开时叠在所有层之上的透明标题栏拖拽条。
    ///
    /// 自绘编辑模态已经把“视觉压暗层”和“鼠标拦截层”拆开，不需要这层兜底；库 Dialog 的遮罩在
    /// gpui-component 内部，当前无法在这里拆层，只能在最上方补一条 Drag 命中区恢复拖窗。
    ///
    /// 注意：这层只在 `window.has_active_dialog(cx)` 时挂载；自绘添加/编辑工具模态不走它。
    fn render_dialog_titlebar_drag(&self) -> impl IntoElement {
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(TITLE_BAR_H))
            .window_control_area(WindowControlArea::Drag)
    }

    /// 左侧图标导航栏（窄竖栏：Logo 块 + 图标在上、文字在下的居中条目 + 滑动高亮）。
    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let sidebar_bg = theme.sidebar;
        let sidebar_border = theme.sidebar_border;
        let logo_bg = theme.primary;
        let logo_fg = theme.primary_foreground;
        let accent = theme.sidebar_accent;
        let update_count = self.count_updates_available(cx);

        // 高亮 pill：从「起点页」slot 滑到「当前页」slot。
        let from_y = self.nav_anim_from.nav_slot() as f32 * NAV_STRIDE;
        let to_y = self.current_page.nav_slot() as f32 * NAV_STRIDE;
        let pill = div()
            .absolute()
            .left_0()
            .right_0()
            .h(px(style::dims::NAV_ITEM_H))
            .rounded(theme.radius_lg)
            .bg(accent)
            .with_animation(
                ("nav-pill", self.nav_anim_seq),
                Animation::new(style::motion::dur::NAV_PILL).with_easing(ease_in_out),
                move |this, delta| this.top(px(from_y + (to_y - from_y) * delta)),
            );

        v_flex()
            .h_full()
            .w(px(style::dims::RAIL_W))
            .flex_shrink_0()
            .items_center()
            .gap(px(style::dims::LOGO_NAV_GAP))
            .py_4()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(sidebar_border)
            // Logo 块：深色圆角方块 + 反色图标。
            .child(
                div()
                    .size(px(style::dims::LOGO_BOX))
                    .rounded(px(style::radius::XL))
                    .bg(logo_bg)
                    .text_color(logo_fg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::empty()
                            .path("icons/logo.svg")
                            .size(px(style::dims::ICON_LOGO))
                            .text_color(logo_fg),
                    ),
            )
            // 导航区：相对定位容器，pill 在底层，条目在其上。
            .child(
                v_flex()
                    .relative()
                    .w(px(style::dims::NAV_ITEM_W))
                    .gap(px(style::dims::NAV_GAP))
                    .child(pill)
                    .child(self.nav_item(Page::Tools, "icons/home.svg", "工具", update_count, cx))
                    .child(self.nav_item(Page::Library, "icons/library.svg", "库", 0, cx))
                    .child(self.nav_item(Page::Settings, "icons/settings.svg", "设置", 0, cx))
                    .child(self.nav_item(Page::About, "icons/info.svg", "关于", 0, cx)),
            )
    }

    /// 单个导航条目：图标在上、文字在下，居中；选中时整块圆角高亮。
    fn nav_item(
        &self,
        page: Page,
        icon_path: &'static str,
        label: &'static str,
        badge_count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.current_page == page;
        let theme = cx.theme();
        let accent = theme.sidebar_accent;
        let idle_fg = theme.sidebar_foreground;
        // 选中态不再加粗/变色：文字图标一律用 idle_fg 常规字重，选中仅靠底层滑动 pill
        // 背景区分（pill 仍在）。hover 底色（accent 半透明）仍只对非选中项生效。
        let fg = idle_fg;

        // 背景高亮由底层滑动 pill 负责，所以这里 `relative()` 抬到 pill 之上，且自身不画背景。
        v_flex()
            .id(label)
            .relative()
            .w_full()
            .h(px(style::dims::NAV_ITEM_H))
            .items_center()
            .justify_center()
            .gap_1()
            .rounded(theme.radius_lg)
            .cursor_pointer()
            .text_color(fg)
            .when(!active, |this| this.hover(|h| h.bg(accent.opacity(0.25))))
            // 图标。
            .child(
                Icon::empty()
                    .path(icon_path)
                    .size(px(style::dims::ICON_NAV))
                    .text_color(fg),
            )
            .child(div().text_size(px(style::font::PX_12_5)).child(label))
            // 角标（外形随 `config.badge_style` 切换：sat 卫星浮标 / square 方形 / dot 圆点，
            // 对齐 my.html `html[data-badge=...] .badge`）。navitem 已 relative()，角标 absolute
            // 直接挂这里相对整格定位。白字浮在 info 蓝上、不随主题翻转，用 `gpui::white()`。
            // dot 不显数字；sat/square 显数字。border 用 sidebar 底色模拟「切口」。
            .when(badge_count > 0, |this| {
                let badge_style = self.config.badge_style.as_deref().unwrap_or("sat");
                let metrics = style::nav_badge::metrics(badge_style);
                this.child(
                    div()
                        .absolute()
                        .top(px(metrics.top))
                        .right(px(metrics.right))
                        .size(px(metrics.size))
                        .rounded(px(metrics.radius))
                        .bg(theme.info)
                        .border_2()
                        .border_color(theme.sidebar)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(style::font::PX_10))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui::white())
                        .when(metrics.show_num, |b| {
                            // 数字居中：仅靠 flex 的 items_center/justify_center 让 line_height(1.) 收紧
                            // 的文本盒在角标里几何居中即可，不再做手写垂直补偿。
                            //
                            // 历史教训：先前为「光学居中」叠过 -0.5px、-1px 的 .top()，都偏上——
                            // 因为 Windows 下 SUBPIXEL_VARIANTS_Y=1，paint_glyph 把字形 y `floor` 到整数
                            // 设备像素，任何 <1px 的位移要么被吃掉、要么被放大成整像素，凭字体度量估的
                            // 亚像素偏移在这里不可控。直接交给 flex 几何居中最稳，跨像素取整也稳定。
                            // line_height(1.) 对齐 gpui-component 自带 Badge 写法(盒收紧到字号本身)。
                            b.line_height(relative(1.))
                                .child(SharedString::from(badge_count.to_string()))
                        }),
                )
            })
            .on_click(cx.listener(move |this, _ev, _window, cx| {
                this.switch_page(page, cx);
            }))
    }

    fn render_tools_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        v_flex()
            .size_full()
            // 工具栏：添加工具（切换内联面板）+ 批量操作。
            .child(
                h_flex()
                    .gap_2()
                    .px(px(16.))
                    .py(px(12.))
                    .items_center()
                    .child(
                        // my.html `.btn.primary`（py7/px13/13px）。自绘 btn 字号独立可控、
                        // 不踩变体前景被 refine 覆盖的坑（详见 ui::btn 模块头注）。
                        btn("add-tool-modal")
                            .primary()
                            .icon("icons/plus.svg")
                            .label("添加工具")
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.open_edit_modal(None, window, cx)
                            })),
                    )
                    .child(
                        btn("check-all")
                            .icon("icons/refresh.svg")
                            .label("全部检查")
                            .on_click(
                                cx.listener(|this, _ev, window, cx| this.check_all(window, cx)),
                            ),
                    )
                    .child(
                        btn("update-all").label("更新全部").on_click(
                            cx.listener(|this, _ev, window, cx| this.update_all(window, cx)),
                        ),
                    )
                    // 右侧：明暗主题切换（图标随当前模式：暗→太阳，亮→月亮）。
                    .child(div().flex_1())
                    .child(
                        // G-004: 主题切换改为 30x30 图标按钮
                        div()
                            .id("theme-toggle")
                            .w(px(style::dims::CONTROL_MD))
                            .h(px(style::dims::CONTROL_MD))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(style::radius::MD))
                            .cursor_pointer()
                            .hover(|s| s.bg(cx.theme().secondary))
                            .child(
                                Icon::empty()
                                    .path(if cx.theme().is_dark() {
                                        "icons/sun.svg"
                                    } else {
                                        "icons/moon.svg"
                                    })
                                    .size(px(style::dims::ICON_SM)),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, window, cx| this.toggle_theme(window, cx)),
                            ),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    // 路线 B：自绘 div 表格（替代 gpui-component `Table`），经 TableState 渲染
                    // 以保留行内动作的 `cx.listener` 接线。表格包进独立 view 后可缓存，
                    // 弹卡滑动动画每帧重渲染 AppView 时不会再拖着整张表重建。
                    AnyView::from(self.table_host.clone())
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
    }

    fn render_settings_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // V-001: 走主题 token，不再硬编码灰；说明=muted、空态=faint（第三级弱灰）。
        let muted = cx.theme().muted_foreground;
        let faint = style::faint(cx.theme());
        // my.html `.page`：padding 18/22/24 + 纵向滚动；`.page-title` 23/600；`.page-sub` 12.5 muted。
        page_shell()
            .child(page_title("设置"))
            .child(page_sub(
                "应用级偏好；与「库」「工具页右上角主题键」分工。",
                muted,
            ))
            // 下载镜像 section（sec-h 16/600 + sec-d 12.5 muted + 输入框）。
            .child(
                page_section()
                    .child(sec_h("下载镜像"))
                    .child(sec_d(
                        "填写镜像前缀（如 https://ghproxy.com/），留空直接从 GitHub 下载。",
                        muted,
                    ))
                    .child(div().w(px(380.)).child(spec_input(&self.mirror_input))),
            )
            // 默认安装目录 section（280px 选择器；无目录时 faint 空态）。
            .child(
                page_section()
                    .child(sec_h("默认安装目录"))
                    .child(sec_d(
                        "从「库」里选择，作为添加新工具时的默认解压目录。",
                        muted,
                    ))
                    .child(if self.config.install_dirs.is_empty() {
                        div()
                            .text_size(px(style::font::PX_12_5))
                            .text_color(faint)
                            .child("（暂无目录，请先到「库」页面添加）")
                            .into_any_element()
                    } else {
                        self.render_default_dir_select(cx).into_any_element()
                    }),
            )
            // 时区 section（自绘 set-select；my.html `.set-select`，「跟随系统」后接分隔线）。
            .child(
                page_section()
                    .child(sec_h("时区"))
                    .child(sec_d(
                        "「探测时间」等绝对时间按此时区显示；只影响展示，不影响检查逻辑。默认跟随系统。",
                        muted,
                    ))
                    .child(self.render_timezone_select(cx)),
            )
            // 侧栏角标样式 section（esrc 段控，点击即时切换并持久化）。
            .child(
                page_section()
                    .child(sec_h("侧栏角标样式"))
                    .child(sec_d(
                        "「工具」导航上「有几个可更新」的角标外形：卫星浮标显示数量、最显眼；方形角标呼应图标几何；圆点只提示有无、最克制。",
                        muted,
                    ))
                    .child(self.badge_seg(cx)),
            )
            // 保存按钮。
            .child(
                page_section().child(
                    h_flex().gap_2().child(
                        btn("save-settings")
                            .primary()
                            .icon("icons/save.svg")
                            .label("保存设置")
                            .on_click(
                                cx.listener(|this, _ev, window, cx| this.save_settings(window, cx)),
                            ),
                    ),
                ),
            )
            // 底部 page-note（faint 11）：auto_check 是已定义未实现的占位，主题切换另在工具页。
            .child(page_note(
                "注：自动检查功能暂未实现；主题切换在工具页右上角。",
                faint,
            ))
    }

    fn render_library_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let faint = style::faint(theme);
        let border = theme.border;
        let row_border = theme.table_row_border;
        let hover_bg = theme.table_hover;
        let ico_bg = theme.secondary;

        // 目录列表区：对齐 my.html `.dirlist`——外层 1px 框 + r-lg 圆角 + overflow hidden；
        // 每行 `.dirrow`（首行无上边框，其余 border-top 分隔，hover 底）。空态用虚线框占位。
        let body: AnyElement = if self.config.install_dirs.is_empty() {
            // `.dir-empty`：虚线框 + 居中 faint 文案。
            div()
                .py(px(34.))
                .px(px(20.))
                .rounded(px(style::radius::LG))
                .border_1()
                .border_dashed()
                .border_color(border)
                .text_center()
                .text_color(faint)
                .child("还没有目录，点右上「添加目录」建一个吧。")
                .into_any_element()
        } else {
            let mut list = v_flex()
                .rounded(px(style::radius::LG))
                .border_1()
                .border_color(border)
                .overflow_hidden();
            for (ix, d) in self.config.install_dirs.iter().enumerate() {
                let name = SharedString::from(d.name.clone());
                let path = SharedString::from(d.path.to_string_lossy().to_string());
                let desc = d.description.clone();
                // `.dirrow`：gap 14、padding 12/15、items center；非首行加 border-top。
                let mut dbody = v_flex().flex_1().min_w_0().child(
                    // `.dpath`：mono 12 muted，省略号（单行不换行）。
                    div()
                        .font_family("monospace")
                        .text_size(px(style::font::PX_12_5))
                        .text_color(muted)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(path),
                );
                if !desc.is_empty() {
                    // `.ddesc`：11 faint，间距 2。
                    dbody = dbody.child(
                        div()
                            .mt(px(2.))
                            .text_size(px(style::font::PX_11))
                            .text_color(faint)
                            .child(SharedString::from(desc)),
                    );
                }
                let row =
                    h_flex()
                        .items_center()
                        .gap(px(14.))
                        .py(px(12.))
                        .px(px(15.))
                        .when(ix > 0, |r| r.border_t_1().border_color(row_border))
                        .hover(move |s| s.bg(hover_bg))
                        // `.dname`：140px 固定 + dico 文件夹图标块（26×26 r-sm secondary 底 + 1px row-border）+ 名称 13/600。
                        .child(
                            h_flex()
                                .w(px(140.))
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(style::font::STRONG))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(
                                    div()
                                        .size(px(26.))
                                        .flex_shrink_0()
                                        .rounded(px(style::radius::SM))
                                        .bg(ico_bg)
                                        .border_1()
                                        .border_color(row_border)
                                        .text_color(muted)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            Icon::empty()
                                                .path("icons/folder.svg")
                                                .size(px(style::dims::ICON_SM)),
                                        ),
                                )
                                .child(name),
                        )
                        .child(dbody)
                        // `.dacts`：编辑（描边默认变体 + 铅笔）+ 删除（danger 变体 + 垃圾桶），
                        // gap 6 对齐 my.html。静止态即带边框/红字，affordance 明确（弃旧 ghost 纯文字，
                        // 见 [[btn-self-drawn]] danger 变体）；图标走 ICONS 表既有 edit/trash。
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap(px(6.))
                                .child(
                                    btn(("edit-dir", ix))
                                        .sm()
                                        .icon("icons/edit.svg")
                                        .label("编辑")
                                        .on_click(cx.listener(move |this, _ev, window, cx| {
                                            this.open_dir_form(Some(ix), window, cx)
                                        })),
                                )
                                .child(
                                    btn(("del-dir", ix))
                                        .danger()
                                        .sm()
                                        .icon("icons/trash.svg")
                                        .label("删除")
                                        .on_click(cx.listener(move |this, _ev, window, cx| {
                                            this.remove_library_dir(ix, window, cx)
                                        })),
                                ),
                        );
                list = list.child(row);
            }
            list.into_any_element()
        };

        // `.page-head`：标题/副标题在左，spacer，添加目录按钮在右。
        page_shell()
            .child(
                h_flex()
                    .items_start()
                    .gap(px(12.))
                    .mb(px(18.))
                    .child(
                        v_flex()
                            .child(page_title("目录库"))
                            // page-head 内副标题去掉底距（my.html line 635 `margin-bottom:0`），
                            // 否则共享 page_sub 的 mb18 会把 page-head 撑高。
                            .child(
                                page_sub(
                                    "定义多组命名安装目录；添加工具、设置默认目录时可直接选择。",
                                    muted,
                                )
                                .mb_0(),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        btn("add-dir").primary().icon("icons/plus.svg").label("添加目录").on_click(
                            cx.listener(|this, _ev, window, cx| {
                                this.open_dir_form(None, window, cx)
                            }),
                        ),
                    ),
            )
            .child(body)
            // `.page-note`：faint 11，说明删除目录不影响已添加工具。
            .child(page_note(
                "删除目录不影响已添加的工具（工具各自记录自己的安装目录）；这里只是给新工具 / 默认目录提供命名选项。",
                faint,
            ))
    }

    fn render_about_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let fg = theme.foreground;
        let info = theme.info;
        // 平台信息（首次缺失已自动探测；此处展示 + 提供重新探测）。
        let p = self.config.platform.clone();
        let platform_rows = {
            let os = p
                .as_ref()
                .map(|p| p.os_display.clone())
                .filter(|s| !s.is_empty())
                .or_else(|| p.as_ref().map(|p| p.os.clone()))
                .unwrap_or_else(|| "—".into());
            let arch = p
                .as_ref()
                .map(|p| p.arch.clone())
                .unwrap_or_else(|| "—".into());
            let level = p
                .as_ref()
                .and_then(|p| p.amd64_level)
                .map(|l| format!("v{l}"))
                .unwrap_or_else(|| "—".into());
            // my.html `.dl{max-width:560px}`：描述表锁 560 宽，不随页面拉满。
            div().max_w(px(style::dims::DL_MAX_W)).child(
                DescriptionList::new()
                    .columns(1)
                    .label_width(px(96.))
                    .child(DescriptionItem::new("系统").value(os))
                    .child(DescriptionItem::new("架构").value(arch))
                    .child(DescriptionItem::new("微架构").value(level)),
            )
        };

        // 依赖致谢条目（mono 包名 + muted 描述），对齐 my.html `.credit`（cn min 118 / cd 12.5）。
        let credits = [
            ("gpui", "GPU 加速的 UI 框架"),
            ("gpui-component", "UI 组件库"),
            ("ureq", "HTTP 客户端"),
            ("serde", "序列化框架"),
            ("smol", "异步运行时"),
        ];

        // my.html `.page`：title 23/600 + about-tag 13 muted（最大宽 620）。
        page_shell()
            .child(page_title("关于 aForager"))
            .child(
                div()
                    .mb(px(22.))
                    .max_w(px(620.))
                    .text_size(px(style::font::STRONG))
                    .text_color(muted)
                    .line_height(relative(1.6))
                    .child(
                        "一个用于管理无自动更新功能的小工具的 GUI 应用。检测最新 release → \
                         下载平台匹配的资源 → 解压到目标目录。",
                    ),
            )
            // 平台信息 section（sec-h + sec-d + 描述表 + 重新探测）。
            .child(
                page_section()
                    .child(sec_h("平台信息"))
                    .child(sec_d(
                        "首次运行已自动探测；更换硬件 / 系统后可手动重新探测。",
                        muted,
                    ))
                    .child(platform_rows)
                    .child(
                        // 外壳用 h_flex（flex 容器）而非 div（Display::Block）：block
                        // 会把无显式宽度的按钮横向撑满父宽，flex 下 btn 的 flex_shrink_0
                        // 才生效、收缩到内容宽度。见记忆 gpui-block-cell-stretches-child。
                        h_flex().mt(px(12.)).child(
                            btn("redetect-platform")
                                .sm()
                                .icon("icons/rotate.svg")
                                .label("重新探测")
                                .on_click(
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.redetect_platform(cx)
                                    }),
                                ),
                        ),
                    ),
            )
            // 版本信息 section（补 my.html 缺失的独立标题 + 描述表）。
            .child(
                page_section().child(sec_h("版本信息")).child(
                    // `.dl{max-width:560px}`：描述表上限 560px，别铺满整页。
                    div().max_w(px(style::dims::DL_MAX_W)).child(
                        DescriptionList::new()
                            .columns(1)
                            .label_width(px(96.))
                            .child(DescriptionItem::new("版本").value(env!("CARGO_PKG_VERSION")))
                            .child(
                                DescriptionItem::new("仓库").value(
                                    // my.html `.dl .di .dd a`：info 色、无下划线、
                                    // 前置外链图标 + 文字，gap 5px，可点击打开仓库。
                                    h_flex()
                                        .id("repo-link")
                                        .gap(px(5.))
                                        .items_center()
                                        .cursor_pointer()
                                        .text_color(info)
                                        .child(
                                            Icon::empty()
                                                .path("icons/ext.svg")
                                                .size(px(style::dims::ICON_XS)),
                                        )
                                        .child("GitHub")
                                        .on_click(|_ev, _window, cx| {
                                            cx.open_url("https://github.com/yourusername/aForager");
                                        })
                                        .into_any_element(),
                                ),
                            )
                            .child(
                                DescriptionItem::new("技术栈")
                                    .value("Rust • gpui 0.2.2 • gpui-component 0.5.1"),
                            ),
                    ),
                ),
            )
            // 依赖致谢 section（`.credits`/`.credit` 双列：mono 包名 + muted 描述）。
            .child(
                page_section()
                    .child(sec_h("依赖致谢"))
                    .child(credits.into_iter().fold(
                        v_flex().gap(px(7.)).mt(px(2.)),
                        |list, (name, desc)| {
                            list.child(
                                h_flex()
                                    .items_baseline()
                                    .gap(px(9.))
                                    .child(
                                        div()
                                            .min_w(px(118.))
                                            .flex_shrink_0()
                                            .font_family("monospace")
                                            .text_size(px(style::font::STRONG))
                                            .text_color(fg)
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(style::font::PX_12_5))
                                            .text_color(muted)
                                            .child(desc),
                                    ),
                            )
                        },
                    )),
            )
    }
}

// ============================================================================
// 整页内容（库 / 设置 / 关于）的版式 helper —— 把 my.html `.page` / `.page-title` /
// `.page-sub` / `.sec` / `.sec-h` / `.sec-d` / `.page-note` 钉成一套可复用写法，
// 三页统一从这里取，避免各页即兴写字号/间距导致漂移。
// ============================================================================

/// `.page`：纵向滚动的整页外壳，padding 18/22/24（上/左右/下）。
fn page_shell() -> gpui::Stateful<Div> {
    v_flex()
        .id("page-shell")
        .size_full()
        .min_h_0()
        .pt(px(18.))
        .px(px(22.))
        .pb(px(24.))
        .overflow_y_scroll()
}

/// `.sec`：整页内的一个区块，块间下边距 24。
fn page_section() -> Div {
    v_flex().mb(px(24.))
}

/// `.page-title`：23px / 600 / letter-spacing -.02em。
fn page_title(text: &'static str) -> Div {
    div()
        .mb(px(4.))
        .text_size(px(style::font::PAGE_TITLE))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// `.page-sub`：12.5px muted，行高 1.55，下边距 18。
fn page_sub(text: &'static str, muted: gpui::Hsla) -> Div {
    div()
        .mb(px(18.))
        .text_size(px(style::font::PX_12_5))
        .text_color(muted)
        .line_height(relative(1.55))
        .child(text)
}

/// `.sec-h`：16px / 600 / letter-spacing -.01em，下边距 4。
fn sec_h(text: &'static str) -> Div {
    div()
        .mb(px(4.))
        .text_size(px(style::font::SEC_H))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// `.sec-d`：12.5px muted，行高 1.5，下边距 10。
fn sec_d(text: &'static str, muted: gpui::Hsla) -> Div {
    div()
        .mb(px(10.))
        .text_size(px(style::font::PX_12_5))
        .text_color(muted)
        .line_height(relative(1.5))
        .child(text)
}

/// `.page-note`：11px faint，行高 1.5，上边距 18（页尾说明 / 占位提示）。
fn page_note(text: &'static str, faint: gpui::Hsla) -> Div {
    div()
        .mt(px(18.))
        .text_size(px(style::font::PX_11))
        .text_color(faint)
        .line_height(relative(1.5))
        .child(text)
}

/// 内联展开面板：把 `content` 包进一个会「展开 + 淡入」的容器。
///
/// `seq` 作为动画 id 的一部分——每次面板打开时让调用方 +1，使动画从头重播
/// （`with_animation` 用 ElementId 缓存进度，同 id 不会重放）。`max_h` 是内容
/// 高度上限的估值：展开过程中按 `delta` 比例约束高度并裁剪溢出，营造「撑开」感；
/// 最后一帧（`delta` 收敛到 1）放开高度约束改用自然高度，避免估值偏差导致裁切或留白。
fn collapsible(seq: usize, max_h: f32, content: AnyElement) -> impl IntoElement {
    div().child(content).with_animation(
        ("collapsible", seq),
        Animation::new(style::motion::dur::COLLAPSE).with_easing(style::motion::ease_primary()),
        move |this, delta| {
            let this = this.opacity(delta);
            if delta >= 0.999 {
                // 收敛：自然高度，不裁剪。
                this
            } else {
                this.h(px(max_h * delta)).overflow_hidden()
            }
        },
    )
}

/// 旋转的 chevron 图标（exe 下拉头 / 高级折叠头）。
///
/// 对齐 my.html `.chev transition:transform .2s`：展开转到 180°、收起转回 0°。
/// gpui-component `Icon::rotate` 是绕中心真旋转（`Transformation::rotate`）；这里包一个 `Div`，
/// animator 每帧按 `delta` 重建 Icon 设**绝对**角度（不叠加——每帧从缓存的空 div 重建一个子元素），
/// `seq` 作为 id 触发重播（E-010/E-020 原 TODO 的「复杂 ID 管理」之解）。
///
/// `seq==0`（首帧、从未 toggle）时不做动画，直接静态渲染到位角度，避免首次挂载从反方向「自旋」。
fn chev_rotating(key: &'static str, seq: usize, expanded: bool, color: Hsla) -> AnyElement {
    use std::f32::consts::PI;
    let icon = move |angle: f32| {
        Icon::empty()
            .path("icons/chevron-down.svg")
            .size(px(style::dims::ICON_SM))
            .text_color(color)
            .rotate(radians(angle))
    };
    if seq == 0 {
        // 静态到位（收起 0° / 展开 180°），无动画。
        let rest = if expanded { PI } else { 0. };
        return div().child(icon(rest)).into_any_element();
    }
    // 展开：0→π；收起：π→0。每帧绝对角度，避免 Icon::rotate 叠加累积。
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

/// 底部居中 toast（自绘，对齐 my.html `.toast`）。
///
/// 视觉：`primary` 底 + `primary_foreground` 字、12.5px、padding 9/16、药丸（radius 20）、
/// `shadow_md`；左侧加语义小图标（底色不分 kind，靠图标区分，保留信息层级）。
/// 进场：`dur::TOAST` opacity 0→1 + 从下方 `offset::TOAST` 上移到位，`ease_primary()`，
/// id 含 `seq` 每次推送重播。出场为瞬时（无 CSS transition；与 qtip 出场降级同类，登记差异）。
fn render_toast(toast: &ToastMsg, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let seq = toast.seq;
    let pill = h_flex()
        .items_center()
        .gap_2()
        .px(px(16.))
        .py(px(9.))
        .rounded_full()
        .bg(theme.primary)
        .text_color(theme.primary_foreground)
        .text_size(px(style::font::PX_12_5))
        .shadow_md()
        .child(
            Icon::empty()
                .path(toast.kind.icon())
                .size(px(style::dims::ICON_XS))
                .text_color(theme.primary_foreground),
        )
        .child(toast.text.clone());

    // 底部居中：父层占满宽、`justify_center`，底边 18px（对齐 my.html `.toast bottom:18px`）。
    // gpui 无 `translateX(-50%)`，用居中父容器替代。子层 `with_animation` 做进场上移 + 淡入。
    div()
        .absolute()
        .bottom(px(18.))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(pill.with_animation(
            ("toast-in", seq),
            Animation::new(style::motion::dur::TOAST).with_easing(style::motion::ease_primary()),
            |this, delta| {
                // pill 是居中 flex 子项（非 absolute），位移用 relative + top：进场从下方
                // offset::TOAST 上移到位（top 由 +offset 收敛到 0）。spring 的轻微 overshoot
                // 让 toast「弹一下冒出来」，比纯减速更有存在感。
                // ⚠️ spring 放进闭包算位移（spring_value），easing 用 ease_primary（输出 ∈[0,1]）——
                // 否则触发 gpui easing 的 debug_assert(delta∈[0,1]) 而 panic。
                // 只 spring 滑入、不做 opacity（深底药丸淡入会与背后浅内容混合褪色，同模态对话框修复）。
                let s = style::motion::spring_value(delta);
                this.relative()
                    .top(px((1.0 - s) * style::motion::offset::TOAST))
            },
        ))
        .into_any_element()
}

/// 模态关闭回调类型 —— 头部关闭叉的点击处理。由调用方预先 `cx.listener(...)` 绑定后装箱传入
/// （`modal_shell` 是自由函数、不持 `&mut Context`，故回调须装箱）。抽成别名以免复杂类型散落。
type ModalCloseHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// 通用居中模态外壳 —— 把「全窗压暗层 + 标题栏避让的鼠标拦截层 + 三段式卡片（头/可滚动表单/底）
/// + 进出场动画包络」收成一个可复用单元，供编辑工具、添加/编辑目录等所有居中模态共用。
///
/// **职责切分**：本壳只管外层 chrome（遮罩、避让、卡片骨架、`MODAL_PAD` 留白、动画 opacity/位移/
/// scrim）；调用方只提供与具体内容相关的部分——标题、宽度、可选的头部附加元素（如来源 chip）、
/// 表单 body、底部按钮 footer、关闭回调。这样「模态长什么样」是单一真相源，新模态零成本接入。
///
/// **为什么回调用 `Box<dyn Fn>` 而非 `&mut Context`**：本壳是自由函数、不持有 `&mut Context<AppView>`
/// （与 `btn()`/`scroll_form` 同层）。头部关闭叉的点击回调由调用方预先 `cx.listener(...)` 绑定好、
/// 装箱传入，壳内只负责挂到 `on_click`。footer 里各按钮的回调同理由调用方在构造 footer 时绑好。
///
/// `width`：卡片宽度（编辑工具与目录表单当前都传 `MODAL_W`，参数保留以备未来分化）。
/// `visual`：当前帧动画值（`card_opacity`/`card_dy`/`scrim_alpha`），由调用方先 `modal_visual()` 算好。
#[allow(clippy::too_many_arguments)]
fn modal_shell(
    title: SharedString,
    width: f32,
    header_extra: Option<AnyElement>,
    body: AnyElement,
    footer: AnyElement,
    visual: ModalVisual,
    on_close: ModalCloseHandler,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let bg = theme.background;
    let border = theme.border;
    let radius_lg = theme.radius_lg;
    let overlay = theme.overlay;
    let hover_bg = theme.secondary;

    // 外壳承载两层：①全窗纯视觉压暗层（只绘制、不接管鼠标，标题栏与内容区同步变暗）；
    // ②从标题栏下方起的鼠标拦截层（避开标题栏，让标题栏拖窗命中路径保持原样）。
    div()
        .absolute()
        .inset_0()
        // ① 全窗纯视觉压暗层。
        .child(
            div()
                .absolute()
                .inset_0()
                .bg(overlay.opacity(visual.scrim_alpha)),
        )
        // ② 鼠标拦截层 + 对话框容器。
        .child(
            div()
                .absolute()
                .inset_0()
                // 遮罩从标题栏下方起，避免把可拖动主窗口的标题栏命中区盖住。
                .top(px(TITLE_BAR_H))
                .flex()
                .items_center()
                .justify_center()
                // 不允许点遮罩（卡片外）关闭：模态须经 ✕ / 取消 显式关闭。遮罩仍吞掉 mouse_down，
                // 防止点击穿透到背后的表格/工具栏（空 handler 即拦截，不再调 close）。
                .on_mouse_down(MouseButton::Left, |_ev, _window, cx| {
                    cx.stop_propagation();
                })
                .child(
                    // 对话框本身即 flex 竖列：头部 / 可滚动表单 / 底部按钮三段。
                    // 关键：`max_h` 给整卡封顶，中段 `flex_1().min_h_0()`（在 scroll_form 内）才能在
                    // 内容超高时收缩并滚动；少了它卡片撑过 max_h、底部按钮被挤出窗口。
                    // 也不要用 `size_full()`：`h_full` 在只有 `max_h`（无定高）的父上无从解析。
                    v_flex()
                        .w(px(width))
                        .max_h(relative(0.84)) // E-003: 对齐 .edit-dlg max-height:84%
                        .bg(bg)
                        .rounded(radius_lg)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_ev, _window, cx| {
                            // gpui 空 handler 不自动阻断冒泡——必须显式 stop_propagation，否则点卡内
                            // 按钮的 mouse_down 会冒泡到遮罩、连带销毁模态，使 on_click 永不触发。
                            cx.stop_propagation();
                        })
                        // 头部：标题 + 可选附加元素（如来源 chip）+ 关闭叉。
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .justify_between()
                                .items_center()
                                .p(px(style::dims::MODAL_PAD))
                                .border_b_1()
                                .border_color(border)
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(style::font::SEC_H))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(title),
                                        )
                                        .children(header_extra),
                                )
                                .child(
                                    div()
                                        .id("modal-close")
                                        .size(px(style::dims::CONTROL_MD))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(style::radius::MD))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .child(
                                            Icon::empty()
                                                .path("icons/x.svg")
                                                .size(px(style::dims::ICON_SM)),
                                        )
                                        .on_click(on_close),
                                ),
                        )
                        // 滚动体：表单内容。`scroll_form` 统一负责「滚动 + 确定宽度基准」。
                        .child(scroll_form(width, body))
                        // 底部按钮区（始终贴卡底可见）。
                        .child(footer)
                        .opacity(visual.card_opacity)
                        .top(px(visual.card_dy))
                        .relative(),
                ),
        )
}

/// 可滚动表单壳 —— 把「纵向滚动区 + 给内容一个确定宽度基准」收成一个可复用单元。
///
/// **为什么要它**：`overflow_y_scrollbar`(`Scrollable`) 这层的宽度由父级 flex stretch 推导，
/// 而 taffy 把「stretch 推导出的宽」视作对子级**不确定**的尺寸基准 → 滚动区内任何百分比宽
/// （`w_full`=100%）都解析不出像素、退化成内容宽（输入框塌成窄方块的根因，详见 `spec_input`）。
/// 在滚动区内套一层**确定像素宽**的 wrapper 即打断该退化：内容回归 `w_full` 就能正确解析。
///
/// 职责切分：滚动行为 + 确定宽度基准归本壳；内容只管自己的布局（用 `w_full` 即可）。任何
/// 「定宽弹层里放可滚动长表单」都应走此壳，别再在内容根上手钉像素宽（那把容器的职责漏进内容、
/// 且每处都得记得钉，易漏）。`content_width` 取该弹层的确定宽（如编辑模态的 `MODAL_W`）。
fn scroll_form(content_width: f32, content: impl IntoElement) -> impl IntoElement {
    div()
        .flex_1()
        .min_h_0()
        .overflow_y_scrollbar()
        .overflow_x_hidden()
        // 内层确定像素宽 = 打断 stretch 退化的那个「可解基准」；内容在其内用 `w_full` 即满宽。
        .child(div().w(px(content_width)).child(content))
}

/// 构造一个对齐 `.einput` 规范的文本输入框（设计真相源见 `style::input_field`）。
///
/// gpui-component 0.5.1 的 `Input` 默认 `Size::Medium`：字号走 `text_sm` rem 档 + 写死
/// 20px 行高 + 写死 `h_8`(32px) 固定高。高度矮的根因是这对**写死值的组合**：固定高
/// 32px 减去库默认 py 8px×2 后，内容区只剩 16px < 20px 行高 → 文字被竖向裁切
/// （「高度低、看不见内容」的根因；注意 py=8 是库默认值，非我们引入，故病灶在固定高+行高而非内距）。
/// 这里在 `Styled` 链上覆盖库默认：
/// - `h_auto()` 撤掉固定高，让高度随「行高 + 上下内距」自然撑开（对齐设计无固定高）；
/// - `py/px` 对齐 8·11 内边距；`text_size(13)` 对齐设计字号；
/// - `line_height(1.25)` 让行高随输入框字号缩放，当前内容高约 13×1.25+8×2=32.25px。
///
/// 库 `Input::render` 先套默认再 `.refine_style(&self.style)`，故这些链式 `Styled`
/// 方法稳定覆盖库默认（不能改 `Size::Size` 走 `with_size`——那会落到更矮的 `h_6`/24px）。
///
/// **宽度刻意不在此处理，且别在这儿加 `w_full`**：库 `Input` 根 div 已是 `size_full`
/// （`w_full`=100%），再叠一个 100% 是写同值的 no-op、解决不了问题。真正决定输入框宽度的
/// 是**祖先链有没有确定宽度基准**：百分比宽要能算出像素，父链须一路可解；一旦中途只有
/// 「flex stretch 推导出的宽」（taffy 视作对子级**不确定**的基准），整条 `w_full` 链就解析
/// 不出像素、退化成内容宽 → 输入框塌成窄方块。本项目里这条基准由 `scroll_form` 滚动壳在内层
/// 钉的确定像素宽提供，**宽度归那一处统一负责**，此 helper 只管高度/内距/字号。
fn spec_input(input: &Entity<InputState>) -> Input {
    Input::new(input)
        .h_auto()
        .py(px(style::input_field::PY))
        .px(px(style::input_field::PX))
        .line_height(relative(style::input_field::LINE_HEIGHT))
        .text_size(px(style::font::INPUT))
}

/// 打开系统「选择文件夹」对话框，选中后把路径写回给定输入框。
///
/// 原生选择器是异步的（`prompt_for_paths` 返回 oneshot）；用 `window.spawn` 拿到
/// `AsyncWindowContext`，结果回来后 `cx.update` 里带着 window 调 `set_value`。
fn pick_dir_into(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("选择安装目录".into()),
    });
    let input = input.clone();
    window
        .spawn(cx, async move |cx| {
            // 取消或出错 → 直接返回，不动输入框。
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let value = path.to_string_lossy().to_string();
            let _ = cx.update(|window, cx| {
                input.update(cx, |st, cx| st.set_value(value, window, cx));
            });
        })
        .detach();
}

fn format_asset_size(bytes: u64) -> String {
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

fn render_asset_preview(
    preview: AssetPreview,
    radius: Pixels,
    success: Hsla,
    info: Hsla,
    danger: Hsla,
) -> impl IntoElement {
    let (message, color, icon) = match preview {
        AssetPreview::Good(message) => (message, success, "icons/check.svg"),
        AssetPreview::Neutral(message) => (message, info, "icons/info.svg"),
        AssetPreview::Bad(message) => (message, danger, "icons/alert-circle.svg"),
    };
    let tint = style::soft_tint(color);
    div()
        .p_2()
        .rounded(radius)
        .bg(tint.bg)
        .border_1()
        .border_color(tint.border)
        .text_size(px(style::font::PX_11))
        .text_color(tint.fg)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Icon::empty()
                        .path(icon)
                        .size(px(style::dims::ICON_XS))
                        .text_color(tint.fg),
                )
                .child(message),
        )
}

impl AppView {
    /// 在 app 根层叠出自绘 ⋯ 弹卡浮层（弃 gpui-component Popover 后的替代）。
    ///
    /// 结构：全屏捕获层（外点关闭）+ `deferred(anchored())` 把卡锚到 kebab 按钮。
    /// - **方向（手算，非 gpui 自动翻角）**：先比对 kebab 下方剩余空间与卡高。够 → 下展，
    ///   卡右上角锚 kebab 右下角（对齐 my.html `.popover{top:36px;right:0}`）；不够 → 上翻，
    ///   卡右下角锚 kebab 右上角（卡底贴按钮顶、真正在按钮**上方**展开，对齐 `.popover.up`）。
    ///   **不**用 gpui `anchored()` 默认的 `SwitchAnchor` 自动翻角——它翻角时复用同一锚点，
    ///   上翻后卡底会贴 kebab **底**而非顶、盖住按钮（已验证的坑）。故手选锚角 + `snap` 只防溢出。
    /// - **进场**：淡入被否（不透明卡透背景会「亮变暗」，同右键菜单/模态原则），改用滑动收敛
    ///   （`POPOVER` 时长 + `offset::POPOVER` 位移：下展从上滑落、上翻从下滑起），动画 id 含
    ///   `popover_seq` → 每次开卡重播。
    ///
    /// 返回 None=无打开弹卡或该行 kebab 尚未测得 bounds → 不叠层。
    fn render_popover_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let anchor = self.table.read(cx).delegate().popover_anchor()?;
        let seq = self.table.read(cx).delegate().popover_seq;
        let card_h = self.table.read(cx).delegate().popover_card_height(cx);
        let card = self
            .table
            .update(cx, |t, cx| t.delegate_mut().render_popover_card(cx))?;

        // 方向：kebab 下方剩余空间能否放下卡（留 8px 余量）。高度未测得（首开）→ 默认下展。
        // viewport 是窗口逻辑像素尺寸；anchor 是 kebab 的窗口坐标 bounds。
        let viewport_h = f32::from(window.viewport_size().height);
        const MARGIN: f32 = 8.;
        let space_below = viewport_h - f32::from(anchor.bottom()) - MARGIN;
        let open_up = match card_h {
            Some(h) => space_below < h,
            None => false, // 高度未知：保守下展（首开下一帧测得后若需上翻会自动归位）
        };

        // 手选锚角 + 锚点：下展=卡右上角贴 kebab 右下角；上翻=卡右下角贴 kebab 右上角。
        let (corner, anchor_pos) = if open_up {
            (Corner::BottomRight, anchor.top_right())
        } else {
            (Corner::TopRight, anchor.bottom_right())
        };
        // 进场位移方向：下展从上方收敛下滑（-offset→0）；上翻从下方收敛上滑（+offset→0）。
        let enter_sign = if open_up { 1.0 } else { -1.0 };

        Some(
            div()
                .absolute()
                .inset_0()
                // 全屏捕获层：左/右键点空白处 → 关弹卡。
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _ev, _window, cx| {
                        this.table
                            .update(cx, |t, cx| t.delegate_mut().close_popover(cx));
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _ev, _window, cx| {
                        this.table
                            .update(cx, |t, cx| t.delegate_mut().close_popover(cx));
                    }),
                )
                .child(
                    deferred(
                        // 手选锚角（见函数头注），`snap_to_window_with_margin` 仅防左右/越界溢出，
                        // 不自动翻角（避免 SwitchAnchor 上翻盖住 kebab 的坑）。
                        anchored()
                            .anchor(corner)
                            .position(anchor_pos)
                            .snap_to_window_with_margin(px(MARGIN))
                            .child(
                                // relative：`top` 只做绘制位移、不扰动 anchored 用于定位的布局测量。
                                div().relative().child(card).with_animation(
                                    ("popover-in", seq),
                                    Animation::new(style::motion::dur::POPOVER)
                                        .with_easing(style::motion::ease_primary()),
                                    move |this, delta| {
                                        // 不透明卡不做 opacity 淡入，只做位移收敛。
                                        this.top(px((1.0 - delta)
                                            * enter_sign
                                            * style::motion::offset::POPOVER))
                                    },
                                ),
                            ),
                    )
                    .with_priority(1),
                )
                .into_any_element(),
        )
    }

    /// C-001：在 app 根层叠出自绘右键菜单。包含一个全屏「外点关闭」捕获层 + 按光标定位的菜单。
    ///
    /// 菜单本体由 `ToolTableDelegate::render_ctx_menu` 生成（带行内动作接线），这里只负责
    /// 定位与外点关闭。坐标用菜单记录的窗口坐标（行 `on_mouse_down` 时 `ev.position`）。
    /// 返回 `Option`（是迭代器，配 `.children` 用）：无打开的菜单 → None → 不叠任何层。
    fn render_ctx_menu_overlay(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // 取坐标 + 让 delegate 渲染菜单本体。任一为空 → 不叠层。
        let (x, y) = self
            .table
            .read(cx)
            .delegate()
            .ctx_menu
            .map(|m| (m.x, m.y))?;
        let menu = self
            .table
            .update(cx, |t, cx| t.delegate_mut().render_ctx_menu(cx))?;

        Some(
            // 全屏捕获层：左键/右键点空白处 → 关菜单。
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _ev, _window, cx| {
                        this.table
                            .update(cx, |t, cx| t.delegate_mut().close_ctx_menu(cx));
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _ev, _window, cx| {
                        this.table
                            .update(cx, |t, cx| t.delegate_mut().close_ctx_menu(cx));
                    }),
                )
                // 菜单按光标处绝对定位（吞掉自身 mouse_down，避免冒泡到捕获层立即关闭）。
                // ctxin 进场：淡入 + 轻微上移收敛（对齐 my.html `@keyframes ctxin` .12s）。
                // 动画 id 含坐标——每次在新位置打开即重播（光标位置变化触发新 ElementId）。
                .child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .on_mouse_down(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
                        .child(menu)
                        .with_animation(
                            (
                                "ctxmenu-in",
                                ((x.to_bits() as usize) << 32) | y.to_bits() as usize,
                            ),
                            Animation::new(style::motion::dur::CTX_MENU)
                                .with_easing(style::motion::ease_primary()),
                            move |this, delta| {
                                // 淡入 + 上移收敛，对齐 my.html `@keyframes ctxin`。120ms ease-out 下，
                                // 低 opacity 的「透底」一闪而过不可感知（my.html 同为不透明 popover，
                                // 实证可接受），故复用图纸 4px 微位移而非此前补偿性的加大位移。
                                //
                                // TODO(gpui-scale): 补 scale(.97→1) 微缩放通道，完整复刻 my.html ctxin。
                                //   原因：my.html 进场是「淡入 + 微缩放 + 上移」三合一浮现，目前缺 scale，
                                //     菜单只「滑入」、少了那一点「啵地弹出放大」的浮现质感。
                                //   为何缺：gpui 0.2.2 的元素级 transform 只长在 Svg 上（svg.rs
                                //     `with_transformation`），Div/Styled 无任何 scale/transform API——
                                //     引擎硬限制，非本项目可绕过（用尺寸/padding 模拟会触发逐帧重排且失真）。
                                //   何时做：上游通用元素 transform 落地后（社区已有实现，见 zed
                                //     discussion #53306「transform group」——截至 2026-06 仍是未合并的个人
                                //     fork 分支，未进任何 gpui release）。待其合并发布、且项目解除 gpui 0.2.2
                                //     锁定时，在此追加 `.with_transformation(scale 0.97→1.0)`（中心为原点）。
                                //   目标效果：delta 0→1 时 scale 0.97→1.0，与 opacity/位移同曲线同时长收敛。
                                this.opacity(delta)
                                    .top(px(y + (1.0 - delta) * -style::motion::offset::CTX_MENU))
                            },
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 检查是否有待处理的编辑请求（来自右键菜单）
        // 先检查自己的字段，再检查 table delegate 的字段
        if self.pending_edit_idx.is_some() {
            let idx = self.pending_edit_idx.take();
            self.open_edit_modal(idx, window, cx);
        } else {
            // 检查 table delegate 是否有待处理的编辑请求
            let table_edit_idx = self
                .table
                .update(cx, |t, _cx| t.delegate_mut().pending_edit_idx.take());
            if let Some(idx) = table_edit_idx {
                self.open_edit_modal(Some(idx), window, cx);
            }
        }

        // 标题栏在最上，下方是「侧栏 + 当前页」主体；整体竖向铺满窗口。
        // 页面转场（自主设计）：每次切页（`nav_anim_seq` 自增）新页淡入 + 从右侧 PAGE(28px)
        // 横移到位，280→300ms 减速曲线。首次启动 seq=0 也播一次 → 兼作应用入场。
        // 父容器 `overflow_hidden` 裁掉横移时右溢出部分（被窗口边缘吸收，不露白）。
        let page_content = match self.current_page {
            Page::Tools => self.render_tools_page(window, cx).into_any_element(),
            Page::Library => self.render_library_page(window, cx).into_any_element(),
            Page::Settings => self.render_settings_page(window, cx).into_any_element(),
            Page::About => self.render_about_page(window, cx).into_any_element(),
        };
        let page_seq = self.nav_anim_seq;
        let body = h_flex()
            .flex_1()
            .min_h_0()
            .child(self.render_sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .size_full()
                    .relative()
                    .overflow_hidden()
                    .child(page_content)
                    .with_animation(
                        ("page-transition", page_seq),
                        Animation::new(style::motion::dur::PAGE)
                            .with_easing(style::motion::ease_primary()),
                        |this, delta| {
                            this.opacity(delta)
                                .left(px((1.0 - delta) * style::motion::offset::PAGE))
                        },
                    ),
            );
        let content = v_flex()
            .size_full()
            .child(self.render_title_bar(window, cx))
            .child(body);

        // 列宽拖拽中：根层接 mouse_move 改宽、mouse_up 收尾（grip 之外的轨迹也能接住）。
        // 仅在拖拽时挂这两个 handler，空闲时不付每帧开销。状态住在 table delegate 里，
        // 故经 `self.table.update` 转发。
        let dragging_col = self.table.read(cx).delegate().dragging_col.is_some();

        // gpui-component 0.5.1 的 `Root::render` 只画子视图，**不会**自动画对话框/通知/抽屉层；
        // 必须由根视图把这些层叠上去，否则 `open_dialog` / `push_notification` 全是空响应。
        div()
            .size_full()
            // 全局 UI 字体（中英文混排，含中文回退）。在根节点注入，全树继承——
            // 子级 `.font_family(mono)` 只覆盖 family、保留此 fallbacks，故中文回退不丢。
            .font(crate::ui::font::ui_font())
            .when(dragging_col, |root| {
                root.on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                    let x = f32::from(ev.position.x);
                    let changed = this
                        .table
                        .update(cx, |t, _cx| t.delegate_mut().drag_col_to(x));
                    if changed {
                        cx.notify();
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _ev, _w, cx| {
                        let was = this
                            .table
                            .update(cx, |t, _cx| t.delegate_mut().end_col_drag());
                        if was {
                            cx.notify();
                        }
                    }),
                )
            })
            .child(content)
            .when(self.active_modal != ActiveModal::None, |root| {
                root.child(self.render_active_modal(window, cx))
            })
            .children(self.render_popover_overlay(window, cx))
            .children(self.render_ctx_menu_overlay(window, cx))
            // 自绘底部居中 toast（E-027，取代主动 push_notification）。
            .when_some(self.toast.clone(), |root, toast| {
                root.child(render_toast(&toast, cx))
            })
            // notification 层保留兜底（dialog 系统可能内部依赖），但不再主动 push。
            .children(Root::render_notification_layer(window, cx))
            .children(Root::render_dialog_layer(window, cx))
            // 仅库 Dialog 需要额外兜底；自绘编辑模态已经通过遮罩拆层保留标题栏原始命中区。
            .when(window.has_active_dialog(cx), |root| {
                root.child(self.render_dialog_titlebar_drag())
            })
    }
}
