//! 进程内共享 HTTP Agent：承载连接池，使**相同 host** 的请求复用 TCP/TLS。
//!
//! 为什么是单例：ureq 的连接池挂在 `Agent` 上，而顶层 `ureq::get()` 每次新建一个
//! use-once Agent（源码注释原话 "Run on a use-once Agent"）→ 池随单次调用销毁 →
//! 即使打同一 host 也零复用，每次都从头做 TCP + 完整 TLS 握手。
//!
//! 共享一个**常驻**的长命 Agent 后：
//! - 相同 host 的后续请求（尤其「全部检查」密集打 `api.github.com`）捡起池中 keep-alive
//!   连接，跳过握手 RTT 与 TLS 密钥协商。
//! - `Agent` 内部字段全是 `Arc`（config/pool/resolver/jar），`Clone` 即共享同一连接池，
//!   且 `Send + Sync` —— 多个 `smol::unblock` 线程并发用同一个 `&'static Agent` 安全。
//!
//! 连接寿命另说：Agent（轻量管理器）常驻整个进程，但池里**真正占资源的连接**有空闲
//! 超时（默认 15s，见 `max_idle_age`），空闲到点自动关闭释放，不会长期挂着占资源。
//!
//! 注意 HTTP/1.1 限制：一条连接同一时刻只服务一个请求。故「检查」（短请求、有空隙）
//! 能高度复用；「多工具同时下载」（长占用、时间重叠）那一刻各自必须新建连接 —— 这是
//! 协议本性，与本模块无关。分段下载（downloader）的 4 条并发连接同样复用本 Agent 的池。

use std::sync::OnceLock;
use std::time::Duration;

const USER_AGENT: &str = concat!("aForager/", env!("CARGO_PKG_VERSION"));

/// 全局共享 Agent（首次取用时构建，之后常驻整个进程生命周期）。
///
/// 返回 `&'static`：调用方可直接 `crate::core::http::agent().get(url)`，无需各自建 Agent，
/// 也无需把 UA 头逐处重复设置（已写进 Agent 配置）。
pub fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        // config_builder() → ConfigBuilder<AgentScope>；其 build() 产出 Config；
        // Config: Into<Agent>（lib.rs 文档实证 `let agent: Agent = ...build().into()`）。
        let config = ureq::Agent::config_builder()
            // UA 设进配置，github.rs / downloader.rs 调用处不必再各自 .header("User-Agent", ..)。
            .user_agent(USER_AGENT)
            // 贴合「全部检查」并发 + 4 线程分段下载：同 host 空闲连接上限从默认 3 提到 6，
            // 让一轮并发后留更多连接在池里供后续复用。
            .max_idle_connections_per_host(6)
            // 连接 / DNS 解析阶段设超时，避免网络异常时 unblock 线程永久挂起。
            // 刻意**不设** timeout_global —— 它是 end-to-end 上限，大文件下载耗时不定会被误杀。
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_resolve(Some(Duration::from_secs(10)))
            // —— 接收侧超时（防 half-open：建连后停发数据却不关连接，导致读永久阻塞）——
            //
            // ⚠️ 真实语义（已核 ureq 3.3.0 timings.rs）：body 每次 read 的 socket 超时 =
            //   min(now + recv_body, headers_done + recv_response)
            // 其中 recv_body 是**每次读重置**的滑动窗，recv_response 是从「收完 header 那一刻」
            // 起算的**固定**截止，且因 RecvResponse 在 RecvBody 的 preceding 集中，它在 body
            // 阶段同样参与 min —— 一旦下载时长超过 recv_response，其固定截止成为过去时刻，每次
            // read 的超时会触底到约 1s。故 **recv_response 才是 body 读取停顿的真正约束方**，
            // recv_body 仅作很少触发的滑动外层上限。
            //
            // 取值取舍：本应用从 GitHub CDN 下载工具包，实测耗时多在数秒~数分钟。把
            // recv_response 设为 10 min（远超实际下载耗时），现实下载就**碰不到那个 1s 地板**，
            // 不会在用户慢网/丢包时误杀；代价是 header 阶段或病态卡死连接最坏需 ~10 min 才放弃
            // —— 对本场景可接受（罕见、终会失败、可关窗），换来「正常下载零误杀」更划算。
            .timeout_recv_response(Some(Duration::from_secs(10 * 60)))
            // 滑动外层上限：因上面 recv_response 的固定截止通常先binding，此值很少真正生效，
            // 仅在极端长下载里兜一个每读上限。保持 ≥ recv_response。
            .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
            .build();
        config.into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 共享 Agent 是同一实例（`OnceLock` 单例语义）——通过克隆共享同一连接池，
    /// 这正是相同 host 能复用连接的前提。
    #[test]
    fn agent_is_singleton() {
        let a = agent();
        let b = agent();
        // 同一 'static 引用，地址一致。
        assert!(std::ptr::eq(a, b), "agent() 应每次返回同一个常驻实例");
    }
}
