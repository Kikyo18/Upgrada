use std::path::PathBuf;
use std::time::Duration;

use gpui::*;
use gpui::prelude::FluentBuilder;
use gpui_component::{
    ActiveTheme, Icon, IndexPath, Root, Theme, ThemeMode, WindowExt,
    badge::Badge,
    button::{Button, ButtonVariants},
    description_list::{DescriptionList, DescriptionItem},
    dialog::DialogButtonProps,
    input::{Input, InputState},
    link::Link,
    notification::Notification,
    select::{Select, SelectState},
    table::{Table, TableState},
    h_flex, v_flex,
};

use crate::core::{config, platform, source, models::{InstallDir, TrackedTool, UpdateSource}};
use crate::ui::tool_card::ToolCard;
use crate::ui::tool_table::{ToolRow, ToolStatus, ToolTableDelegate};

/// 更新源的类型选项（添加表单的下拉值）。
const SOURCE_KINDS: [&str; 5] = ["GitHub", "GitLab", "Gitee", "Website", "Manual"];

/// 应用的页面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Tools,
    Library,
    Settings,
    About,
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
const NAV_ITEM_H: f32 = 64.;
const NAV_GAP: f32 = 8.;
const NAV_STRIDE: f32 = NAV_ITEM_H + NAV_GAP;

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
    // 「添加工具」内联表单（Q7 混合输入：粘 URL→解析→回填可编辑字段）
    tool_name_input: Entity<InputState>,
    tool_path_input: Entity<InputState>,
    tool_url_input: Entity<InputState>,
    tool_owner_input: Entity<InputState>,
    tool_repo_input: Entity<InputState>,
    /// 源类型下拉（GitHub/GitLab/Gitee/Website/Manual）。
    source_kind_select: Entity<SelectState<Vec<SharedString>>>,
    /// 工具页「添加工具」内联面板是否展开。
    show_add_tool: bool,
    /// 工具面板展开动画的重播序号（每次打开 +1，让动画从头播）。
    add_tool_seq: usize,
    // 「编辑工具」居中模态表单
    /// 编辑表单是否展开（居中模态）
    show_edit_modal: bool,
    /// 当前编辑的工具索引（None = 添加新工具，Some(idx) = 编辑已有工具）
    edit_tool_idx: Option<usize>,
    edit_name_input: Entity<InputState>,
    edit_dir_input: Entity<InputState>,
    edit_repo_input: Entity<InputState>,
    edit_pattern_input: Entity<InputState>,
    /// 编辑表单的源类型下拉
    edit_source_kind_select: Entity<SelectState<Vec<SharedString>>>,
    /// 目标程序下拉是否展开（多 exe 时）
    edit_exe_expanded: bool,
    /// 高级折叠区（资源匹配）是否展开
    edit_adv_expanded: bool,
    // 设置页
    mirror_input: Entity<InputState>,
    /// 设置页选「默认安装目录」的下拉（值为目录库条目的名称）。
    default_dir_select: Entity<SelectState<Vec<SharedString>>>,
    // 库页面「新增目录」弹窗里的表单输入框
    lib_name_input: Entity<InputState>,
    lib_path_input: Entity<InputState>,
    lib_desc_input: Entity<InputState>,
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 配置路径 = exe 同目录（绿色/便携）；算不出时退回当前目录的 config.json。
        let config_path = config::default_config_path()
            .unwrap_or_else(|_| PathBuf::from("config.json"));
        let mut config = config::load(&config_path).unwrap_or_default();
        log::info!("从配置加载了 {} 个工具", config.tools.len());

        // TODO(gui-rewrite): 演示用假数据 - 展示三种目标程序状态
        // 状态1：单exe锁定（ripgrep）
        if let Some(tool) = config.tools.iter_mut().find(|t| t.name.contains("ripgrep") || t.name.contains("rg")) {
            if tool.exes.is_empty() {
                tool.exes = vec![crate::core::models::ExeCandidate {
                    name: "rg.exe".to_string(),
                    sub_path: "顶层目录".to_string(),
                    size: Some("2.4 MB".to_string()),
                }];
                tool.entry = Some("rg.exe".to_string());
                tool.probe = Some(crate::core::models::ProbeResult {
                    version: "14.1.0".to_string(),
                    method: crate::core::models::ProbeMethod::PE,
                    flag: None,
                    timestamp: "2026-06-22 10:30".to_string(),
                });
            }
        }
        // 状态2：多exe下拉（bat）- 如果配置里没有bat就不演示
        if let Some(tool) = config.tools.iter_mut().find(|t| t.name.contains("bat")) {
            if tool.exes.is_empty() {
                tool.exes = vec![
                    crate::core::models::ExeCandidate {
                        name: "bat.exe".to_string(),
                        sub_path: "顶层目录".to_string(),
                        size: Some("3.1 MB".to_string()),
                    },
                    crate::core::models::ExeCandidate {
                        name: "bat.exe".to_string(),
                        sub_path: "bin/".to_string(),
                        size: Some("3.1 MB".to_string()),
                    },
                ];
                tool.entry = Some("bat.exe".to_string());
            }
        }
        // 状态3：未扫描（zoxide） - exes为空，保持默认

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
                let (src, tag, name) = {
                    let r = &t.delegate().rows[ix];
                    (
                        r.tool.source.clone(),
                        r.tool.current_tag.clone(),
                        r.tool.display_name(),
                    )
                };
                let card = cx.new(|_| ToolCard::new(weak.clone(), ix, src, tag, name));
                t.delegate_mut().cards.push(card);
            }
        });

        // 添加工具表单的输入框。
        let tool_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("展示名，如 ripgrep"));
        let tool_path_input = cx.new(|cx| InputState::new(window, cx).placeholder("本地安装路径，如 C:\\tools\\rg"));
        let tool_url_input = cx.new(|cx| InputState::new(window, cx).placeholder("更新地址，如 https://github.com/BurntSushi/ripgrep"));
        let tool_owner_input = cx.new(|cx| InputState::new(window, cx).placeholder("owner"));
        let tool_repo_input = cx.new(|cx| InputState::new(window, cx).placeholder("repo"));

        // 源类型下拉，默认 GitHub。
        let kind_names: Vec<SharedString> = SOURCE_KINDS.iter().map(|s| SharedString::from(*s)).collect();
        let source_kind_select = cx.new(|cx| {
            SelectState::new(kind_names.clone(), Some(IndexPath::new(0)), window, cx)
        });

        // 目录库的名称列表（设置页默认目录下拉用）+ 默认目录对应的初始选中项。
        let dir_names: Vec<SharedString> = config
            .install_dirs
            .iter()
            .map(|d| SharedString::from(d.name.clone()))
            .collect();
        let default_slot = config
            .install_dirs
            .iter()
            .position(|d| d.path == config.default_install_dir)
            .map(IndexPath::new);
        let default_dir_select = cx.new(|cx| {
            SelectState::new(dir_names, default_slot, window, cx)
        });

        let mirror_input = cx.new(|cx| {
            let s = InputState::new(window, cx).placeholder("留空表示直接从 GitHub 下载");
            if let Some(mirror) = &config.mirror_prefix {
                if !mirror.is_empty() {
                    return s.default_value(mirror.clone());
                }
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
        let edit_repo_input = cx.new(|cx| InputState::new(window, cx).placeholder("如 https://github.com/owner/repo"));
        let edit_pattern_input = cx.new(|cx| InputState::new(window, cx).placeholder("留空自动匹配，或填写子串/正则"));
        let edit_source_kind_select = cx.new(|cx| {
            SelectState::new(kind_names.clone(), Some(IndexPath::new(0)), window, cx)
        });

        Self {
            config,
            config_path,
            current_page: Page::Tools,
            nav_anim_from: Page::Tools,
            nav_anim_seq: 0,
            table,
            tool_name_input,
            tool_path_input,
            tool_url_input,
            tool_owner_input,
            tool_repo_input,
            source_kind_select,
            show_add_tool: false,
            add_tool_seq: 0,
            show_edit_modal: false,
            edit_tool_idx: None,
            edit_name_input,
            edit_dir_input,
            edit_repo_input,
            edit_pattern_input,
            edit_source_kind_select,
            edit_exe_expanded: false,
            edit_adv_expanded: false,
            mirror_input,
            default_dir_select,
            lib_name_input,
            lib_path_input,
            lib_desc_input,
        }
    }

    /// 目录库的名称列表（下拉项）。
    fn dir_names(&self) -> Vec<SharedString> {
        self.config
            .install_dirs
            .iter()
            .map(|d| SharedString::from(d.name.clone()))
            .collect()
    }

    /// 库变更（增/删）后，刷新设置页默认目录下拉的选项并尽量保留选中项。
    fn refresh_dir_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names = self.dir_names();
        let default_name = self
            .config
            .install_dirs
            .iter()
            .find(|d| d.path == self.config.default_install_dir)
            .map(|d| SharedString::from(d.name.clone()));
        self.default_dir_select.update(cx, |s, cx| {
            s.set_items(names, window, cx);
            if let Some(n) = &default_name {
                s.set_selected_value(n, window, cx);
            }
        });
    }

    /// 在目录库里按名称查实际路径。
    fn dir_path_by_name(&self, name: &str) -> Option<PathBuf> {
        self.config
            .install_dirs
            .iter()
            .find(|d| d.name == name)
            .map(|d| d.path.clone())
    }

    /// 打开「新增目录」弹窗。用 `.confirm()`：自带「确定/取消」、点遮罩（旁边）不关闭、无右上角关闭叉。
    fn open_add_dir_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 每次打开先清空，呈现空白表单。
        self.clear_library_inputs(window, cx);

        let weak = cx.entity().downgrade();
        let name_input = self.lib_name_input.clone();
        let path_input = self.lib_path_input.clone();
        let desc_input = self.lib_desc_input.clone();

        window.open_dialog(cx, move |dialog, _window, _cx| {
            let weak_ok = weak.clone();
            let weak_cancel = weak.clone();
            let (name_input, path_input, desc_input) =
                (name_input.clone(), path_input.clone(), desc_input.clone());

            // 一个「标签 + 输入框」竖排字段。
            let field = |label: &str, input: &Entity<InputState>| {
                v_flex()
                    .gap_1()
                    .child(div().text_sm().child(label.to_string()))
                    .child(Input::new(input))
            };

            dialog
                .title("添加目录")
                .w(px(440.))
                .confirm()
                .button_props(
                    DialogButtonProps::default().ok_text("添加").cancel_text("取消"),
                )
                .child(
                    v_flex()
                        .gap_3()
                        .p_2()
                        .child(field("名称", &name_input))
                        // 路径：输入框 + 「浏览…」按钮（打开系统文件夹选择器）。
                        .child({
                            let path_input_for_btn = path_input.clone();
                            v_flex()
                                .gap_1()
                                .child(div().text_sm().child("路径"))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(div().flex_1().child(Input::new(&path_input)))
                                        .child(
                                            Button::new("browse-dir").label("浏览…").on_click(
                                                move |_ev, window, cx| {
                                                    pick_dir_into(&path_input_for_btn, window, cx);
                                                },
                                            ),
                                        ),
                                )
                        })
                        .child(field("描述（可选）", &desc_input)),
                )
                // 确定：校验通过才落库并关闭；名称/路径为空则返回 false 保持弹窗打开。
                .on_ok(move |_ev, window, cx| {
                    let mut committed = false;
                    let _ = weak_ok.update(cx, |this, cx| {
                        committed = this.commit_library_dir(window, cx);
                    });
                    committed
                })
                // 取消：清空表单并关闭。
                .on_cancel(move |_ev, window, cx| {
                    let _ = weak_cancel
                        .update(cx, |this, cx| this.clear_library_inputs(window, cx));
                    true
                })
        });
    }

    /// 读弹窗表单 → 落库 → 持久化 → 刷新下拉。成功返回 true（关闭弹窗），名称/路径为空返回 false（保持打开）。
    fn commit_library_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.lib_name_input.read(cx).value().trim().to_string();
        let path = self.lib_path_input.read(cx).value().trim().to_string();
        let description = self.lib_desc_input.read(cx).value().trim().to_string();
        if name.is_empty() || path.is_empty() {
            return false;
        }
        self.config.install_dirs.push(InstallDir {
            name,
            path: PathBuf::from(&path),
            description,
        });
        if let Err(e) = config::save(&self.config, &self.config_path) {
            log::error!("保存配置失败: {e:#}");
        }
        self.clear_library_inputs(window, cx);
        self.refresh_dir_selects(window, cx);
        cx.notify();
        true
    }

    /// 清空「新增目录」弹窗的三个输入框。
    fn clear_library_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lib_name_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.lib_path_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.lib_desc_input.update(cx, |s, cx| s.set_value("", window, cx));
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

    /// 切换「添加工具」内联面板。打开时重播展开动画（保留输入，便于连续添加）。
    fn toggle_add_tool(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.show_add_tool = !self.show_add_tool;
        if self.show_add_tool {
            self.add_tool_seq = self.add_tool_seq.wrapping_add(1);
        }
        cx.notify();
    }

    /// 解析「更新地址」URL：识别得出就回填源类型 + owner/repo，名称为空时顺带填 repo。
    fn parse_tool_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.tool_url_input.read(cx).value().trim().to_string();
        let Some(src) = source::parse_source_url(&url) else {
            log::info!("无法识别的更新地址：{url}");
            return;
        };
        // 把解析结果回填到可编辑字段（Q7 混合：识别后可核对/修正）。
        let (kind, owner, repo) = match &src {
            UpdateSource::GitHub { owner, repo } => ("GitHub", owner.clone(), repo.clone()),
            UpdateSource::Gitee { owner, repo } => ("Gitee", owner.clone(), repo.clone()),
            UpdateSource::GitLab { project, .. } => ("GitLab", String::new(), project.clone()),
            UpdateSource::Website { .. } => ("Website", String::new(), String::new()),
            UpdateSource::Manual => ("Manual", String::new(), String::new()),
        };
        self.source_kind_select.update(cx, |s, cx| {
            s.set_selected_value(&SharedString::from(kind), window, cx);
        });
        self.tool_owner_input.update(cx, |s, cx| s.set_value(owner.clone(), window, cx));
        self.tool_repo_input.update(cx, |s, cx| s.set_value(repo.clone(), window, cx));
        // 名称留空时默认取 repo。
        if self.tool_name_input.read(cx).value().trim().is_empty() && !repo.is_empty() {
            self.tool_name_input.update(cx, |s, cx| s.set_value(repo.clone(), window, cx));
        }
        cx.notify();
    }

    /// 从表单的「源类型 + owner/repo + url」字段拼出 `UpdateSource`。
    fn build_source(&self, cx: &Context<Self>) -> Option<UpdateSource> {
        let kind = self
            .source_kind_select
            .read(cx)
            .selected_value()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "GitHub".into());
        let owner = self.tool_owner_input.read(cx).value().trim().to_string();
        let repo = self.tool_repo_input.read(cx).value().trim().to_string();
        let url = self.tool_url_input.read(cx).value().trim().to_string();
        match kind.as_str() {
            "GitHub" => {
                if owner.is_empty() || repo.is_empty() {
                    return None;
                }
                Some(UpdateSource::GitHub { owner, repo })
            }
            "Gitee" => {
                if owner.is_empty() || repo.is_empty() {
                    return None;
                }
                Some(UpdateSource::Gitee { owner, repo })
            }
            "GitLab" => {
                if repo.is_empty() {
                    return None;
                }
                // repo 字段当作 project 路径；host 从 URL 取，缺省 gitlab.com。
                let host = source::parse_source_url(&url)
                    .and_then(|s| match s {
                        UpdateSource::GitLab { host, .. } => Some(host),
                        _ => None,
                    })
                    .unwrap_or_else(|| "gitlab.com".into());
                Some(UpdateSource::GitLab { host, project: repo })
            }
            "Website" => Some(UpdateSource::Website {
                url,
                version_regex: None,
                asset_regex: None,
            }),
            "Manual" => Some(UpdateSource::Manual),
            _ => None,
        }
    }

    fn add_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.tool_name_input.read(cx).value().trim().to_string();
        let path = self.tool_path_input.read(cx).value().trim().to_string();
        if path.is_empty() {
            log::info!("添加工具：本地路径为空，忽略");
            return;
        }
        let Some(source) = self.build_source(cx) else {
            log::info!("添加工具：更新源信息不完整，忽略");
            return;
        };
        // 名称缺省取仓库名 / 源类型。
        let name = if name.is_empty() {
            match &source {
                UpdateSource::GitHub { repo, .. } | UpdateSource::Gitee { repo, .. } => repo.clone(),
                UpdateSource::GitLab { project, .. } => {
                    project.rsplit('/').next().unwrap_or(project).to_string()
                }
                _ => source.kind_label().to_string(),
            }
        } else {
            name
        };

        let tool = TrackedTool {
            name,
            install_dir: PathBuf::from(&path),
            source,
            asset_pattern: None,
            current_tag: None,
            current_version: None,
            last_checked: None,
            // TODO(gui-rewrite): 实际扫描目录得到 exes
            exes: Vec::new(),
            entry: None,
            probe: None,
        };
        self.config.tools.push(tool.clone());
        let weak = self.table.downgrade();
        self.table.update(cx, |t, cx| {
            // 新行索引 = 追加前的行数；卡与行同序 push，保证 cards[row_ix] 对齐。
            let ix = t.delegate().rows.len();
            let (src, tag, name) = (
                tool.source.clone(),
                tool.current_tag.clone(),
                tool.display_name(),
            );
            t.delegate_mut().rows.push(ToolRow::new(tool));
            let card = cx.new(|_| ToolCard::new(weak.clone(), ix, src, tag, name));
            t.delegate_mut().cards.push(card);
            cx.notify();
        });
        // 清空表单（便于连续添加）。
        for input in [
            &self.tool_name_input,
            &self.tool_path_input,
            &self.tool_url_input,
            &self.tool_owner_input,
            &self.tool_repo_input,
        ] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if let Err(e) = config::save(&self.config, &self.config_path) {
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
        if page == self.current_page {
            return;
        }
        // 记下旧页作为 pill 滑动起点，并自增序号让动画重播。
        self.nav_anim_from = self.current_page;
        self.nav_anim_seq = self.nav_anim_seq.wrapping_add(1);
        self.current_page = page;
        cx.notify();
    }

    /// 切换明暗主题：翻转当前模式 → `Theme::change` 即时套用 → 写回 `config.theme` 持久化。
    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let to_dark = !cx.theme().is_dark();
        let mode = if to_dark { ThemeMode::Dark } else { ThemeMode::Light };
        Theme::change(mode, Some(window), cx);
        self.config.theme = Some(if to_dark { "dark" } else { "light" }.to_string());
        if let Err(e) = config::save(&self.config, &self.config_path) {
            log::error!("保存主题偏好失败: {e:#}");
        }
        cx.notify();
    }

    fn save_settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let mirror = self.mirror_input.read(cx).value().trim().to_string();
        // 默认目录来自下拉选中的目录库条目（名称 → 路径）。
        let default_dir = self
            .default_dir_select
            .read(cx)
            .selected_value()
            .and_then(|name| self.dir_path_by_name(name));

        self.config.mirror_prefix = if mirror.is_empty() { None } else { Some(mirror) };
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

    /// 渲染编辑表单（居中模态）。
    fn render_edit_modal(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_new = self.edit_tool_idx.is_none();
        let title = if is_new { "添加工具" } else { "编辑工具" };

        let theme = cx.theme();
        let bg = theme.background;
        let border = theme.border;
        let radius_lg = theme.radius_lg;

        // 遮罩层 + 对话框容器
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.5))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _ev, _window, cx| {
                this.close_edit_modal(cx);
            }))
            .child(
                // 对话框（阻止点击事件冒泡到遮罩层）
                div()
                    .w(px(560.))
                    .max_h(relative(0.9))
                    .bg(bg)
                    .rounded(radius_lg)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_ev, _window, _cx| {
                        // Do nothing to prevent click from propagating
                    })
                    .child(
                        v_flex()
                            .size_full()
                            // 头部：标题 + 关闭按钮
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .p_4()
                                    .border_b_1()
                                    .border_color(border)
                                    .child(
                                        div()
                                            .text_lg()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(title)
                                    )
                                    .child(
                                        Button::new("close-edit")
                                            .ghost()
                                            .icon(Icon::empty().path("icons/x.svg"))
                                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                                this.close_edit_modal(cx);
                                            }))
                                    )
                            )
                            // 滚动体：表单内容
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_y_hidden()
                                    .overflow_x_hidden()
                                    .child(self.render_edit_form(cx))
                            )
                            // 底部：取消 / 保存按钮
                            .child(
                                h_flex()
                                    .justify_end()
                                    .gap_2()
                                    .p_4()
                                    .border_t_1()
                                    .border_color(border)
                                    .child(
                                        Button::new("cancel-edit")
                                            .ghost()
                                            .label("取消")
                                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                                this.close_edit_modal(cx);
                                            }))
                                    )
                                    .child(
                                        Button::new("save-edit")
                                            .primary()
                                            .label("保存")
                                            .on_click(cx.listener(|this, _ev, window, cx| {
                                                this.save_edit_form(window, cx);
                                            }))
                                    )
                            )
                    )
            )
    }

    /// 渲染编辑表单内容。
    fn render_edit_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tool = self.edit_tool_idx.and_then(|idx| self.config.tools.get(idx));

        v_flex()
            .gap_4()
            .p_4()
            // 名称
            .child(self.render_form_field("名称", &self.edit_name_input, None))
            // 安装目录
            .child(self.render_form_field_with_browse("安装目录", &self.edit_dir_input))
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
    ) -> impl IntoElement {
        v_flex()
            .gap_1()
            .child(div().text_sm().child(label))
            .when_some(hint, |this, h| {
                this.child(div().text_xs().text_color(gpui::rgb(0x999999)).child(h))
            })
            .child(Input::new(input))
    }

    /// 渲染带浏览按钮的表单字段。
    fn render_form_field_with_browse(
        &self,
        label: &'static str,
        input: &Entity<InputState>,
    ) -> impl IntoElement {
        let input_for_btn = input.clone();
        v_flex()
            .gap_1()
            .child(div().text_sm().child(label))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(input)))
                    .child(
                        Button::new("browse-edit-dir")
                            .ghost()
                            .label("浏览…")
                            .on_click(move |_ev, window, cx| {
                                pick_dir_into(&input_for_btn, window, cx);
                            })
                    )
            )
    }

    /// 渲染目标程序字段（三种状态：未扫描 / 单exe锁定 / 多exe下拉）。
    fn render_entry_field(
        &self,
        tool: Option<&TrackedTool>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let empty_vec = Vec::new();
        let exes = tool.map(|t| &t.exes).unwrap_or(&empty_vec);

        v_flex()
            .gap_1()
            .child(div().text_sm().child("目标程序"))
            .when(exes.len() > 1, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.info)
                        .child(format!("目录里有 {} 个可执行文件，请选择一个", exes.len()))
                )
            })
            .child(
                if exes.is_empty() {
                    // 状态3：未扫描提示
                    div()
                        .p_3()
                        .rounded(theme.radius)
                        .bg(theme.secondary)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(Icon::empty().path("icons/file.svg").text_color(theme.muted_foreground))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child("先选好安装目录，再扫描可执行文件")
                                )
                        )
                        .into_any_element()
                } else if exes.len() == 1 {
                    // 状态1：单exe锁定态
                    let exe = &exes[0];
                    div()
                        .p_3()
                        .rounded(theme.radius)
                        .bg(theme.secondary)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(Icon::empty().path("icons/file.svg"))
                                .child(
                                    v_flex()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_family(theme.mono_font_family.clone())
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(exe.name.clone())
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("{} · {}",
                                                    exe.size.as_deref().unwrap_or("—"),
                                                    exe.sub_path
                                                ))
                                        )
                                )
                        )
                        .into_any_element()
                } else {
                    // 状态2：多exe下拉选择器
                    self.render_exe_dropdown(tool.unwrap(), cx).into_any_element()
                }
            )
    }

    /// 渲染多exe下拉选择器。
    fn render_exe_dropdown(
        &self,
        tool: &TrackedTool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let selected = tool.exes.iter()
            .find(|e| Some(&e.name) == tool.entry.as_ref())
            .or_else(|| tool.exes.first());

        div()
            .relative()
            .child(
                // 触发器
                Button::new("exe-dropdown-trigger")
                    .ghost()
                    .w_full()
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.edit_exe_expanded = !this.edit_exe_expanded;
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(Icon::empty().path("icons/file.svg"))
                                    .when_some(selected, |this, exe| {
                                        this.child(
                                            v_flex()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_family(theme.mono_font_family.clone())
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(exe.name.clone())
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!("{} · {}",
                                                            exe.size.as_deref().unwrap_or("—"),
                                                            exe.sub_path
                                                        ))
                                                )
                                        )
                                    })
                            )
                            .child(
                                Icon::empty()
                                    .path("icons/chevron-down.svg")
                                    .when(self.edit_exe_expanded, |ic| {
                                        ic.text_color(theme.primary)
                                    })
                            )
                    )
            )
            .when(self.edit_exe_expanded, |container| {
                container.child(
                    // 下拉菜单
                    div()
                        .absolute()
                        .top_full()
                        .left_0()
                        .right_0()
                        .mt_1()
                        .bg(theme.background)
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .child(
                            v_flex()
                                .children(
                                    tool.exes.iter().enumerate().map(|(i, exe)| {
                                        let is_selected = Some(&exe.name) == tool.entry.as_ref();
                                        let exe_name = exe.name.clone();
                                        let exe_sub = exe.sub_path.clone();
                                        let exe_size = exe.size.clone();
                                        Button::new(("exe-item", i))
                                            .ghost()
                                            .w_full()
                                            .when(i > 0, |b| b.border_t_1().border_color(theme.border))
                                            .when(is_selected, |b| b.primary())
                                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                if let Some(_idx) = this.edit_tool_idx {
                                                    // TODO(gui-rewrite): 写回 tool.entry
                                                    log::info!("选中exe: {}", exe_name);
                                                }
                                                this.edit_exe_expanded = false;
                                                cx.notify();
                                            }))
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(
                                                        div()
                                                            .w(px(16.))
                                                            .when(is_selected, |this| {
                                                                this.child(
                                                                    Icon::empty()
                                                                        .path("icons/check.svg")
                                                                        .size(px(14.))
                                                                        .text_color(theme.primary)
                                                                )
                                                            })
                                                    )
                                                    .child(
                                                        v_flex()
                                                            .flex_1()
                                                            .gap_0p5()
                                                            .child(
                                                                div()
                                                                    .text_sm()
                                                                    .font_family(theme.mono_font_family.clone())
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .child(exe.name.clone())
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme.muted_foreground)
                                                                    .child(exe_sub)
                                                            )
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(theme.muted_foreground)
                                                            .child(exe_size.unwrap_or_else(|| "—".to_string()))
                                                    )
                                            )
                                    })
                                )
                        )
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

        v_flex()
            .gap_1()
            .child(div().text_sm().child("本地版本"))
            .child(
                div()
                    .p_3()
                    .rounded(theme.radius)
                    .bg(theme.secondary)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        if let Some(p) = probe {
                            h_flex()
                                .gap_3()
                                .items_center()
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .gap_1()
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_base()
                                                        .font_family(theme.mono_font_family.clone())
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(p.version.clone())
                                                )
                                                .child(
                                                    div()
                                                        .px(px(8.))
                                                        .py(px(3.))
                                                        .text_size(px(10.5))
                                                        .rounded_full()
                                                        .bg(match p.method {
                                                            crate::core::models::ProbeMethod::PE => gpui::rgb(0xe0f2fe),
                                                            crate::core::models::ProbeMethod::Exec => gpui::rgb(0xfef3c7),
                                                        })
                                                        .child(match p.method {
                                                            crate::core::models::ProbeMethod::PE => "PE 资源",
                                                            crate::core::models::ProbeMethod::Exec => "执行 --version",
                                                        })
                                                )
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("探测于 {}", p.timestamp))
                                        )
                                )
                                .child(
                                    Button::new("reprobe")
                                        .ghost()
                                        .label("重新探测")
                                        .on_click(cx.listener(|_this, _ev, _window, _cx| {
                                            // TODO(gui-rewrite): 重新探测逻辑
                                            log::info!("重新探测本地版本");
                                        }))
                                )
                                .into_any_element()
                        } else {
                            h_flex()
                                .gap_3()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child("尚未探测本地版本")
                                )
                                .child(
                                    Button::new("probe")
                                        .ghost()
                                        .label("探测")
                                        .on_click(cx.listener(|_this, _ev, _window, _cx| {
                                            // TODO(gui-rewrite): 探测逻辑
                                            log::info!("探测本地版本");
                                        }))
                                )
                                .into_any_element()
                        }
                    )
            )
    }

    /// 渲染更新源段控。
    fn render_source_segment(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();

        v_flex()
            .gap_1()
            .child(div().text_sm().child("更新源"))
            .child(
                h_flex()
                    .gap_2()
                    .p_1()
                    .rounded(theme.radius)
                    .bg(theme.secondary)
                    .child(
                        Button::new("src-github")
                            .label("GitHub")
                            .primary()
                            .rounded(px(6.))
                    )
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("GitLab / Gitee / Website / Manual (即将)")
                    )
            )
    }

    /// 渲染仓库URL字段（带实时解析预览）。
    fn render_repo_url_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let url = self.edit_repo_input.read(cx).value();

        // 简单解析逻辑（实际应该调用 source::parse_source_url）
        let parse_result = if url.trim().is_empty() {
            None
        } else if url.contains("github.com") {
            Some(("GitHub", "owner", "repo"))
        } else {
            Some(("Unknown", "", ""))
        };

        v_flex()
            .gap_1()
            .child(div().text_sm().child("仓库 URL"))
            .child(Input::new(&self.edit_repo_input))
            .when_some(parse_result, |this, (kind, owner, repo)| {
                this.child(
                    div()
                        .mt_1()
                        .p_2()
                        .rounded(theme.radius)
                        .bg(if owner.is_empty() {
                            gpui::rgb(0xfee2e2)
                        } else {
                            gpui::rgb(0xdcfce7)
                        })
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .text_xs()
                                .child(
                                    Icon::empty()
                                        .path(if owner.is_empty() { "icons/alert-circle.svg" } else { "icons/check.svg" })
                                        .size(px(14.))
                                )
                                .child(
                                    if owner.is_empty() {
                                        "无法解析，请检查URL格式".to_string()
                                    } else {
                                        format!("{} → {} / {}", kind, owner, repo)
                                    }
                                )
                        )
                )
            })
    }

    /// 渲染资源匹配高级折叠区。
    fn render_asset_matching(
        &self,
        _tool: Option<&TrackedTool>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();

        v_flex()
            .gap_2()
            .child(
                // 折叠区头部
                Button::new("toggle-asset-matching")
                    .ghost()
                    .w_full()
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.edit_adv_expanded = !this.edit_adv_expanded;
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("高级：资源匹配规则")
                            )
                            .child(
                                Icon::empty()
                                    .path("icons/chevron-down.svg")
                                    .when(self.edit_adv_expanded, |ic| {
                                        ic.text_color(theme.primary)
                                    })
                            )
                    )
            )
            .when(self.edit_adv_expanded, |this| {
                this.child(
                    v_flex()
                        .gap_3()
                        .p_3()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            v_flex()
                                .gap_1()
                                .child(div().text_sm().child("匹配规则"))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("留空自动按平台匹配，或填写子串/正则覆盖")
                                )
                                .child(Input::new(&self.edit_pattern_input))
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .child(div().text_sm().child("当前平台"))
                                .child(
                                    div()
                                        .p_2()
                                        .rounded(theme.radius)
                                        .bg(theme.secondary)
                                        .text_xs()
                                        .font_family(theme.mono_font_family.clone())
                                        .child(
                                            if let Some(p) = &self.config.platform {
                                                format!("{} / {} / v{}",
                                                    p.os,
                                                    p.arch,
                                                    p.amd64_level.unwrap_or(1)
                                                )
                                            } else {
                                                "未探测".to_string()
                                            }
                                        )
                                )
                        )
                        .child(
                            div()
                                .p_2()
                                .rounded(theme.radius)
                                .bg(gpui::rgb(0xe0f2fe))
                                .text_xs()
                                .child("匹配预览：自动匹配（TODO）")
                        )
                )
            })
    }

    /// 保存编辑表单。
    fn save_edit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.edit_name_input.read(cx).value().trim().to_string();
        let dir = self.edit_dir_input.read(cx).value().trim().to_string();
        let repo_url = self.edit_repo_input.read(cx).value().trim().to_string();

        if name.is_empty() || dir.is_empty() {
            log::info!("表单验证失败：名称或目录为空");
            window.push_notification(
                Notification::error("请填写名称和安装目录"),
                cx,
            );
            return;
        }

        // 构建更新源
        let source = if !repo_url.is_empty() {
            match crate::core::source::parse_source_url(&repo_url) {
                Some(s) => s,
                None => {
                    log::warn!("解析仓库 URL 失败");
                    window.push_notification(
                        Notification::error("无效的仓库 URL"),
                        cx,
                    );
                    return;
                }
            }
        } else {
            log::info!("仓库 URL 为空，无法保存");
            window.push_notification(
                Notification::error("请填写仓库 URL"),
                cx,
            );
            return;
        };

        let tool = crate::core::models::TrackedTool {
            name: name.clone(),
            install_dir: std::path::PathBuf::from(dir.clone()),
            source,
            asset_pattern: None,
            current_tag: None,
            current_version: None,
            last_checked: None,
            exes: Vec::new(),
            entry: None,
            probe: None,
        };

        // 添加新工具或更新现有工具
        if let Some(idx) = self.edit_tool_idx {
            // 编辑现有工具
            if let Some(existing) = self.config.tools.get_mut(idx) {
                *existing = tool.clone();
                log::info!("更新工具：{}", tool.name);

                // 同步更新表格
                self.table.update(cx, |t, _cx| {
                    if let Some(row) = t.delegate_mut().rows.get_mut(idx) {
                        row.tool = tool.clone();
                    }
                });
            }
        } else {
            // 添加新工具
            self.config.tools.push(tool.clone());
            log::info!("添加工具：{}", tool.name);

            // 添加到表格
            let weak = self.table.downgrade();
            self.table.update(cx, |t, cx| {
                let row_idx = t.delegate().rows.len();
                t.delegate_mut().rows.push(ToolRow::new(tool.clone()));

                // 为新行创建卡片
                let (src, tag, name) = (
                    tool.source.clone(),
                    tool.current_tag.clone(),
                    tool.name.clone(),
                );
                let card = cx.new(|_| ToolCard::new(weak.clone(), row_idx, src, tag, name));
                t.delegate_mut().cards.push(card);
            });
        }

        // 保存配置到文件
        if let Err(e) = crate::core::config::save(&self.config, &self.config_path) {
            log::error!("保存配置失败：{}", e);
            window.push_notification(
                Notification::error(format!("保存失败: {}", e)),
                cx,
            );
            return;
        }

        self.close_edit_modal(cx);

        // Toast 提示
        window.push_notification(
            Notification::success(format!("已保存：{}", name)),
            cx,
        );
    }
    fn count_updates_available(&self, cx: &App) -> usize {
        self.table.read(cx).delegate().rows.iter()
            .filter(|r| matches!(r.status, ToolStatus::UpdateAvailable))
            .count()
    }

    /// 打开编辑表单（居中模态）。
    fn open_edit_modal(&mut self, tool_idx: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_tool_idx = tool_idx;
        self.show_edit_modal = true;

        // 如果是编辑现有工具，预填表单
        if let Some(idx) = tool_idx {
            if let Some(tool) = self.config.tools.get(idx) {
                self.edit_name_input.update(cx, |s, cx| {
                    s.set_value(tool.name.clone(), window, cx)
                });
                self.edit_dir_input.update(cx, |s, cx| {
                    s.set_value(tool.install_dir.to_string_lossy().to_string(), window, cx)
                });
                // TODO(gui-rewrite): 预填源类型和仓库URL
            }
        } else {
            // 添加新工具，清空表单
            self.edit_name_input.update(cx, |s, cx| s.set_value("", window, cx));
            self.edit_dir_input.update(cx, |s, cx| s.set_value("", window, cx));
            self.edit_repo_input.update(cx, |s, cx| s.set_value("", window, cx));
            self.edit_pattern_input.update(cx, |s, cx| s.set_value("", window, cx));
        }

        cx.notify();
    }

    /// 关闭编辑表单。
    fn close_edit_modal(&mut self, cx: &mut Context<Self>) {
        self.show_edit_modal = false;
        self.edit_tool_idx = None;
        self.edit_exe_expanded = false;
        self.edit_adv_expanded = false;
        cx.notify();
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
            .h(px(NAV_ITEM_H))
            .rounded(theme.radius_lg)
            .bg(accent)
            .with_animation(
                ("nav-pill", self.nav_anim_seq),
                Animation::new(Duration::from_millis(220)).with_easing(ease_in_out),
                move |this, delta| this.top(px(from_y + (to_y - from_y) * delta)),
            );

        v_flex()
            .h_full()
            .w(px(88.))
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
                    .size(px(48.))
                    .mb_2()
                    .rounded(px(14.))
                    .bg(logo_bg)
                    .text_color(logo_fg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::empty().path("icons/logo.svg").size(px(26.)).text_color(logo_fg)),
            )
            // 导航区：相对定位容器，pill 在底层，条目在其上。
            .child(
                v_flex()
                    .relative()
                    .w(px(64.))
                    .gap(px(NAV_GAP))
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
        let accent_fg = theme.sidebar_accent_foreground;
        let idle_fg = theme.sidebar_foreground;
        let fg = if active { accent_fg } else { idle_fg };

        // 文字颜色/字重仍随 active 即时切换；背景高亮由底层滑动 pill 负责，
        // 所以这里 `relative()` 抬到 pill 之上，且自身不画背景。
        v_flex()
            .id(label)
            .relative()
            .w_full()
            .h(px(NAV_ITEM_H))
            .items_center()
            .justify_center()
            .gap_1()
            .rounded(theme.radius_lg)
            .cursor_pointer()
            .text_color(fg)
            .when(active, |this| this.font_weight(FontWeight::MEDIUM))
            .when(!active, |this| this.hover(|h| h.bg(accent.opacity(0.25))))
            // 图标（含可选角标）。
            .child(
                Badge::new()
                    .count(badge_count)
                    .child(Icon::empty().path(icon_path).size(px(24.)).text_color(fg)),
            )
            .child(div().text_size(px(12.)).child(label))
            .on_click(cx.listener(move |this, _ev, _window, cx| {
                this.switch_page(page, cx);
            }))
    }

    fn render_tools_page(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            // 工具栏：添加工具（切换内联面板）+ 批量操作。
            .child(
                h_flex()
                    .gap_2()
                    .p_2()
                    .items_center()
                    .child(
                        Button::new("add-tool-modal")
                            .label("添加工具")
                            .icon(Icon::empty().path("icons/plus.svg"))
                            .primary()  // variant 应该在最后
                            .px(px(13.))
                            .py(px(7.))
                            .text_size(px(13.))
                            .rounded(px(8.))
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.open_edit_modal(None, window, cx)
                            })),
                    )
                    .child(
                        Button::new("toggle-add-tool-inline")
                            .ghost()
                            .label(if self.show_add_tool { "收起内联表单" } else { "内联表单" })
                            .px(px(13.))
                            .py(px(7.))
                            .text_size(px(13.))
                            .rounded(px(8.))
                            .on_click(cx.listener(|this, _ev, window, cx| this.toggle_add_tool(window, cx))),
                    )
                    .child(
                        Button::new("check-all")
                            .ghost()
                            .icon(Icon::empty().path("icons/refresh.svg"))
                            .label("全部检查")
                            .px(px(13.))
                            .py(px(7.))
                            .text_size(px(13.))
                            .rounded(px(8.))
                            .on_click(cx.listener(|this, _ev, window, cx| this.check_all(window, cx))),
                    )
                    .child(
                        Button::new("update-all")
                            .ghost()
                            .label("更新全部")
                            .px(px(13.))
                            .py(px(7.))
                            .text_size(px(13.))
                            .rounded(px(8.))
                            .on_click(cx.listener(|this, _ev, window, cx| this.update_all(window, cx))),
                    )
                    // 右侧：明暗主题切换（图标随当前模式：暗→太阳，亮→月亮）。
                    .child(div().flex_1())
                    .child(
                        Button::new("toggle-theme")
                            .ghost()
                            .icon(Icon::empty().path(if cx.theme().is_dark() {
                                "icons/sun.svg"
                            } else {
                                "icons/moon.svg"
                            }))
                            .px(px(13.))
                            .py(px(7.))
                            .text_size(px(13.))
                            .rounded(px(8.))
                            .on_click(cx.listener(|this, _ev, window, cx| this.toggle_theme(window, cx))),
                    ),
            )
            // 添加工具内联面板（展开 + 淡入）。
            .when(self.show_add_tool, |this| {
                this.child(collapsible(self.add_tool_seq, 320., self.render_add_tool_form(cx)))
            })
            .child(div().flex_1().child(
                Table::new(&self.table)
                    // TODO(gui-rewrite): Phase 5 - 表格调参
                    // gpui-component 0.5.1 的 Table 没有 with_size/bordered 方法
                    // 行高由 delegate 的 Size 控制，边框由主题控制
            ))
    }

    /// 「添加工具」内联表单：本地路径(锚点) + 更新地址(粘 URL→解析回填) + 可编辑源字段。
    fn render_add_tool_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let path_input_for_btn = self.tool_path_input.clone();
        let muted = gpui::rgb(0x666666);
        v_flex()
            .gap_3()
            .mx_2()
            .mb_2()
            .p_3()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary)
            // 展示名
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_sm().child("名称"))
                    .child(Input::new(&self.tool_name_input)),
            )
            // 本地路径 + 浏览（锚点）
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_sm().child("本地路径"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.tool_path_input)))
                            .child(
                                Button::new("browse-tool-dir").label("浏览…").on_click(
                                    move |_ev, window, cx| {
                                        pick_dir_into(&path_input_for_btn, window, cx);
                                    },
                                ),
                            ),
                    ),
            )
            // 更新地址 + 解析
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_sm().child("更新地址"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.tool_url_input)))
                            .child(
                                Button::new("parse-url").label("解析").on_click(
                                    cx.listener(|this, _ev, window, cx| this.parse_tool_url(window, cx)),
                                ),
                            ),
                    ),
            )
            // 解析后回填、可编辑：源类型 + owner/repo
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(
                        v_flex()
                            .gap_1()
                            .w(px(120.))
                            .child(div().text_sm().child("源类型"))
                            .child(Select::new(&self.source_kind_select).placeholder("源类型")),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .flex_1()
                            .child(div().text_sm().text_color(muted).child("owner"))
                            .child(Input::new(&self.tool_owner_input)),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .flex_1()
                            .child(div().text_sm().text_color(muted).child("repo / project"))
                            .child(Input::new(&self.tool_repo_input)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("add")
                            .primary()
                            .label("添加")
                            .on_click(cx.listener(|this, _ev, window, cx| this.add_tool(window, cx))),
                    ),
            )
            .into_any_element()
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
                    .child(div().text_sm().text_color(gpui::rgb(0x666666)).child("从「库」里选择，作为添加新工具时的默认解压目录"))
                    .child(if self.config.install_dirs.is_empty() {
                        div()
                            .text_sm()
                            .text_color(gpui::rgb(0x999999))
                            .child("（暂无目录，请先到「库」页面添加）")
                            .into_any_element()
                    } else {
                        div()
                            .w(px(280.))
                            .child(Select::new(&self.default_dir_select).placeholder("选择默认目录"))
                            .into_any_element()
                    })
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
                    .child(div().text_sm().text_color(gpui::rgb(0x999999)).child("注：自动检查功能暂未实现（主题切换在工具页右上角）"))
            )
    }

    fn render_library_page(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = gpui::rgb(0x666666);

        // 已有目录列表（每行：名称 + 路径 +（描述）+ 删除）。
        let mut list = v_flex().gap_1();
        if self.config.install_dirs.is_empty() {
            list = list.child(
                div()
                    .text_sm()
                    .text_color(gpui::rgb(0x999999))
                    .child("还没有目录，点上面「添加目录」建一个吧。"),
            );
        } else {
            for (ix, d) in self.config.install_dirs.iter().enumerate() {
                let name = SharedString::from(d.name.clone());
                let path = SharedString::from(d.path.to_string_lossy().to_string());
                let desc = d.description.clone();
                list = list.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .py_1p5()
                        .child(div().w(px(140.)).flex_shrink_0().child(name))
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_0p5()
                                .child(div().text_sm().text_color(muted).child(path))
                                .when(!desc.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .text_xs()
                                            .text_color(gpui::rgb(0x999999))
                                            .child(SharedString::from(desc)),
                                    )
                                }),
                        )
                        .child(
                            Button::new(("del-dir", ix)).label("删除").on_click(
                                cx.listener(move |this, _ev, window, cx| {
                                    this.remove_library_dir(ix, window, cx)
                                }),
                            ),
                        ),
                );
            }
        }

        v_flex()
            .size_full()
            .p_4()
            .gap_4()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_2xl().child("目录库"))
                    .child(
                        Button::new("add-dir")
                            .primary()
                            .label("添加目录")
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.open_add_dir_dialog(window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("定义多组命名安装目录；添加工具、设置默认目录时可直接选择。"),
            )
            .child(list)
    }

    fn render_about_page(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = gpui::rgb(0x666666);
        // 平台信息（首次缺失已自动探测；此处展示 + 提供重新探测）。
        let p = self.config.platform.clone();
        let platform_rows = {
            let os = p.as_ref().map(|p| p.os_display.clone())
                .filter(|s| !s.is_empty())
                .or_else(|| p.as_ref().map(|p| p.os.clone()))
                .unwrap_or_else(|| "—".into());
            let arch = p.as_ref().map(|p| p.arch.clone()).unwrap_or_else(|| "—".into());
            let level = p
                .as_ref()
                .and_then(|p| p.amd64_level)
                .map(|l| format!("v{l}"))
                .unwrap_or_else(|| "—".into());
            DescriptionList::new()
                .child(DescriptionItem::new("系统").value(os))
                .child(DescriptionItem::new("架构").value(arch))
                .child(DescriptionItem::new("微架构").value(level))
        };

        v_flex()
            .size_full()
            .p_4()
            .gap_4()
            .child(div().text_2xl().child("关于 aForager"))
            .child(
                div()
                    .text_base()
                    .child("一个用于管理无自动更新功能的小工具的 GUI 应用。")
            )
            // 平台信息卡片
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_lg().child("平台信息"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child("首次运行已自动探测；更换硬件/系统后可手动重新探测。"),
                    )
                    .child(platform_rows)
                    .child(
                        h_flex().child(
                            Button::new("redetect-platform")
                                .label("重新探测")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.redetect_platform(cx)
                                })),
                        ),
                    ),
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

