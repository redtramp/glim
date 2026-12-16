//! 微信文件传输助手链接导入：Tauri command 层。
//!
//! 编排流水线：detect（数据目录/进程/版本）→ keyring（按版本分派密钥策略，
//! ≤4.1.12 内存扫描 + 页1 HMAC 校验）→ decrypt（SQLCipher 4 页解密）→
//! messages（filehelper 会话表抽链接）→ fetch（SSRF 防护抓取 + dom_smoothie/htmd
//! 转 Markdown）→ 落盘（std::fs 直写，不受 fs 插件 scope 限制）。
//!
//! 长任务模式沿用项目惯例：进度经 `emit("glim-reader://wechat-import-progress")`
//! 推送前端；取消用代次比对（同 lib.rs 的 SEARCH_SESSION AtomicU64 模式）。

pub mod detect;
pub mod decrypt;
pub mod fetch;
pub mod keyring;
pub mod messages;

use messages::LinkItem;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tauri::{Emitter, Manager, State};

pub const PROGRESS_EVENT: &str = "glim-reader://wechat-import-progress";
/// 并发抓取数
const FETCH_CONCURRENCY: usize = 4;

/// 结构化错误（tag=kind），前端按 kind 分支展示指引文案。
#[derive(Debug, Serialize, Clone)]
#[serde(tag = "kind", content = "message")]
pub enum WechatError {
    /// 仅非 Linux 构建的内存扫描桩会构造（Linux 构建中预留）
    #[allow(dead_code)]
    PlatformUnsupported(String),
    WechatNotRunning,
    DataDirNotFound,
    VersionNotSupported(String),
    NoPermission(String),
    KeyNotFound(String),
    Db(String),
    Io(String),
    Fetch(String),
    Cancelled,
}

impl std::fmt::Display for WechatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WechatError::PlatformUnsupported(m)
            | WechatError::NoPermission(m)
            | WechatError::KeyNotFound(m)
            | WechatError::Db(m)
            | WechatError::Io(m)
            | WechatError::Fetch(m) => write!(f, "{}", m),
            WechatError::VersionNotSupported(v) => {
                write!(f, "微信 {} 暂不支持自动提取密钥", v)
            }
            WechatError::WechatNotRunning => write!(f, "微信未运行"),
            WechatError::DataDirNotFound => write!(f, "未找到微信数据目录"),
            WechatError::Cancelled => write!(f, "已取消"),
        }
    }
}

impl std::error::Error for WechatError {}

/// 托管状态：密钥缓存 + 取消代次。
#[derive(Default)]
pub struct WechatState {
    /// 每次导入 run 递增一次，cancel 再次递增；run 侧比对代次实现协作式取消
    cancel_generation: AtomicU64,
    /// 扫描成功的每库密钥缓存（避免重复读进程内存）
    cached_keys: Mutex<HashMap<String, decrypt::EncKey>>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CheckResult {
    /// 数据目录与消息库是否找到
    pub found: bool,
    pub data_dir: Option<String>,
    pub wxid: Option<String>,
    pub db_count: usize,
    pub wechat_pid: Option<u32>,
    pub exe_path: Option<String>,
    pub version: Option<String>,
    pub version_source: Option<String>,
    /// "memory-literal" | "unsupported"（版本未知时也报 memory-literal，行为式回退）
    pub strategy: String,
    pub key_cached: bool,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub links: Vec<LinkItem>,
    pub wxid: String,
    pub data_dir: String,
    pub version: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOptions {
    pub out_dir: String,
    pub links: Vec<LinkItem>,
    pub skip_existing: bool,
}

/// 单链接进度事件负载。
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProgressPayload {
    pub done: usize,
    pub total: usize,
    pub url: String,
    pub title: String,
    /// fetching | ok | failed | skipped
    pub status: String,
    pub file: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    pub ok: usize,
    pub failed: usize,
    pub skipped: usize,
    pub cancelled: bool,
    pub out_dir: String,
}

/// 检测本地微信环境（数据目录 / 进程 / 版本 / 密钥策略）。纯读，快速返回。
#[tauri::command]
pub fn wechat_import_check(state: State<'_, WechatState>) -> CheckResult {
    let instances = detect::discover_instances();
    let info = detect::detect_wechat_info();
    let strategy = keyring::strategy_for(info.version.as_deref()).tag().to_string();
    let key_cached = match state.cached_keys.lock() {
        Ok(g) => !g.is_empty(),
        Err(_) => false,
    };
    match instances.first() {
        Some(inst) => CheckResult {
            found: true,
            data_dir: Some(inst.root.clone()),
            wxid: Some(inst.wxid.clone()),
            db_count: inst.message_dbs.len(),
            wechat_pid: info.pid,
            exe_path: info.exe_path.clone(),
            version: info.version.clone(),
            version_source: info.version_source.clone(),
            strategy,
            key_cached,
        },
        None => CheckResult {
            found: false,
            data_dir: None,
            wxid: None,
            db_count: 0,
            wechat_pid: info.pid,
            exe_path: info.exe_path,
            version: info.version,
            version_source: info.version_source,
            strategy,
            key_cached,
        },
    }
}

/// 扫描「文件传输助手」会话中的全部链接。
/// 首次调用需要读取微信进程内存提取密钥（可能因 ptrace_scope 被拒）。
#[tauri::command]
pub async fn wechat_import_scan_links(
    app: tauri::AppHandle,
) -> Result<ScanResult, WechatError> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<WechatState>();
        scan_links_blocking(&state)
    })
    .await
    .map_err(|e| WechatError::Db(format!("扫描任务失败: {}", e)))?
}

