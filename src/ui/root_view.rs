use std::path::PathBuf;

use gpui::*;
use gpui_component::{
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    table::{Table, TableState},
    h_flex, v_flex,
};

use crate::core::{config, models::TrackedTool};
use crate::ui::tool_table::{ToolRow, ToolStatus, ToolTableDelegate};

pub struct AppView {
    config: crate::core::models::AppConfig,
    table: Entity<TableState<ToolTableDelegate>>,
    owner_input: Entity<InputState>,
    repo_input: Entity<InputState>,
    dir_input: Entity<InputState>,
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

        Self { config, table, owner_input, repo_input, dir_input }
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
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                    ),
            )
            .child(div().flex_1().child(Table::new(&self.table)))
    }
}