/// 内联展开面板：把 `content` 包进一个会「展开 + 淡入」的容器。
///
/// `seq` 作为动画 id 的一部分——每次面板打开时让调用方 +1，使动画从头重播
/// （`with_animation` 用 ElementId 缓存进度，同 id 不会重放）。`max_h` 是内容
/// 高度上限的估值：展开过程中按 `delta` 比例约束高度并裁剪溢出，营造「撑开」感；
/// 最后一帧（`delta` 收敛到 1）放开高度约束改用自然高度，避免估值偏差导致裁切或留白。
fn collapsible(seq: usize, max_h: f32, content: AnyElement) -> impl IntoElement {
    div().child(content).with_animation(
        ("collapsible", seq),
        Animation::new(Duration::from_millis(260)).with_easing(ease_out_quint()),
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
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let value = path.to_string_lossy().to_string();
            let _ = cx.update(|window, cx| {
                input.update(cx, |st, cx| st.set_value(value, window, cx));
            });
        })
        .detach();
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = h_flex()
            .size_full()
            .child(self.render_sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .size_full()
                    .child(match self.current_page {
                        Page::Tools => self.render_tools_page(window, cx).into_any_element(),
                        Page::Library => self.render_library_page(window, cx).into_any_element(),
                        Page::Settings => self.render_settings_page(window, cx).into_any_element(),
                        Page::About => self.render_about_page(window, cx).into_any_element(),
                    })
            );

        // gpui-component 0.5.1 的 `Root::render` 只画子视图，**不会**自动画对话框/通知/抽屉层；
        // 必须由根视图把这些层叠上去，否则 `open_dialog` / `push_notification` 全是空响应。
        div()
            .size_full()
            .child(content)
            .when(self.show_edit_modal, |root| {
                root.child(self.render_edit_modal(window, cx))
            })
            .children(Root::render_notification_layer(window, cx))
            .children(Root::render_dialog_layer(window, cx))
    }
}
