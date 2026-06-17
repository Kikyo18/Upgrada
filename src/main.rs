// Release 构建用 windows 子系统，避免启动时先闪一个控制台窗口。
// debug 仍保留控制台，便于看 env_logger 的 stderr 日志（验证手段依赖它）。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

mod core;
mod ui;

use gpui::*;
use gpui_component::Root;

use ui::root_view::AppView;

fn main() {
    env_logger::init();

    Application::new().run(|cx: &mut App| {
        // 使用任何 GPUI Component 功能前必须调用。
        gpui_component::init(cx);

        cx.open_window(WindowOptions::default(), |window, cx| {
            let view = cx.new(|cx| AppView::new(window, cx));
            // 窗口的第一层必须是 Root。
            cx.new(|cx| Root::new(view, window, cx))
        })
        .expect("Failed to open window");
    });
}
