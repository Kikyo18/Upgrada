use std::path::PathBuf;
use std::time::Duration;

use gpui::*;
use gpui::prelude::FluentBuilder;
use gpui_component::{
    ActiveTheme, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex, v_flex,
    menu::{PopupMenu, PopupMenuItem},
    notification::Notification,
    popover::Popover,
    progress::Progress,
    scroll::ScrollableElement,
    switch::Switch,
    table::{Column, TableDelegate, TableState},
    tag::Tag,
    tooltip::Tooltip,
};

use crate::core::models::{ReleaseInfo, TrackedTool, UpdateSource};
use crate::core::{config, downloader, extractor, github, source, timefmt, version};

/// 触发模式：仅检查（不下载）或检查并更新。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Check,
    Update,
}

/// 通知去重的命名空间标记：同一工具的通知互相替换，不堆叠。
struct ToolNote;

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

/// ⋯ 高级卡当前显示的面板（卡内多级切换）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum CardPanel {
    Main,
    Versions,
    Notes,
}

pub struct ToolRow {
    pub tool: TrackedTool,
    pub status: ToolStatus,
    pub latest: Option<ReleaseInfo>,
    // —— ⋯ 高级卡的 UI 选项（本轮只存状态、不接通实际逻辑，见各 TODO）——
    /// 更新行为：true=仅检查（不下载），false=下载并安装。
    pub mode_check: bool,
    /// 更新前备份。TODO：接通备份逻辑。
    pub backup: bool,
    /// 测试版通道（含 pre-release）。TODO：接通 select_asset / fetch 预发布。
    pub beta: bool,
    /// ⋯ 卡当前面板。
    card_panel: CardPanel,
}

impl ToolRow {
    pub fn new(tool: TrackedTool) -> Self {
        Self {
            tool,
            status: ToolStatus::Idle,
            latest: None,
            mode_check: false,
            backup: false,
            beta: false,
            card_panel: CardPanel::Main,
        }
    }
}

pub struct ToolTableDelegate {
    pub rows: Vec<ToolRow>,
    columns: Vec<Column>,
    /// 配置文件路径（入口算好后传入），后台持久化时用。
    config_path: PathBuf,
}

impl ToolTableDelegate {
    pub fn new(config_path: PathBuf) -> Self {
        let columns = vec![
            Column::new("tool", "工具").width(px(200.)),
            Column::new("source", "来源").width(px(90.)),
            Column::new("current", "当前版本").width(px(110.)),
            Column::new("latest", "最新版本").width(px(110.)),
            Column::new("status", "状态").width(px(170.)),
            Column::new("checked", "上次检查").width(px(170.)),
            Column::new("action", "操作").width(px(90.)),
        ];
        Self { rows: Vec::new(), columns, config_path }
    }

    /// 对所有行做一次「仅检查」。
    pub fn check_all(&mut self, window: &mut Window, cx: &mut Context<TableState<Self>>) {
        for ix in 0..self.rows.len() {
            self.trigger(ix, Mode::Check, window, cx);
        }
    }

    /// 对所有有新版本的行执行更新。
    pub fn update_all(&mut self, window: &mut Window, cx: &mut Context<TableState<Self>>) {
        for ix in 0..self.rows.len() {
            if matches!(self.rows[ix].status, ToolStatus::UpdateAvailable) {
                self.trigger(ix, Mode::Update, window, cx);
            }
        }
    }

