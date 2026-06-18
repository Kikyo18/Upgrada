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

/// 当前内置的图标集合（仅左侧导航栏用到的几枚）。
const ICONS: &[(&str, &[u8])] = &[
    icon!("logo"),     // Logo 块：package-check
    icon!("home"),     // 工具
    icon!("library"),  // 库
    icon!("settings"), // 设置
    icon!("info"),     // 关于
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

    /// 未注册的路径返回 None（与「没注册资源源」一致，不 panic）。
    #[test]
    fn unknown_icon_is_none() {
        assert!(Assets.load("icons/does-not-exist.svg").unwrap().is_none());
    }
}
