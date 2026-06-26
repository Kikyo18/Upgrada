//! 编译进二进制的图标资源（SVG）。
//!
//! gpui 渲染 SVG 的方式：把矢量图栅格化后**只取 alpha 通道当蒙版**，再用元素的
//! `text_color` 整体上色（见 `gpui::svg_renderer`）。所以这些 lucide 线性图标只要用
//! `stroke="currentColor"` 描边即可，最终颜色由主题决定——**不在图标里写死颜色**，
//! 与项目「改 JSON 即换配色」的主题哲学一致。
//!
//! 路径约定沿用 gpui-component 的 `icons/<name>.svg`；用 `Icon::empty().path(...)` 引用。
//! 注册方式见 `main.rs` 的 `Application::new().with_assets(Assets)`。未命中的路径返回
//! `Ok(None)`（与「没注册资源源」时行为一致：渲染空白、不 panic），所以不会影响
//! gpui-component 内部那些我们没提供的图标（对话框关闭键、滚动条等仍按原样留空）。

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

/// 自定义图标资源源。
pub struct Assets;

/// 生成 `("icons/<name>.svg", <bytes>)` 条目；字节在编译期嵌入。
macro_rules! icon {
    ($name:literal) => {
        (
            concat!("icons/", $name, ".svg"),
            include_bytes!(concat!("../../assets/icons/", $name, ".svg")).as_slice(),
        )
    };
}

/// 当前内置的图标集合。
///
/// 前 5 枚是左侧导航栏用;其余对齐 `design/my.html` 的 `<symbol>` 集——工具栏、状态、
/// 右键菜单与后续 ⋯ 卡(子任务 tool-card-view)都从这里取图标。新增图标只需把 SVG
/// 放进 `assets/icons/` 再在此登记一行。
const ICONS: &[(&str, &[u8])] = &[
    // —— 左侧导航 ——
    icon!("logo"),     // Logo 块：package-check
    icon!("home"),     // 工具
    icon!("library"),  // 库
    icon!("settings"), // 设置
    icon!("info"),     // 关于
    // —— 通用动作 / 工具栏 ——
    icon!("box"),     // 包裹
    icon!("link"),    // 网站源（my.html `#i-link`）
    icon!("down"),    // 下载并安装
    icon!("refresh"), // 检查更新
    icon!("rotate"),  // 重新安装
    icon!("plus"),    // 添加
    icon!("ext"),     // 外链（仓库 / release 页）
    icon!("arrow"),   // 当前 → 最新
    // —— 主题切换 ——
    icon!("sun"),  // 浅色
    icon!("moon"), // 深色
    // —— ⋯ 卡 / 面板导航（供 tool-card-view 复用）——
    icon!("chev"),         // 展开（下）
    icon!("chevL"),        // 返回（左）
    icon!("chevR"),        // 进入（右）
    icon!("save"),         // 更新前备份
    icon!("flask"),        // 测试版通道
    icon!("note"),         // 更新日志
    icon!("clock"),        // 选择版本
    icon!("dots"),         // 行尾 ⋯（kebab）
    icon!("x"),            // 关闭
    icon!("file"),         // 目标程序
    icon!("check"),        // 成功 / 已选中
    icon!("alert-circle"), // 错误提示
    icon!("search"),       // 本地版本探测
    icon!("chevron-down"), // 下拉展开
    // —— 右键菜单管理项 ——
    icon!("folder"), // 在资源管理器中打开
    icon!("edit"),   // 编辑
    icon!("eyeoff"), // 忽略此版本
    icon!("trash"),  // 从列表移除
    // —— 标题栏窗口控制（gpui-component TitleBar 用 IconName::Window* → 这些路径）——
    icon!("window-minimize"), // 最小化
    icon!("window-maximize"), // 最大化
    icon!("window-restore"),  // 还原（最大化后）
    icon!("window-close"),    // 关闭
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 导航栏引用的图标路径必须都能从资源源加载到非空字节，否则渲染空白。
    #[test]
    fn nav_icons_present() {
        for path in [
            "icons/logo.svg",
            "icons/home.svg",
            "icons/library.svg",
            "icons/settings.svg",
            "icons/info.svg",
        ] {
            let bytes = Assets.load(path).unwrap();
            assert!(bytes.is_some_and(|b| !b.is_empty()), "缺失图标：{path}");
        }
    }

    /// 登记进 `ICONS` 表的每个路径都必须能加载到非空字节（防止登记了但漏放文件）。
    #[test]
    fn all_registered_icons_loadable() {
        for (path, _) in ICONS {
            let bytes = Assets.load(path).unwrap();
            assert!(bytes.is_some_and(|b| !b.is_empty()), "缺失图标：{path}");
        }
    }

    /// 未注册的路径返回 None（与「没注册资源源」一致，不 panic）。
    #[test]
    fn unknown_icon_is_none() {
        assert!(Assets.load("icons/does-not-exist.svg").unwrap().is_none());
    }
}
