use std::path::PathBuf;

use gpui::*;
use gpui::prelude::FluentBuilder;
use gpui_component::{
    ActiveTheme, Icon,
    badge::Badge,
    button::{Button, ButtonVariants},
    description_list::{DescriptionList, DescriptionItem},
    input::{Input, InputState},
    link::Link,
    table::{Table, TableState},
    h_flex, v_flex,
};

use crate::core::{config, models::TrackedTool};
use crate::ui::tool_table::{ToolRow, ToolStatus, ToolTableDelegate};

/// 应用的页面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Tools,
    Settings,
    About,
}

pub struct AppView {
    config: crate::core::models::AppConfig,
    current_page: Page,
    table: Entity<TableState<ToolTableDelegate>>,
    owner_input: Entity<InputState>,
    repo_input: Entity<InputState>,
    dir_input: Entity<InputState>,
    // 设置页输入框
    mirror_input: Entity<InputState>,
    default_dir_input: Entity<InputState>,
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = config::load().unwrap_or_default();
        log::info!("从配置加载了 {} 个工具", config.tools.len());

        let mut delegate = ToolTableDelegate::new();
        for tool in &config.tools {
            delegate.rows.push(ToolRow { tool: tool.clone(), status: ToolStatus::Idle, latest: None });
        }
        let table = cx.new(|cx| TableState::new(delegate, window, cx));

        let owner_input = cx.new(|cx| InputState::new(window, cx).placeholder("owner"));
        let repo_input = cx.new(|cx| InputState::new(window, cx).placeholder("repo"));
        // 预填上次使用的解压目录（若有）。
        let default_dir = config.default_install_dir.to_string_lossy().to_string();
        let dir_input = cx.new(|cx| {
            let s = InputState::new(window, cx).placeholder("解压目录，如 C:\\tools\\xxx");
            if default_dir.is_empty() {
                s
            } else {
                s.default_value(default_dir.clone())
            }
        });

        // 设置页输入框
        let mirror_input = cx.new(|cx| {
            let s = InputState::new(window, cx).placeholder("留空表示直接从 GitHub 下载");
            if let Some(mirror) = &config.mirror_prefix {
                if !mirror.is_empty() {
                    return s.default_value(mirror.clone());
                }
            }
            s
        });
        let default_dir_input = cx.new(|cx| {
            let s = InputState::new(window, cx).placeholder("C:\\tools");
            if !default_dir.is_empty() {
                s.default_value(default_dir.clone())
            } else {
                s
            }
        });

