//! 行尾 ⋯ 高级卡：一个**自持状态的子视图** `Entity<ToolCard>`。
//!
//! 根因（原 `tool_table.rs` 的 TODO）：`Popover::content` 闭包的 `cx` 是
//! `Context<PopoverState>`，**够不到** `ToolTableDelegate`/`ToolRow`，卡内段控/开关/导航点了不生效。
//! 方案：每行配一个独立 `ToolCard` 视图（`impl Render`），卡自持全部 UI 状态；Popover 内容闭包只
//! `card.clone()` 渲染它（gpui `impl<V: Render> IntoElement for Entity<V>`）。卡用自身 `cx.listener`
//! 改自身状态并 `cx.notify()`；需要触发表格更新的动作经 `WeakEntity<TableState>` 回流。
//!
//! 本轮**不做面板切换动画**（用户拍板），直接按 `panel` 渲染 主菜单 / 选择版本 / 更新日志 三选一。

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::{
    ActiveTheme, Icon, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    scroll::ScrollableElement,
    switch::Switch,
    table::TableState,
    tag::Tag,
    text::TextView,
    v_flex,
};

use crate::core::models::{ReleaseInfo, UpdateSource};
use crate::core::{source, version};
use crate::ui::help_hint::{HelpHintHost, HelpHintPlacement, help_hint};
use crate::ui::tool_table::{Mode, ToolTableDelegate, show_release_notes};

/// ⋯ 卡当前显示的面板（卡内多级切换；本轮无切换动画，直接按此渲染）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CardPanel {
    Main,
    Versions,
    Notes,
}

/// releases 列表的懒加载状态（首次进入版本/日志面板时拉一次并缓存，省 GitHub 60/h 配额）。
enum ReleasesState {
    NotLoaded,
    Loading,
    Loaded(Vec<ReleaseInfo>),
    Err(String),
}

/// 卡固定宽度（对齐设计稿 320px）。
const CARD_W: f32 = 320.;
/// 版本/日志面板滚动区高度上限。
const SCROLL_MAX_H: f32 = 268.;
/// 版本/日志面板展示的最近条数上限。
const MAX_ROWS: usize = 8;

pub struct ToolCard {
    /// 回流：触发表格里对应行的更新流程。
    table: WeakEntity<TableState<ToolTableDelegate>>,
    /// 行键（append-only 下稳定，沿用现约束）。
    row_ix: usize,
    /// 拉 releases 用的源快照。
    source: UpdateSource,
    /// 当前已装 tag（决定「用此版/回退」动词、徽标）。
    current_tag: Option<String>,
    /// 展示名。
    name: String,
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
    /// 当前悬停的 `?` 提示键（即时悬停提示用；`None`=无）。
    hovered_tip: Option<&'static str>,
}

impl HelpHintHost for ToolCard {
    fn active_help_hint(&self) -> Option<&'static str> {
        self.hovered_tip
    }

    fn set_active_help_hint(&mut self, key: Option<&'static str>) {
        self.hovered_tip = key;
    }
}

impl ToolCard {
    pub fn new(
        table: WeakEntity<TableState<ToolTableDelegate>>,
        row_ix: usize,
        source: UpdateSource,
        current_tag: Option<String>,
        name: String,
    ) -> Self {
        Self {
            table,
            row_ix,
            source,
            current_tag,
            name,
            panel: CardPanel::Main,
            mode_check: false,
            backup: false,
            beta: false,
            target_tag: None,
            releases: ReleasesState::NotLoaded,
            notes_tag: None,
            hovered_tip: None,
        }
    }