/// 后台线程执行扫描（重活不在 async 线程）。参数用 &WechatState 避免 State 跨线程。
fn scan_links_blocking(state: &WechatState) -> Result<ScanResult, WechatError> {
    let instances = detect::discover_instances();
    let Some(inst) = instances.first() else {
        return Err(WechatError::DataDirNotFound);
    };
    let info = detect::detect_wechat_info();
    if let keyring::KeyStrategy::NotSupported { version } =
        keyring::strategy_for(info.version.as_deref())
    {
        return Err(WechatError::VersionNotSupported(version));
    }
    let dbs = inst.message_dbs.clone();

    // 快速路径：全部消息库已有缓存密钥时跳过进程内存扫描
    let cached_hit = {
        let guard = state.cached_keys.lock().map_err(|_| WechatError::Db("状态锁中毒".into()))?;
        dbs.iter().all(|d| guard.contains_key(d))
    };
    let keys = if cached_hit {
        let guard = state.cached_keys.lock().map_err(|_| WechatError::Db("状态锁中毒".into()))?;
        dbs.iter()
            .filter_map(|d| guard.get(d).map(|k| (d.clone(), *k)))
            .collect::<Vec<_>>()
    } else {
        let Some(pid) = info.pid else {
            return Err(WechatError::WechatNotRunning);
        };
        let candidates = keyring::scan_memory_candidates(pid)?;
        if candidates.is_empty() {
            // ≤4.1.12 的内存必有缓存串；扫不到大概率是 ≥4.1.13 的新机制或密钥未就绪
            return Err(WechatError::KeyNotFound(format!(
                "未在微信进程（pid {}）内存中找到密钥。若微信版本 ≥ 4.1.13 则暂不支持；\
                 请确认微信已登录后重试。",
                pid
            )));
        }
        let matched = keyring::match_keys_for_dbs(&candidates, &dbs)?;
        if matched.is_empty() {
            return Err(WechatError::KeyNotFound(
                "候选密钥均未通过消息库校验（库或密钥不匹配），请重新登录微信后重试".into(),
            ));
        }
        if let Ok(mut guard) = state.cached_keys.lock() {
            guard.extend(matched.clone());
        }
        matched.into_iter().collect::<Vec<_>>()
    };

    let links = messages::collect_links(&keys).map_err(WechatError::Db)?;
    Ok(ScanResult {
        links,
        wxid: inst.wxid.clone(),
        data_dir: inst.root.clone(),
        version: info.version,
    })
}

/// 取消进行中的导入（协作式：进行中的抓取会完成，后续链接不再启动）。
#[tauri::command]
pub fn wechat_import_cancel(state: State<'_, WechatState>) -> Result<(), String> {
    state
        .cancel_generation
        .fetch_add(1, Ordering::SeqCst);
    Ok(())
}

