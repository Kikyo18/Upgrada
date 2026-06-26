// Release 构建用 windows 子系统，避免启动时先闪一个控制台窗口。
// debug 仍保留控制台，便于看 env_logger 的 stderr 日志（验证手段依赖它）。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

mod core;
mod ui;

use std::rc::Rc;

use gpui::*;
use gpui_component::{Root, Theme, ThemeMode, ThemeSet};

use ui::root_view::AppView;

/// 内置的自定义主题（编译进二进制，用户无需外部文件）。
///
/// 改配色只需编辑 `src/theme.json` 后重新编译。文件结构见 shadcn 主题约定：
/// `themes` 数组里每个条目是一套独立配色，`colors` 里没写的键由库默认值兜底。
/// 当前内容是从 gpui-component 0.5.1 内置 default-theme.json 原样拷贝（即保持现状）。
const CUSTOM_THEME: &str = include_str!("theme.json");

/// 套用内置自定义主题。在 `gpui_component::init` 之后、打开窗口之前调用。
///
/// 0.5.1 没有 `load_themes_from_str`（那是 main 分支的 API），所以走
/// `serde_json` 解析出 `ThemeSet` → 把 light/dark 两套分别写进 `Theme` 的对应槽 →
/// 用 `Theme::change` 套用当前模式。两槽都填好，运行时切换明暗才保留自定义配色。
fn apply_custom_theme(cx: &mut App) {
    let set = match serde_json::from_str::<ThemeSet>(CUSTOM_THEME) {
        Ok(set) => set,
        Err(e) => {
            log::error!("解析 theme.json 失败，沿用库默认主题：{e}");
            return;
        }
    };

    // 分别填入 light/dark 槽。
    let mut filled = 0;
    for config in &set.themes {
        let rc = Rc::new(config.clone());
        match config.mode {
            ThemeMode::Light => {
                Theme::global_mut(cx).light_theme = rc;
                filled += 1;
            }
            ThemeMode::Dark => {
                Theme::global_mut(cx).dark_theme = rc;
                filled += 1;
            }
        }
    }
    if filled == 0 {
        log::warn!("theme.json 中没有任何主题条目，沿用库默认主题");
        return;
    }

    // 按当前模式套用对应槽（启动初始模式跟随系统；用户偏好在 AppView 启动时覆盖）。
    let mode = Theme::global(cx).mode;
    Theme::change(mode, None, cx);

    // Phase 1: 全局旋钮对齐设计稿（字号/圆角）
    let theme = Theme::global_mut(cx);
    theme.font_size = px(13.0); // 设计稿基准 13px
    theme.mono_font_size = px(12.0); // 等宽 12px
    theme.radius = px(8.0); // 默认圆角 8px
    theme.radius_lg = px(12.0); // 大圆角 12px

    // UI 主字体名与根节点 `.font(ui_font())` 对齐：gpui-component 自带组件（tooltip /
    // 右键菜单 / 对话框层）各自读 `theme.font_family`，不走根继承，故这里同步一份。
    // 中文回退仅能在元素 `.font()` 上带（FontFallbacks），theme 只存 family 名——这些
    // 库内组件多为英文/符号，缺中文回退影响可忽略；Windows 上 DirectWrite 系统回退仍兜底。
    theme.font_family = ui::font::ui_font_family();

    log::info!("已套用自定义主题（mode={mode:?}）");
}

fn main() {
    env_logger::init();

    Application::new()
        .with_assets(ui::assets::Assets)
        .run(|cx: &mut App| {
            // 使用任何 GPUI Component 功能前必须调用。
            gpui_component::init(cx);
            // 套用内置自定义主题（改 src/theme.json 即可换配色）。
            apply_custom_theme(cx);

            // 标题栏用 gpui-component 内置 `TitleBar`（见 root_view::render_title_bar）：
            // 它要求 appears_transparent + traffic_light 占位，统一走 `title_bar_options()`，
            // 这样 macOS 红绿灯位置、Windows 透明命中区都对齐组件预期。
            let options = WindowOptions {
                titlebar: Some(gpui_component::TitleBar::title_bar_options()),
                ..WindowOptions::default()
            };

            cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| AppView::new(window, cx));
                // 窗口的第一层必须是 Root。
                cx.new(|cx| Root::new(view, window, cx))
            })
            .expect("Failed to open window");
        });
}