    /// 首次进入版本/日志面板时拉一次 releases 并缓存。
    fn ensure_releases(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.releases, ReleasesState::NotLoaded) {
            return;
        }
        self.releases = ReleasesState::Loading;
        let source = self.source.clone();
        // 铁律：阻塞 IO 进 unblock；UI 状态变更只在 this.update 里。
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || source::list_releases(&source)).await;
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

    /// 已加载的 releases 中，按「含测试版」开关过滤后的最近若干条。
    fn shown_releases<'a>(&self, all: &'a [ReleaseInfo]) -> Vec<&'a ReleaseInfo> {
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
        let muted = theme.muted_foreground;
        let info = theme.info;
        let row_border = theme.table_row_border;
        let mode_check = self.mode_check;

        // 标题行：名称 + 源 chip + 版本态（当前 →? 目标）。
        let cur = self.current_tag.clone().unwrap_or_else(|| "—".into());
        let target = self
            .target_tag
            .clone()
            .filter(|t| self.current_tag.as_deref() != Some(t.as_str()));
        let header = h_flex()
            .items_center()
            .gap_2()
            .child(div().font_weight(FontWeight::MEDIUM).child(self.name.clone()))
            .child(
                Tag::secondary()
                    .small()
                    .rounded_full()
                    .bg(gpui::transparent_black())
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.))
                    .child(self.source.kind_label()),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .font_family(mono.clone())
                    .text_sm()
                    .child(div().text_color(muted).child(cur))
                    .when_some(target, |this, t| {
                        this.child(
                            Icon::empty()
                                .path("icons/arrow.svg")
                                .size(px(12.))
                                .text_color(muted),
                        )
                        .child(div().text_color(info).child(t))
                    }),
            );

        // 段控（下载并安装 / 仅检查）+ ? 提示。
        let seg = h_flex()
            .gap_2()
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .gap_1()
                    .p_1()
                    .rounded_md()
                    .bg(secondary)
                    .child(
                        Button::new("mode-install")
                            .label("下载并安装")
                            .icon(Icon::empty().path("icons/down.svg"))
                            .px(px(13.))
                            .py(px(7.))
                            .text_size(px(13.))
                            .rounded(px(8.))
                            .map(|b| if !mode_check { b.primary() } else { b.ghost() })
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.mode_check = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("mode-check")
                            .label("仅检查")
                            .icon(Icon::empty().path("icons/refresh.svg"))
                            .px(px(13.))
                            .py(px(7.))
                            .text_size(px(13.))
                            .rounded(px(8.))
                            .map(|b| if mode_check { b.primary() } else { b.ghost() })
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.mode_check = true;
                                cx.notify();
                            })),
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

        // 两个开关（备份 / 测试版通道）。
        let switches = v_flex()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Icon::empty()
                                    .path("icons/save.svg")
                                    .size(px(14.))
                                    .text_color(muted),
                            )
                            .child(div().text_sm().child("更新前备份"))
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
                    .pt_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Icon::empty()
                                    .path("icons/flask.svg")
                                    .size(px(14.))
                                    .text_color(muted),
                            )
                            .child(div().text_sm().child("测试版通道"))
                            .child(Tag::warning().small().rounded_full().child("BETA"))
                            .child(help_hint(
                                self,
                                "beta",
                                "允许更新到 pre-release 预发布版本（含 beta / rc）。",
                                HelpHintPlacement::OpenRight,
                                cx,
                            )),
                    )
                    .child(
                        Switch::new("beta").checked(self.beta).on_click(cx.listener(
                            |this, checked: &bool, _w, cx| {
                                this.beta = *checked;
                                cx.notify();
                            },
                        )),
                    ),
            );

        // 导航项（选择版本 / 查看更新日志）。
        let target_text = self.target_tag.clone().unwrap_or_else(|| "最新".into());
        let menu = v_flex()
            .gap_1()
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
            ));

        // 底部主按钮（按 mode_check 决定文案 / mode，target 用当前选中版本）。
        let go_label = if mode_check { "仅检查" } else { "下载并安装" };
        let go_icon = if mode_check {
            "icons/refresh.svg"
        } else {
            "icons/down.svg"
        };
        let footer = Button::new("main-go")
            .primary()
            .w_full()
            .label(go_label)
            .icon(Icon::empty().path(go_icon))
            .px(px(13.))
            .py(px(7.))
            .text_size(px(13.))
            .rounded(px(8.))
            .on_click(cx.listener(|this, _ev, window, cx| {
                let mode = if this.mode_check {
                    Mode::Check
                } else {
                    Mode::Update
                };
                let target = this.target_tag.clone();
                this.run_trigger(mode, target, window, cx);
            }));

        v_flex()
            .w(px(CARD_W))
            .gap_3()
            .child(header)
            .child(seg)
            .child(switches)
            .child(menu)
            .child(footer)
            .into_any_element()
    }

    /// 主菜单的一个导航项：图标 + 文案 +（值）+ chevR，点击切到子面板。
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
        let hover_bg = theme.secondary;
        h_flex()
            .id(id)
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded_md()
            .cursor_pointer()
            .hover(move |h| h.bg(hover_bg))
            .child(
                Icon::empty()
                    .path(icon)
                    .size(px(16.))
                    .text_color(muted),
            )
            .child(div().flex_1().text_sm().child(label))
            .when_some(value, |this, v| {
                this.child(div().text_sm().text_color(muted).child(v))
            })
            .child(
                Icon::empty()
                    .path("icons/chevR.svg")
                    .size(px(16.))
                    .text_color(muted),
            )
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                this.panel = to;
                cx.notify();
            }))
    }

    // ---------------- 选择版本面板 ----------------
    fn render_versions(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let mono = theme.mono_font_family.clone();

        // 预解析：最新稳定 tag + 过滤后要展示的若干条。
        let (latest_stable, shown_tags): (Option<String>, Vec<String>) = match &self.releases {
            ReleasesState::Loaded(all) => (
                all.iter().find(|r| !r.prerelease).map(|r| r.tag_name.clone()),
                self.shown_releases(all)
                    .iter()
                    .map(|r| r.tag_name.clone())
                    .collect(),
            ),
            _ => (None, Vec::new()),
        };
        let sub = match &self.releases {
            ReleasesState::Loaded(_) => format!("最近 {} 个", shown_tags.len()),
            ReleasesState::Loading | ReleasesState::NotLoaded => "加载中…".into(),
            ReleasesState::Err(_) => "加载失败".into(),
        };

        let header = h_flex()
            .items_center()
            .gap_2()
            .child(self.back_button(cx))
            .child(div().font_weight(FontWeight::MEDIUM).child("选择版本"))
            .child(div().text_xs().text_color(muted).child(sub));

        let vtools = h_flex()
            .items_center()
            .gap_1p5()
            .child(
                Icon::empty()
                    .path("icons/flask.svg")
                    .size(px(14.))
                    .text_color(muted),
            )
            .child(div().text_sm().child("含测试版"))
            .child(div().flex_1())
            .child(
                Switch::new("beta-toggle").checked(self.beta).on_click(cx.listener(
                    |this, checked: &bool, _w, cx| {
                        this.beta = *checked;
                        cx.notify();
                    },
                )),
            );

        // 列表主体。
        let list: AnyElement = match &self.releases {
            ReleasesState::NotLoaded | ReleasesState::Loading => div()
                .p_2()
                .text_sm()
                .text_color(muted)
                .child("加载版本中…")
                .into_any_element(),
            ReleasesState::Err(e) => div()
                .p_2()
                .text_sm()
                .text_color(danger)
                .child(SharedString::from(format!("加载失败：{e}")))
                .into_any_element(),
            ReleasesState::Loaded(all) => {
                let shown = self.shown_releases(all);
                if shown.is_empty() {
                    div()
                        .p_2()
                        .text_sm()
                        .text_color(muted)
                        .child("暂无版本")
                        .into_any_element()
                } else {
                    let mut list = v_flex().id("vlist").max_h(px(SCROLL_MAX_H)).gap_1();
                    for (ix, r) in shown.into_iter().enumerate() {
                        list = list.child(self.ver_row(
                            ix,
                            r,
                            latest_stable.as_deref(),
                            mono.clone(),
                            cx,
                        ));
                    }
                    list.overflow_y_scrollbar().into_any_element()
                }
            }
        };

        v_flex()
            .w(px(CARD_W))
            .gap_2()
            .child(header)
            .child(vtools)
            .child(list)
            .into_any_element()
    }

    /// 选择版本面板里的一行：tag + 徽标 + meta + 操作（日志 / 用此版|回退 或 当前版本）。
    fn ver_row(
        &self,
        ix: usize,
        r: &ReleaseInfo,
        latest_stable: Option<&str>,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let row_border = theme.table_row_border;
        let success = theme.success;

        let tag = r.tag_name.clone();
        let is_current = self.current_tag.as_deref() == Some(tag.as_str());
        let is_latest_stable = !r.prerelease && latest_stable == Some(tag.as_str());

        // 徽标（最新稳定 / BETA / 当前 / 当前·最新）。
        let badge: Option<AnyElement> = if is_current && is_latest_stable {
            Some(Tag::success().small().rounded_full().child("当前·最新").into_any_element())
        } else if is_current {
            Some(Tag::success().small().rounded_full().child("当前").into_any_element())
        } else if is_latest_stable {
            Some(Tag::info().small().rounded_full().child("最新稳定").into_any_element())
        } else if r.prerelease {
            Some(Tag::warning().small().rounded_full().child("BETA").into_any_element())
        } else {
            None
        };

        // meta：日期（取 ISO 时间的日期段）。
        let meta = r
            .published_at
            .as_deref()
            .map(|s| s.split('T').next().unwrap_or(s).to_string())
            .unwrap_or_default();

        // 右侧操作区。
        let actions: AnyElement = if is_current {
            div()
                .text_xs()
                .text_color(muted)
                .child("当前版本")
                .into_any_element()
        } else {
            let is_rollback = is_rollback(&tag, self.current_tag.as_deref());
            let verb = if is_rollback { "回退" } else { "用此版" };
            let tag_note = tag.clone();
            let tag_pick = tag.clone();
            h_flex()
                .gap_1()
                .child(
                    Button::new(("vnote", ix))
                        .label("日志")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.notes_tag = Some(tag_note.clone());
                            this.panel = CardPanel::Notes;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(("vpick", ix))
                        .label(verb)
                        .xsmall()
                        .map(|b| if is_rollback { b } else { b.primary() })
                        .on_click(cx.listener(move |this, _ev, window, cx| {
                            this.target_tag = Some(tag_pick.clone());
                            this.panel = CardPanel::Main;
                            let target = this.target_tag.clone();
                            this.run_trigger(Mode::Update, target, window, cx);
                        })),
                )
                .into_any_element()
        };

        h_flex()
            .items_center()
            .gap_2()
            .py_1()
            .border_b_1()
            .border_color(row_border)
            .when(is_current, |this| {
                // 当前版本行：success 6% alpha 背景（color-mix 近似）
                // Hsla 转低透明度版本
                let bg = gpui::Hsla {
                    h: success.h,
                    s: success.s,
                    l: success.l,
                    a: 0.06,
                };
                this.bg(bg)
            })
            .child(
                v_flex()
                    .flex_1()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().font_family(mono).text_sm().child(tag))
                            .when_some(badge, |this, b| this.child(b)),
                    )
                    .when(!meta.is_empty(), |this| {
                        this.child(div().text_xs().text_color(muted).child(SharedString::from(meta)))
                    }),
            )
            .child(actions)
    }

    // ---------------- 更新日志面板 ----------------
    fn render_notes(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;

        let header = h_flex()
            .items_center()
            .gap_2()
            .child(self.back_button(cx))
            .child(div().font_weight(FontWeight::MEDIUM).child("更新日志"));

        let body: AnyElement = match &self.releases {
            ReleasesState::NotLoaded | ReleasesState::Loading => div()
                .p_2()
                .text_sm()
                .text_color(muted)
                .child("加载更新日志中…")
                .into_any_element(),
            ReleasesState::Err(e) => div()
                .p_2()
                .text_sm()
                .text_color(danger)
                .child(SharedString::from(format!("加载失败：{e}")))
                .into_any_element(),
            ReleasesState::Loaded(all) => {
                let shown = self.shown_releases(all);
                if shown.is_empty() {
                    div()
                        .p_2()
                        .text_sm()
                        .text_color(muted)
                        .child("暂无更新日志")
                        .into_any_element()
                } else {
                    // 选中版本：notes_tag 命中则用之，否则取列表首条。
                    let selected = self
                        .notes_tag
                        .clone()
                        .filter(|t| shown.iter().any(|r| &r.tag_name == t))
                        .or_else(|| shown.first().map(|r| r.tag_name.clone()));

                    // 版本 chip（药丸样式：rounded_full）。
                    let mut chips = h_flex().gap_1().flex_wrap();
                    for (ix, r) in shown.iter().enumerate() {
                        let tag = r.tag_name.clone();
                        let active = selected.as_deref() == Some(tag.as_str());
                        let tag_click = tag.clone();
                        chips = chips.child(
                            Button::new(("nchip", ix))
                                .label(tag)
                                .xsmall()
                                .rounded_full()
                                .map(|b| if active { b.primary() } else { b.ghost() })
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    this.notes_tag = Some(tag_click.clone());
                                    cx.notify();
                                })),
                        );
                    }

                    // 正文（选中 release 的 body）。
                    let sel = shown
                        .iter()
                        .find(|r| selected.as_deref() == Some(r.tag_name.as_str()));
                    let title = sel
                        .map(|r| format!("{} {}", self.name, r.tag_name))
                        .unwrap_or_default();
                    let sel_tag = sel.map(|r| r.tag_name.clone()).unwrap_or_default();
                    let body_text = sel
                        .and_then(|r| r.body.clone())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "（无 release notes）".into());
                    // GitHub notes 是 markdown，交给 TextView 解析；id 按选中 tag 区分。
                    let md_id = SharedString::from(format!("card-notes/{}/{}", self.name, sel_tag));

                    let notes = div()
                        .id("nbody")
                        .max_h(px(SCROLL_MAX_H))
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
                                .child(
                                    TextView::markdown(md_id, body_text, window, cx)
                                        .w_full()
                                        .selectable(true),
                                ),
                        )
                        .overflow_y_scrollbar();

                    v_flex().gap_2().child(chips).child(notes).into_any_element()
                }
            }
        };

        // 「全文」→ 复用 tool_table 的对话框（按当前选中版本取 body）。
        let footer = Button::new("fulllog")
            .ghost()
            .w_full()
            .label("在对话框中看全文")
            .icon(Icon::empty().path("icons/ext.svg"))
            .on_click(cx.listener(|this, _ev, window, cx| {
                let picked = if let ReleasesState::Loaded(all) = &this.releases {
                    let shown = this.shown_releases(all);
                    let selected = this
                        .notes_tag
                        .clone()
                        .filter(|t| shown.iter().any(|r| &r.tag_name == t))
                        .or_else(|| shown.first().map(|r| r.tag_name.clone()));
                    selected
                        .and_then(|tag| all.iter().find(|r| r.tag_name == tag))
                        .map(|r| (r.tag_name.clone(), r.body.clone()))
                } else {
                    None
                };
                if let Some((tag, body)) = picked {
                    let name = this.name.clone();
                    show_release_notes(window, cx, &name, &tag, body.as_deref());
                }
            }));

        v_flex()
            .w(px(CARD_W))
            .gap_2()
            .child(header)
            .child(body)
            .child(footer)
            .into_any_element()
    }

    /// 子面板左上角的「返回主菜单」按钮。
    fn back_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        Button::new("card-back")
            .ghost()
            .xsmall()
            .icon(Icon::empty().path("icons/chevL.svg"))
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.panel = CardPanel::Main;
                cx.notify();
            }))
    }
}

impl Render for ToolCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 进入数据面板时懒加载 releases（已加载/加载中则跳过）。
        if matches!(self.panel, CardPanel::Versions | CardPanel::Notes) {
            self.ensure_releases(cx);
        }
        match self.panel {
            CardPanel::Main => self.render_main(window, cx),
            CardPanel::Versions => self.render_versions(window, cx),
            CardPanel::Notes => self.render_notes(window, cx),
        }
    }
}

/// 选中的 tag 相对当前已装版本是否为「回退」（更旧）。current 为 None（未装）时不算回退。
fn is_rollback(tag: &str, current: Option<&str>) -> bool {
    match current {
        // is_up_to_date(Some(tag), cur) == (tag >= cur)；取反即 tag < cur。
        Some(cur) => !version::is_up_to_date(Some(tag), cur),
        None => false,
    }
}