/// 批量转换：逐链接抓取 → 正文提取 → Markdown → 写入 out_dir。
/// 进度经 `glim-reader://wechat-import-progress` 推送，每链接各一条。
#[tauri::command]
pub async fn wechat_import_run(
    app: tauri::AppHandle,
    state: State<'_, WechatState>,
    options: RunOptions,
) -> Result<ImportSummary, WechatError> {
    if options.links.is_empty() {
        return Err(WechatError::Fetch("没有需要转换的链接".into()));
    }
    let my_gen = state.cancel_generation.fetch_add(1, Ordering::SeqCst) + 1;
    let client = fetch::build_client().map_err(WechatError::Fetch)?;
    let out_dir = PathBuf::from(&options.out_dir);
    std::fs::create_dir_all(&out_dir).map_err(|e| WechatError::Io(format!(
        "创建输出目录失败 {}: {}",
        options.out_dir, e
    )))?;

    let total = options.links.len();
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(FETCH_CONCURRENCY));
    let mut set = tokio::task::JoinSet::new();
    let done_counter = std::sync::Arc::new(AtomicU64::new(0));

    enum LinkOutcome {
        Ok,
        Skipped,
        Failed,
        Cancelled,
    }

    for link in options.links.iter() {
        let permit = sem
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| WechatError::Cancelled)?;
        let app = app.clone();
        let client = client.clone();
        let link = link.clone();
        let out_dir = out_dir.clone();
        let skip_existing = options.skip_existing;
        let done_counter = done_counter.clone();
        set.spawn(async move {
            let state = app.state::<WechatState>();
            let cancelled =
                state.cancel_generation.load(Ordering::SeqCst) != my_gen;
            drop(state);
            if cancelled {
                return LinkOutcome::Cancelled;
            }
            let _permit = permit;
            let _ = app.emit(
                PROGRESS_EVENT,
                ProgressPayload {
                    done: done_counter.load(Ordering::SeqCst) as usize,
                    total,
                    url: link.url.clone(),
                    title: link.title.clone(),
                    status: "fetching".into(),
                    file: None,
                    error: None,
                },
            );
            let outcome = process_link(&client, &link, &out_dir, skip_existing).await;
            let (status, file, error) = match &outcome {
                Ok(Some(path)) => (
                    "ok",
                    Some(path.to_string_lossy().to_string()),
                    None,
                ),
                Ok(None) => ("skipped", None, None),
                Err(e) => ("failed", None, Some(e.clone())),
            };
            let done = done_counter.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = app.emit(
                PROGRESS_EVENT,
                ProgressPayload {
                    done: done as usize,
                    total,
                    url: link.url.clone(),
                    title: link.title.clone(),
                    status: status.into(),
                    file,
                    error,
                },
            );
            match outcome {
                Ok(Some(_)) => LinkOutcome::Ok,
                Ok(None) => LinkOutcome::Skipped,
                Err(_) => LinkOutcome::Failed,
            }
        });
    }

    let mut ok = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    let mut cancelled = false;
    while let Some(res) = set.join_next().await {
        match res {
            Ok(LinkOutcome::Ok) => ok += 1,
            Ok(LinkOutcome::Skipped) => skipped += 1,
            Ok(LinkOutcome::Failed) => failed += 1,
            Ok(LinkOutcome::Cancelled) => cancelled = true,
            Err(_) => failed += 1, // task panic
        }
    }
    Ok(ImportSummary {
        ok,
        failed,
        skipped,
        cancelled,
        out_dir: options.out_dir,
    })
}

/// 单链接处理：抓取 → 转换 → 落盘。Ok(Some(路径)) 成功；Ok(None) 跳过已存在。
async fn process_link(
    client: &reqwest::Client,
    link: &LinkItem,
    out_dir: &std::path::Path,
    skip_existing: bool,
) -> Result<Option<std::path::PathBuf>, String> {
    let page = fetch::fetch_page(client, &link.url).await?;
    let source_url = fetch::resolve_source_url(&page);
    let display_title = if link.title.trim().is_empty() {
        domain_of(&link.url)
    } else {
        link.title.trim().to_string()
    };
    let article = fetch::html_to_article(&page.body, &display_title, &link.desc, &source_url);
    let final_title = if article.title.trim().is_empty() {
        display_title.clone()
    } else {
        article.title.trim().to_string()
    };
    let stem = fetch::sanitize_filename(&final_title, &source_url);
    let Some(path) = fetch::resolve_output_path(out_dir, &stem, skip_existing) else {
        return Ok(None);
    };
    let md = fetch::build_markdown(
        &final_title,
        &source_url,
        article.byline.as_deref(),
        article.excerpt.as_deref(),
        Some(&fetch::unix_seconds_to_date(link.create_time)),
        &article.markdown,
    );
    std::fs::write(&path, md)
        .map_err(|e| format!("写入文件失败 {}: {}", path.display(), e))?;
    Ok(Some(path))
}

/// 取 URL 的 host 部分；解析失败时原样返回（用于文件名兜底）。
fn domain_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_else(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_domain_of() {
        assert_eq!(domain_of("https://mp.weixin.qq.com/s/abc"), "mp.weixin.qq.com");
        assert_eq!(domain_of("https://example.com"), "example.com");
        assert_eq!(domain_of("not a url"), "not a url");
    }

    #[test]
    fn test_wechat_error_display() {
        assert_eq!(
            WechatError::VersionNotSupported("4.1.13".into()).to_string(),
            "微信 4.1.13 暂不支持自动提取密钥"
        );
        assert_eq!(WechatError::WechatNotRunning.to_string(), "微信未运行");
    }
}
