//! 配置单写者（single-writer）—— 全应用 `config.json` 的唯一所有者与落盘串行点。
//!
//! **为什么要它**：在引入它之前，配置有两类并发写者——主线程（`AppView` 改 `self.config`
//! 后整体快照落盘）和后台任务（表格 delegate 的 `load → 改某几个字段 → save`）。二者无串行点，
//! 存在「各读各的旧版本、后写盖前写」的丢更新竞态（`config::save` 的 temp+rename 只保证单次写
//! 不残缺，**不防**这种 TOCTOU）。`check_all` 同时刷多行、未来的实时检测会把这个窗口放大。
//!
//! **解法**：所有变更经唯一的 `ConfigStore`（gpui `Entity`，住主线程）。它持有权威 `AppConfig`，
//! 暴露类型化的变更方法；每次变更在主线程改内存（gpui 单线程 → 变更天然串行、无锁），再请求一次
//! **串行化、合并写**的落盘。后台任务只把 I/O 结果报回主线程，由 store 提交——不再自行碰盘。
//!
//! **落盘串行化（世代号护栏）**：每次 `request_save` 自增 `save_gen` 并起一个 `spawn` 落盘任务；
//! 任务在真正写盘前比对世代号，仅最新一次执行（合并掉抖动）。写盘本身在 `smol::unblock` 里（不
//! 阻塞 UI），且通过 `saving` 标志保证**同一时刻只有一个写在飞**——避免两次异步落盘乱序、旧快照
//! 盖新快照。可选的 `debounce` 用于窗口缩放这类高频源（停手后才落盘）。

use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, Context, Entity};

use crate::core::config;
use crate::core::models::{AppConfig, InstallDir, PlatformProfile, TrackedTool};

/// 窗口缩放等高频变更的落盘防抖时长（停手这么久才真正写盘）。
const DEBOUNCE: Duration = Duration::from_millis(500);

/// 配置单写者。持有权威 `AppConfig` + 落盘路径，串行化所有持久化。
pub struct ConfigStore {
    config: AppConfig,
    path: PathBuf,
    /// 落盘世代号：每次请求保存自增，延时任务到点比对，仅最新一次真正写盘（合并抖动）。
    save_gen: u64,
    /// 是否已有一个写盘任务在飞。保证同一时刻至多一个 `unblock` 写在跑，避免乱序覆盖。
    saving: bool,
    /// 写盘完成后若期间又有新请求（`save_gen` 变了），需补一次写。
    dirty: bool,
}

impl ConfigStore {
    /// 用已加载的配置 + 路径构造（加载仍在入口 `main` 做，以便开窗前拿到 `window_size`）。
    pub fn new(config: AppConfig, path: PathBuf) -> Self {
        Self {
            config,
            path,
            save_gen: 0,
            saving: false,
            dirty: false,
        }
    }

    /// 只读访问当前配置（渲染 / 读取偏好用）。
    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    /// 落盘路径（迁移期个别仍需裸路径的后台任务用；目标是逐步收敛掉）。
    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    // —— 类型化变更：改内存 + 立即请求一次串行落盘 ——

    /// 整体替换工具列表（添加/编辑工具后）。
    pub fn set_tools(&mut self, tools: Vec<TrackedTool>, cx: &mut Context<Self>) {
        self.config.tools = tools;
        self.request_save(false, cx);
    }

    /// upsert 单个工具：按「源身份 + 安装目录」匹配既有则就地替换，否则追加。
    /// 这是后台任务（检查/更新/探测）回写工具快照的统一入口，取代各自的 load-modify-save。
    pub fn upsert_tool(&mut self, tool: TrackedTool, cx: &mut Context<Self>) {
        match self
            .config
            .tools
            .iter_mut()
            .find(|t| t.source == tool.source && t.install_dir == tool.install_dir)
        {
            Some(slot) => *slot = tool,
            None => self.config.tools.push(tool),
        }
        self.request_save(false, cx);
    }