    /// 触发某一行的异步流程。
    ///
    /// - `Mode::Check`：检测最新版本并记录 `last_checked`，不下载。
    /// - `Mode::Update`：检测 → 下载 → 解压 → 落版本。
    ///
    /// 铁律：所有 UI 状态变更都在 `this.update`（主线程 async 上下文）里完成；
    /// 阻塞 IO（GitHub 请求 / 下载 / 解压）一律丢进 `smol::unblock` 的线程池。
    /// 用 `spawn_in` 拿到带窗口的 `AsyncWindowContext`，以便弹出通知。
    pub fn trigger(
        &mut self,
        row_ix: usize,
        mode: Mode,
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
        let config_path = self.config_path.clone();

        row.status = ToolStatus::Checking;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            run_update(
                this, cx, mode, row_ix, name, source, install_dir, pattern, current, config_path,
            )
            .await;
        })
        .detach();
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
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let row = &self.rows[row_ix];
        match col_ix {
            0 => div().child(row.tool.display_name()).into_any_element(),
            1 => Tag::secondary()
                .small()
                .rounded_full()
                .child(row.tool.source.kind_label())
                .into_any_element(),
            2 => div()
                .font_family(cx.theme().mono_font_family.clone())
                .child(row.tool.current_tag.clone().unwrap_or_else(|| "—".into()))
                .into_any_element(),
            3 => {
                // "最新版本"列：有 release 时染色（有更新→info，否则弱化）并可点击查看 notes。
                if let Some(release) = &row.latest {
                    let tag = release.tag_name.clone();
                    let body = release.body.clone();
                    let name = row.tool.display_name();
                    let color = if matches!(row.status, ToolStatus::UpdateAvailable) {
                        cx.theme().info
                    } else {
                        cx.theme().muted_foreground
                    };
                    div()
                        .id(("latest-notes", row_ix))
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(color)
                        .cursor_pointer()
                        .child(tag.clone())
                        .on_click(cx.listener(move |_this, _ev, window, cx| {
                            show_release_notes(window, cx, &name, &tag, body.as_deref());
                        }))
                        .into_any_element()
                } else {
                    div().child("—").into_any_element()
                }
            }
            4 => render_status(&row.status, row_ix, cx),
            5 => div()
                .child(row.tool.last_checked.clone().unwrap_or_else(|| "—".into()))
                .into_any_element(),
            6 => {
                // ⋯ 高级卡 + 快捷「更新」按钮。
                let is_avail = matches!(row.status, ToolStatus::UpdateAvailable);
                let mode_check = row.mode_check;
                let backup = row.backup;
                let beta = row.beta;

                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new(("update", row_ix))
                            .label("更新")
                            .map(|b| if is_avail { b.primary() } else { b })
                            .on_click(cx.listener(move |this, _ev, window, cx| {
                                this.delegate_mut().trigger(row_ix, Mode::Update, window, cx);
                            })),
                    )
                    .child(
                        Popover::new(("popover", row_ix))
                            .trigger(Button::new(("kebab", row_ix)).label("⋯"))
                            .content(move |_state, window, cx_inner| {
                                // TODO: PopoverState 上下文无法直接访问 TableDelegate；
                                // 需改用 shared callback / global state / 或重构为带状态的面板组件。
                                // 本轮先做纯展示（开关状态反映 row 字段，但点击暂不生效）。

                                v_flex()
                                    .gap_3()
                                    .p_3()
                                    .w(px(320.))
                                    .child(
                                        v_flex()
                                            .gap_2()
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(
                                                        h_flex()
                                                            .flex_1()
                                                            .gap_1()
                                                            .p_1()
                                                            .rounded_md()
                                                            .bg(cx_inner.theme().secondary)
                                                            .child(
                                                                Button::new(("mode-install", row_ix))
                                                                    .label("下载并安装")
                                                                    .map(|b| if !mode_check { b.primary() } else { b.ghost() }),
                                                            )
                                                            .child(
                                                                Button::new(("mode-check", row_ix))
                                                                    .label("仅检查")
                                                                    .map(|b| if mode_check { b.primary() } else { b.ghost() }),
                                                            ),
                                                    )
                                                    .child(
                                                        Button::new(("mode-tip", row_ix))
                                                            .label("?")
                                                            .child(
                                                                Tooltip::new(if mode_check {
                                                                    "只比对版本、取最新日志,不下载文件（对应「检查」）。"
                                                                } else {
                                                                    "检测 → 下载平台资源 → 解压到安装目录。"
                                                                })
                                                                .build(window, cx_inner),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(
                                                        Switch::new(("backup", row_ix))
                                                            .checked(backup)
                                                            .label("更新前备份")
                                                            .tooltip("更新前先把安装目录打包到 backup/，更新失败可一键回滚。"),
                                                    )
                                                    .flex_1(),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(
                                                        Switch::new(("beta", row_ix))
                                                            .checked(beta)
                                                            .label("测试版通道")
                                                            .tooltip("允许更新到 pre-release 预发布版本（含 beta / rc）。"),
                                                    )
                                                    .flex_1(),
                                            )
                                            .child(
                                                v_flex()
                                                    .gap_1()
                                                    .child(
                                                        Button::new(("nav-versions", row_ix))
                                                            .label("选择版本 →"),
                                                    )
                                                    .child(
                                                        Button::new(("nav-notes", row_ix))
                                                            .label("更新日志 →"),
                                                    ),
                                            ),
                                    )
                            }),
                    )
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    /// 右键菜单（打开/跳转、快捷动作、管理工具）。
    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let row = &self.rows[row_ix];
        let name = row.tool.display_name();
        let is_idle = matches!(row.status, ToolStatus::Idle);
        let is_avail = matches!(row.status, ToolStatus::UpdateAvailable);
        let is_ok = matches!(row.status, ToolStatus::UpToDate);
        let cur = row.tool.current_tag.clone().unwrap_or_else(|| "—".into());
        let latest = row.latest.as_ref().map(|r| r.tag_name.clone()).unwrap_or_default();
        // 打开类动作的目标（在建菜单时一次性算好，闭包里直接用）。
        let install_dir = row.tool.install_dir.clone();
        let repo_url = row.tool.source.repo_url();
        let release_url = row.tool.source.latest_release_url();

        // 顶部标题行：名称 + 版本态（未检查 / 已最新 / 当前→最新）。
        let header = if is_idle {
            format!("{name} · 未检查")
        } else if is_ok {
            format!("{name} · 已最新 {cur}")
        } else if is_avail {
            format!("{name} · {cur} → {latest}")
        } else {
            name.clone()
        };

        menu
            .label(header)
            .separator()
            // ========== 快捷动作 ==========
            .when(is_avail || is_ok, |m| {
                let label = if is_ok {
                    format!("重新安装 {cur}")
                } else {
                    format!("立即更新到 {latest}")
                };
                m.item(
                    PopupMenuItem::new(label)
                        .icon(Icon::empty().path(if is_ok {
                            "icons/rotate.svg"
                        } else {
                            "icons/down.svg"
                        }))
                        .on_click(cx.listener(move |this, _ev, window, cx| {
                            this.delegate_mut().trigger(row_ix, Mode::Update, window, cx);
                        })),
                )
            })
            .item(
                PopupMenuItem::new(if is_idle { "检查更新" } else { "仅检查更新" })
                    .icon(Icon::empty().path("icons/refresh.svg"))
                    .on_click(cx.listener(move |this, _ev, window, cx| {
                        this.delegate_mut().trigger(row_ix, Mode::Check, window, cx);
                    })),
            )
            .separator()
            // ========== 打开/跳转（已接通系统命令）==========
            .item({
                let install_dir = install_dir.clone();
                PopupMenuItem::new("在资源管理器中打开")
                    .icon(Icon::empty().path("icons/folder.svg"))
                    .on_click(cx.listener(move |_this, _ev, _window, cx| {
                        cx.open_with_system(&install_dir);
                    }))
            })
            .item({
                let repo_url = repo_url.clone();
                PopupMenuItem::new("打开仓库主页")
                    .icon(Icon::empty().path("icons/ext.svg"))
                    .disabled(repo_url.is_none())
                    .on_click(cx.listener(move |_this, _ev, _window, cx| {
                        if let Some(u) = &repo_url {
                            cx.open_url(u);
                        }
                    }))
            })
            .item({
                let release_url = release_url.clone();
                PopupMenuItem::new("打开最新 release 页")
                    .icon(Icon::empty().path("icons/ext.svg"))
                    .disabled(is_idle || release_url.is_none())
                    .on_click(cx.listener(move |_this, _ev, _window, cx| {
                        if let Some(u) = &release_url {
                            cx.open_url(u);
                        }
                    }))
            })
            .separator()
            // ========== 管理工具（编辑/忽略/移除仍为占位，属后续子任务）==========
            .item({
                let name = name.clone();
                PopupMenuItem::new("编辑…")
                    .icon(Icon::empty().path("icons/edit.svg"))
                    .on_click(cx.listener(move |_this, _ev, window, cx| {
                        // TODO: 弹出编辑对话框（名称/路径/源/匹配规则）
                        let msg = format!("TODO: 编辑工具 {}", name);
                        window.push_notification(Notification::info(msg), cx);
                    }))
            })
            .item({
                let name = name.clone();
                PopupMenuItem::new(format!(
                    "忽略此版本{}",
                    if is_avail { format!(" {latest}") } else { String::new() }
                ))
                .icon(Icon::empty().path("icons/eyeoff.svg"))
                .disabled(!is_avail)
                .on_click(cx.listener(move |_this, _ev, window, cx| {
                    // TODO: 在 TrackedTool 新增 ignored_tag 字段,更新 Config。
                    let msg = format!("TODO: 忽略此版本 {}", name);
                    window.push_notification(Notification::info(msg), cx);
                }))
            })
            .separator()
            .item({
                let name = name.clone();
                PopupMenuItem::new("从列表移除")
                    .icon(Icon::empty().path("icons/trash.svg"))
                    .on_click(cx.listener(move |_this, _ev, window, cx| {
                        // TODO: 需要先给 TrackedTool 加真 id (CLAUDE.md: row_ix 只在 append-only 时稳)
                        let msg = format!("TODO: 从列表移除 {}", name);
                        window.push_notification(Notification::info(msg), cx);
                    }))
            })
    }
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
            Animation::new(Duration::from_millis(1600))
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
        .text_color(color)
        .child(dot)
        .child(status_text(s))
        .into_any_element()
}

