//! 全局 UI 字体方案（中英文混排，不做 i18n）。
//!
//! 设计目标：英文/数字走系统无衬线 UI 体，中文走系统中文体回退，**不内嵌任何字体**，
//! 全部引用系统已装字体（零体积、零额外常驻内存）。
//!
//! ## 两平台机制不同（已核对 gpui-0.2.2 源码）
//! - **Windows（DirectWrite）**：`Font::fallbacks` 真正生效——`generate_font_fallbacks`
//!   用 `CreateFontFallbackBuilder` 把这里的字体名建成字形级回退链，末尾还自动
//!   `AddMappings(GetSystemFontFallback())` 追加系统回退。即英文缺中文字形时按本链映射。
//! - **Linux（cosmic-text）**：`Font::fallbacks` 字段被忽略（源码 `text_system.rs` 留有
//!   `TODO: Linux 还没实现 setting fallbacks`），回退完全交给 fontconfig 按字形自动找。
//!   故这里给的中文回退在 Linux 上是「无害但不保证」——最终看系统是否装了中文字体。
//!
//! ## family 解析失败的兜底（两层，别混淆）
//! 1. **主 `family` 整体解析不到**（如老系统没有某字体名）→ gpui 走它**全局写死**的
//!    `fallback_font_stack`（含 `Segoe UI` / `Arial` / `DejaVu Sans` 等），不是本模块的 fallbacks。
//! 2. **主 `family` 解析成功、但某字符无字形** → 才走本模块 `fallbacks` 链（仅 Windows 生效）。
//!
//! ## Windows 选字（对齐 Win11 + 兼容 Win10）
//! Win11 系统 UI 字体已是可变字体 **Segoe UI Variable**（按光学尺寸拆成 Text/Display/Small）。
//! 主 family 取明确的光学子族 `Segoe UI Variable Text`（正文档）；其后垫旧版 `Segoe UI`：
//! - Win10 没有 Variable → 主 family 解析失败 → 落全局栈里的 `Segoe UI`（旧版静态体，必成）；
//! - 中文走 `Microsoft YaHei UI`（Win11 中文 UI 默认体）→ `Microsoft YaHei` 兜底。
//! 设计稿 `my.html` 的英文基准是旧 `Segoe UI`，换 Variable 后字宽有细微变化，需肉眼复看对齐。

use gpui::{font, Font, FontFallbacks, SharedString};

/// 全局 UI 主字体（含中文回退）。在根节点 `.font(ui_font())` 注入，全树继承
/// （子级 `.font_family(mono)` 只覆盖 family、保留本 fallbacks，故中文回退不丢）。
pub fn ui_font() -> Font {
    let mut f = font(ui_font_family());
    f.fallbacks = Some(FontFallbacks::from_fonts(ui_font_fallbacks()));
    f
}

/// UI 主 family 名。同时供 `main.rs` 写入 `theme.font_family`，让 gpui-component 自带组件
/// （tooltip / 右键菜单 / 对话框层，它们各自 `.font_family(theme.font_family)`）与根一致。
pub fn ui_font_family() -> SharedString {
    #[cfg(target_os = "windows")]
    {
        "Segoe UI Variable Text".into()
    }
    #[cfg(not(target_os = "windows"))]
    {
        ".SystemUIFont".into()
    }
}

/// 字形级回退链（英文兜底 + 中文体）。顺序即匹配优先级；无目标字形的字体会被跳过，
/// 故把英文兜底 `Segoe UI` 放在中文体前不影响中文匹配。
fn ui_font_fallbacks() -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        vec![
            "Segoe UI".into(),           // 英文兜底（Variable 解析异常时的同族静态体）
            "Microsoft YaHei UI".into(), // 中文：Win11 中文 UI 默认体
            "Microsoft YaHei".into(),    // 中文兜底
        ]
    }
    #[cfg(not(target_os = "windows"))]
    {
        // Linux：本链被 cosmic-text 忽略，仅作意图声明；实际靠 fontconfig 自动回退。
        vec![
            "Noto Sans CJK SC".into(),    // 思源黑体 Google 版
            "Source Han Sans SC".into(),  // 思源黑体 Adobe 版（等价）
            "WenQuanYi Micro Hei".into(), // 文泉驿微米黑（老发行版兜底）
        ]
    }
}