    /// 局部更新某工具的版本/检查时间（检查或更新流程的轻量回写，只动给定的 Some 字段）。
    /// 按「源身份 + 安装目录」定位；找不到则忽略（工具可能已被移除）。
    pub fn patch_tool_version(
        &mut self,
        source: &crate::core::models::UpdateSource,
        install_dir: &std::path::Path,
        tag: Option<String>,
        ver: Option<String>,
        checked: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(t) = self
            .config
            .tools
            .iter_mut()
            .find(|t| &t.source == source && t.install_dir == install_dir)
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
            self.request_save(false, cx);
        }
    }

    /// 按「源身份 + 安装目录」移除一个工具（从列表删除时）。
    pub fn remove_tool(
        &mut self,
        source: &crate::core::models::UpdateSource,
        install_dir: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        self.config
            .tools
            .retain(|t| !(&t.source == source && t.install_dir == install_dir));
        self.request_save(false, cx);
    }

    /// 替换整张目录库（增/删/改目录后）。
    pub fn set_install_dirs(&mut self, dirs: Vec<InstallDir>, cx: &mut Context<Self>) {
        self.config.install_dirs = dirs;
        self.request_save(false, cx);
    }

    /// 设置默认安装目录。
    pub fn set_default_install_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.config.default_install_dir = dir;
        self.request_save(false, cx);
    }

    /// 设置主题偏好（"light"/"dark"）。
    pub fn set_theme(&mut self, theme: Option<String>, cx: &mut Context<Self>) {
        self.config.theme = theme;
        self.request_save(false, cx);
    }

    /// 设置下载镜像前缀。
    pub fn set_mirror_prefix(&mut self, mirror: Option<String>, cx: &mut Context<Self>) {
        self.config.mirror_prefix = mirror;
        self.request_save(false, cx);
    }

    /// 设置展示时区偏移（分钟，None=跟随系统）。
    pub fn set_timezone(&mut self, tz: Option<i32>, cx: &mut Context<Self>) {
        self.config.timezone = tz;
        self.request_save(false, cx);
    }

    /// 设置侧栏角标样式。
    pub fn set_badge_style(&mut self, style: Option<String>, cx: &mut Context<Self>) {
        self.config.badge_style = style;
        self.request_save(false, cx);
    }

    /// 设置平台画像（首次探测 / 重新探测）。
    pub fn set_platform(&mut self, platform: Option<PlatformProfile>, cx: &mut Context<Self>) {
        self.config.platform = platform;
        self.request_save(false, cx);
    }

    /// 设置窗口尺寸（高频源：用防抖落盘，停手后才写一次）。
    pub fn set_window_size(&mut self, size: Option<(f32, f32)>, cx: &mut Context<Self>) {
        if self.config.window_size == size {
            return;
        }
        self.config.window_size = size;
        self.request_save(true, cx);
    }

    /// 在已持锁的主线程上下文里就地改配置（用于一次性多字段变更，如保存设置页）。
    /// `f` 改完即请求一次落盘。
    pub fn update<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut AppConfig) -> R,
    ) -> R {
        let r = f(&mut self.config);
        self.request_save(false, cx);
        r
    }

    // —— 串行化落盘 ——

    /// 请求一次落盘。`debounce=true` 时（高频源）延时 `DEBOUNCE` 合并；否则尽快写。
    /// 世代号护栏：仅最新一次请求会真正触发写；`saving` 标志保证同一时刻至多一个写在飞。
    fn request_save(&mut self, debounce: bool, cx: &mut Context<Self>) {
        self.save_gen = self.save_gen.wrapping_add(1);
        let my_gen = self.save_gen;
        cx.notify();
        cx.spawn(async move |store, cx| {
            if debounce {
                smol::Timer::after(DEBOUNCE).await;
            }
            let _ = store.update(cx, |s, cx| {
                // 期间又有更新（世代号被顶替）→ 本次作废，留给最新那次。
                if s.save_gen != my_gen {
                    return;
                }
                s.flush(cx);
            });
        })
        .detach();
    }

    /// 启动一次实际写盘（若已有写在飞则标记 dirty，待其完成补写）。
    fn flush(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            // 已有写在飞：标记脏，完成回调里会再写一次最新快照。
            self.dirty = true;
            return;
        }
        self.saving = true;
        self.dirty = false;
        let snapshot = self.config.clone();
        let path = self.path.clone();
        cx.spawn(async move |store, cx| {
            let result = smol::unblock(move || config::save(&snapshot, &path)).await;
            if let Err(e) = result {
                log::error!("保存配置失败: {e:#}");
            }
            let _ = store.update(cx, |s, cx| {
                s.saving = false;
                // 写盘期间有新变更 → 立刻再写一次最新快照（不丢更新）。
                if s.dirty {
                    s.flush(cx);
                }
            });
        })
        .detach();
    }
}

/// 句柄类型别名：各视图持 `WeakEntity<ConfigStore>`，避免环形强引用。
pub type ConfigStoreHandle = Entity<ConfigStore>;

/// 便捷只读：从 `App` 上下文读某个 store 的配置引用做一次性取值。
pub fn read_config<'a>(store: &'a Entity<ConfigStore>, cx: &'a App) -> &'a AppConfig {
    store.read(cx).config()
}