/// 弹出对话框显示 release notes。
fn show_release_notes(window: &mut Window, cx: &mut App, slug: &str, tag: &str, body: Option<&str>) {
    let title = SharedString::from(format!("{} {}", slug, tag));
    let content = SharedString::from(body.unwrap_or("（无 release notes）").to_string());

    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title(title.clone())
            .alert()
            .width(px(600.))
            .child(
                v_flex()
                    .p_4()
                    .max_h(px(400.))
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .text_sm()
                            .child(content.clone())
                    )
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

/// 弹出一条通知（按 `slug` 去重：同一工具的旧通知会被替换）。
fn push_note(cx: &mut AsyncWindowContext, slug: &str, note: Notification) {
    let note = note.id1::<ToolNote>(SharedString::from(slug.to_owned()));
    let _ = cx.update(|window, cx| window.push_notification(note, cx));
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

/// 完整的检测/更新流程（运行在 `spawn_in` 出来的 async 任务里）。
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
    config_path: PathBuf,
) {
    let slug = name.clone();

    // 1. 获取最新 release（阻塞 → unblock）。
    let release = {
        let source = source.clone();
        match smol::unblock(move || source::fetch_latest(&source)).await {
            Ok(r) => r,
            Err(e) => {
                set_status(&this, cx, row_ix, ToolStatus::Error(format!("{e:#}")));
                push_note(
                    cx,
                    &slug,
                    Notification::error(SharedString::from(format!("{e:#}")))
                        .title(SharedString::from(format!("{slug} 检查失败"))),
                );
                return;
            }
        }
    };

    let latest_tag = release.tag_name.clone();
    let up_to_date = version::is_up_to_date(current.as_deref(), &latest_tag);
    let checked_at = timefmt::now_utc_string();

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
                cx,
                &slug,
                Notification::info(SharedString::from(format!("{slug} 有新版本 {latest_tag}"))),
            );
        }
        return;
    }

    if up_to_date {
        return;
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
                cx,
                &slug,
                Notification::error(SharedString::from(format!("{slug}：未找到匹配当前平台的资源"))),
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
        set_status(&this, cx, row_ix, ToolStatus::Error(format!("下载失败：{e:#}")));
        push_note(
            cx,
            &slug,
            Notification::error(SharedString::from(format!("{slug} 下载失败：{e:#}"))),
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
        set_status(&this, cx, row_ix, ToolStatus::Error(format!("解压失败：{e:#}")));
        push_note(
            cx,
            &slug,
            Notification::error(SharedString::from(format!("{slug} 解压失败：{e:#}"))),
        );
        return;
    }

    // 5. 成功：写入当前版本，置「已最新」。
    let normalized = version::normalize(&latest_tag);
    let _ = this.update(cx, |t, cx| {
        if let Some(row) = t.delegate_mut().rows.get_mut(row_ix) {
            row.tool.current_tag = Some(latest_tag.clone());
            row.tool.current_version = Some(normalized.clone());
            row.status = ToolStatus::UpToDate;
        }
        cx.notify();
    });

    persist(
        config_path,
        source,
        install_dir,
        Some(latest_tag.clone()),
        Some(normalized),
        checked_at,
    )
    .await;
    push_note(
        cx,
        &slug,
        Notification::success(SharedString::from(format!("{slug} 已更新到 {latest_tag}"))),
    );
}