        Self {
            config,
            current_page: Page::Tools,
            table,
            owner_input,
            repo_input,
            dir_input,
            mirror_input,
            default_dir_input,
        }
    }

    fn add_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.owner_input.read(cx).value().trim().to_string();
        let repo = self.repo_input.read(cx).value().trim().to_string();
        let dir = self.dir_input.read(cx).value().trim().to_string();
        if owner.is_empty() || repo.is_empty() || dir.is_empty() {
            return;
        }
        let tool = TrackedTool {
            owner,
            repo,
            install_dir: PathBuf::from(&dir),
            asset_pattern: None,
            current_tag: None,
            current_version: None,
            last_checked: None,
        };
        self.config.tools.push(tool.clone());
        // 记住本次解压目录，作为下次默认值。
        self.config.default_install_dir = PathBuf::from(&dir);
        self.table.update(cx, |t, cx| {
            t.delegate_mut().rows.push(ToolRow { tool, status: ToolStatus::Idle, latest: None });
            cx.notify();
        });
        // 清空 owner/repo（保留目录，便于连续添加同目录工具）。
        self.owner_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.repo_input.update(cx, |s, cx| s.set_value("", window, cx));
        if let Err(e) = config::save(&self.config) {
            log::error!("保存配置失败: {e:#}");
        }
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
        self.current_page = page;
        cx.notify();
    }

    fn save_settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let mirror = self.mirror_input.read(cx).value().trim().to_string();
        let default_dir = self.default_dir_input.read(cx).value().trim().to_string();

        self.config.mirror_prefix = if mirror.is_empty() { None } else { Some(mirror) };
        self.config.default_install_dir = PathBuf::from(&default_dir);

        if let Err(e) = config::save(&self.config) {
            log::error!("保存设置失败: {e:#}");
        } else {
            log::info!("设置已保存");
        }
        cx.notify();
    }

    /// 统计有新版本的工具数量。
    fn count_updates_available(&self, cx: &App) -> usize {
        self.table.read(cx).delegate().rows.iter()
            .filter(|r| matches!(r.status, ToolStatus::UpdateAvailable))
            .count()
    }

    /// 左侧图标导航栏（窄竖栏：Logo 块 + 图标在上、文字在下的居中条目 + 圆角高亮）。
    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let sidebar_bg = theme.sidebar;
        let sidebar_border = theme.sidebar_border;
        let logo_bg = theme.primary;
        let logo_fg = theme.primary_foreground;
        let update_count = self.count_updates_available(cx);

        v_flex()
            .h_full()
            .w(px(96.))
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .py_4()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(sidebar_border)
            // Logo 块：深色圆角方块 + 反色图标。
            .child(
                div()
                    .size(px(52.))
                    .mb_2()
                    .rounded(px(14.))
                    .bg(logo_bg)
                    .text_color(logo_fg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::empty().path("icons/logo.svg").size(px(26.)).text_color(logo_fg)),
            )
            .child(self.nav_item(Page::Tools, "icons/home.svg", "工具", update_count, cx))
            .child(self.nav_item(Page::Settings, "icons/settings.svg", "设置", 0, cx))
            .child(self.nav_item(Page::About, "icons/info.svg", "关于", 0, cx))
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
        let accent_fg = theme.sidebar_accent_foreground;
        let idle_fg = theme.sidebar_foreground;
        let fg = if active { accent_fg } else { idle_fg };

        v_flex()
            .id(label)
            .w(px(72.))
            .items_center()
            .justify_center()
            .gap_1()
            .py_2()
            .rounded(px(12.))
            .cursor_pointer()
            .text_color(fg)
            .when(active, |this| this.font_weight(FontWeight::MEDIUM).bg(accent))
            .when(!active, |this| this.hover(|h| h.bg(accent.opacity(0.45))))
            // 图标（含可选角标）。
            .child(
                Badge::new()
                    .count(badge_count)
                    .child(Icon::empty().path(icon_path).size(px(24.)).text_color(fg)),
            )
            .child(div().text_sm().child(label))
            .on_click(cx.listener(move |this, _ev, _window, cx| {
                this.switch_page(page, cx);
            }))
    }

    fn render_tools_page(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .gap_2()
                    .p_2()
                    .child(Input::new(&self.owner_input))
                    .child(Input::new(&self.repo_input))
                    .child(Input::new(&self.dir_input))
                    .child(
                        Button::new("add")
                            .primary()
                            .label("添加")
                            .on_click(cx.listener(|this, _ev, window, cx| this.add_tool(window, cx))),
                    )
                    .child(
                        Button::new("check-all")
                            .label("全部检查")
                            .on_click(cx.listener(|this, _ev, window, cx| this.check_all(window, cx))),
                    )
                    .child(
                        Button::new("update-all")
                            .label("更新全部")
                            .on_click(cx.listener(|this, _ev, window, cx| this.update_all(window, cx))),
                    ),
            )
            .child(div().flex_1().child(Table::new(&self.table)))
    }

    fn render_settings_page(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .p_4()
            .gap_4()
            .child(div().text_2xl().child("设置"))
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_base().child("下载镜像"))
                    .child(div().text_sm().text_color(gpui::rgb(0x666666)).child("填写镜像前缀（如 https://ghproxy.com/），留空直接从 GitHub 下载"))
                    .child(Input::new(&self.mirror_input))
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_base().child("默认安装目录"))
                    .child(div().text_sm().text_color(gpui::rgb(0x666666)).child("添加新工具时的默认解压目录"))
                    .child(Input::new(&self.default_dir_input))
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("save-settings")
                            .primary()
                            .label("保存设置")
                            .on_click(cx.listener(|this, _ev, window, cx| this.save_settings(window, cx)))
                    )
            )
            .child(
                v_flex()
                    .gap_2()
                    .mt_4()
                    .child(div().text_sm().text_color(gpui::rgb(0x999999)).child("注：主题切换和自动检查功能暂未实现"))
            )
    }

    fn render_about_page(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .p_4()
            .gap_4()
            .child(div().text_2xl().child("关于 aForager"))
            .child(
                div()
                    .text_base()
                    .child("一个用于管理 GitHub 上无自动更新功能的小工具的 GUI 应用。")
            )
            .child(
                DescriptionList::new()
                    .child(
                        DescriptionItem::new("版本")
                            .value(env!("CARGO_PKG_VERSION"))
                    )
                    .child(
                        DescriptionItem::new("仓库")
                            .value(
                                Link::new("repo-link")
                                    .href("https://github.com/yourusername/aForager")
                                    .child("GitHub")
                                    .into_any_element()
                            )
                    )
                    .child(
                        DescriptionItem::new("技术栈")
                            .value("Rust • gpui 0.2.2 • gpui-component 0.5.1")
                    )
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_lg().child("依赖致谢"))
                    .child(div().text_sm().child("• gpui - GPU 加速的 UI 框架"))
                    .child(div().text_sm().child("• gpui-component - UI 组件库"))
                    .child(div().text_sm().child("• ureq - HTTP 客户端"))
                    .child(div().text_sm().child("• serde - 序列化框架"))
                    .child(div().text_sm().child("• smol - 异步运行时"))
            )
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .child(self.render_sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .size_full()
                    .child(match self.current_page {
                        Page::Tools => self.render_tools_page(_window, cx).into_any_element(),
                        Page::Settings => self.render_settings_page(_window, cx).into_any_element(),
                        Page::About => self.render_about_page(_window, cx).into_any_element(),
                    })
            )
    }
}
