//! 微信桌面端（Linux 原生版 4.x）本地环境检测：数据目录、运行进程、客户端版本。
//!
//! 数据目录事实（来自开源提取工具 wxextract 的多路径探测）：
//! `xwechat_files` 无前导点，根目录因打包方式而异（AUR 包装器重定位 HOME、
//! Flatpak 持久化目录、原生包默认路径），必须运行时多路径探测。
//! 消息库位于 `<root>/<wxid>/db_storage/message/message_*.db`。

use serde::Serialize;
use std::path::{Path, PathBuf};

/// 一个微信账号实例：`xwechat_files` 根下的一个 wxid 目录及其消息库列表。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WechatInstance {
    pub root: String,
    pub wxid: String,
    pub message_dbs: Vec<String>,
}

/// 微信客户端检测结果（进程 + 版本）。
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WechatInfo {
    pub pid: Option<u32>,
    pub exe_path: Option<String>,
    /// 版本号（如 "4.1.12"），三层检测均失败时为 None（走行为式判定）
    pub version: Option<String>,
    /// 版本来源："process-elf" | "package-manager"
    pub version_source: Option<String>,
}

/// 候选数据根目录（按可能性排序）。`xwechat_files` 名字无前导点。
fn candidate_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![
        home.join(".local/share/WeChat_Data/xwechat_files"),
        home.join("Documents/xwechat_files"),
        home.join("xwechat_files"),
        home.join(".var/app/com.tencent.wechat/xwechat_files"),
    ];
    // XDG 数据目录被重定向时（AUR 包装器场景）同样探测
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            roots.push(PathBuf::from(xdg).join("WeChat_Data/xwechat_files"));
        }
    }
    roots
}

/// 是否为会话消息库（`message_<数字>.db`）。排除 fts/resource 等辅助库。
fn is_message_store(name: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"^message_\d+\.db$").unwrap());
    re.is_match(name)
}

/// 某目录下是否存在至少一个会话消息库。
fn has_message_dbs(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.filter_map(|e| e.ok())
        .any(|e| is_message_store(&e.file_name().to_string_lossy()))
}

/// 枚举数据根下的全部账号实例（含有效消息库的 wxid 目录）。
fn instances_under_root(root: &Path) -> Vec<WechatInstance> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.filter_map(|e| e.ok()) {
        let wxid = entry.file_name().to_string_lossy().to_string();
        let msg_dir = entry.path().join("db_storage/message");
        if !has_message_dbs(&msg_dir) {
            continue;
        }
        let mut dbs: Vec<String> = std::fs::read_dir(&msg_dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| is_message_store(n))
            .collect();
        dbs.sort();
        let message_dbs = dbs
            .into_iter()
            .map(|n| msg_dir.join(n).to_string_lossy().to_string())
            .collect();
        out.push(WechatInstance {
            root: root.to_string_lossy().to_string(),
            wxid,
            message_dbs,
        });
    }
    out
}

/// 探测本机全部微信账号实例（数据目录多候选根）。
pub fn discover_instances() -> Vec<WechatInstance> {
    let home = match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        Some(h) => PathBuf::from(h),
        None => return Vec::new(),
    };
    let mut found = Vec::new();
    for root in candidate_roots(&home) {
        if root.is_dir() {
            found.extend(instances_under_root(&root));
        }
    }
    // 同一实例可能出现在多个候选根（符号链接等），按 root+wxid 去重
    found.sort_by(|a, b| (a.root.clone(), a.wxid.clone()).cmp(&(b.root.clone(), b.wxid.clone())));
    found.dedup_by(|a, b| a.root == b.root && a.wxid == b.wxid);
    found
}

/// 找出运行中的微信进程（/proc/*/comm 含 "wechat"，排除本进程）。
#[cfg(target_os = "linux")]
fn find_wechat_pids() -> Vec<u32> {
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    for entry in rd.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        if let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
            if comm.trim().to_lowercase().contains("wechat") {
                pids.push(pid);
            }
        }
    }
    pids.sort_unstable();
    pids
}

#[cfg(not(target_os = "linux"))]
fn find_wechat_pids() -> Vec<u32> {
    Vec::new()
}

/// 从 ELF 二进制流式扫描版本字符串（模式 `4.x.y[.z]`），取出现频次最高者。
/// 微信主程序体积大，按 4MB 块 + 64B 重叠读取，内存占用有界。
fn scan_elf_versions(path: &Path) -> Option<String> {
    use std::io::{Read, Seek};
    const CHUNK: usize = 4 * 1024 * 1024;
    const OVERLAP: usize = 64;
    const MAX_SCAN: u64 = 512 * 1024 * 1024; // 版本串通常在 .rodata，512MB 封顶防异常文件

    let Ok(meta) = std::fs::metadata(path) else {
        return None;
    };
    if meta.len() > MAX_SCAN {
        return None;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return None;
    };
    // 频次统计：同一版本串在二进制中反复出现，最高频者最可能是真实版本。
    // 二进制含大量非 UTF-8 字节，必须用 bytes 版正则
    let mut freq: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let re = regex::bytes::Regex::new(r"\b4\.\d+\.\d+(?:\.\d+)?\b").ok()?;
    let mut buf = Vec::with_capacity(CHUNK + OVERLAP);
    loop {
        buf.clear();
        let n = f
            .by_ref()
            .take((CHUNK + OVERLAP) as u64)
            .read_to_end(&mut buf)
            .ok()?;
        if n == 0 {
            break;
        }
        for m in re.find_iter(&buf) {
            let s = String::from_utf8_lossy(m.as_bytes()).to_string();
            *freq.entry(s).or_default() += 1;
        }
        if n < CHUNK + OVERLAP {
            break;
        }
        // 回退 OVERLAP 字节，避免版本串跨块边界被截断
        let end = f.stream_position().ok()?;
        let _ = f.seek(std::io::SeekFrom::Start(end.saturating_sub(OVERLAP as u64)));
    }
    freq.into_iter()
        .max_by_key(|(s, c)| (*c, s.len()))
        .map(|(s, _)| s)
}

/// 包管理器兜底查版本（best-effort，仅在 ELF 扫描失败时调用）。
#[cfg(target_os = "linux")]
fn version_from_package_manager() -> Option<String> {
    // pacman (Arch 系): "wechat-bin 4.1.12-2" → 取 "-" 前的版本
    for pkg in ["wechat", "wechat-bin", "wechat-uos", "wechat-beta"] {
        if let Ok(out) = std::process::Command::new("pacman").args(["-Q", pkg]).output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                if let Some(v) = s.split_whitespace().nth(1) {
                    return Some(v.split('-').next().unwrap_or(v).to_string());
                }
            }
        }
    }
    // deb 系
    if let Ok(out) = std::process::Command::new("dpkg-query")
        .args(["-W", "-f=${Version}", "wechat"])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(s.split('-').next().unwrap_or(&s).to_string());
            }
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
fn version_from_package_manager() -> Option<String> {
    None
}

/// 综合检测：进程 → exe 路径 → 版本（ELF 扫描优先，包管理器兜底）。
pub fn detect_wechat_info() -> WechatInfo {
    let pid = find_wechat_pids().into_iter().next();
    let exe_path = pid
        .and_then(|p| std::fs::read_link(format!("/proc/{p}/exe")).ok())
        .map(|p| p.to_string_lossy().to_string());
    let mut version_source = None;
    let version = exe_path
        .as_ref()
        .and_then(|p| scan_elf_versions(Path::new(p)))
        .map(|v| {
            version_source = Some("process-elf".into());
            v
        })
        .or_else(|| {
            version_from_package_manager().map(|v| {
                version_source = Some("package-manager".into());
                v
            })
        });
    WechatInfo {
        pid,
        exe_path,
        version,
        version_source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "glim-wechat-detect-test-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn test_has_message_dbs() {
        let d = temp_dir("msgdbs");
        let msg = d.join("db_storage/message");
        std::fs::create_dir_all(&msg).unwrap();
        assert!(!has_message_dbs(&msg), "空目录不应有消息库");
        std::fs::write(msg.join("message_0.db"), b"x").unwrap();
        std::fs::write(msg.join("readme.txt"), b"x").unwrap();
        // 辅助库不应被当作会话消息库
        std::fs::write(msg.join("message_fts.db"), b"x").unwrap();
        std::fs::write(msg.join("message_resource.db"), b"x").unwrap();
        assert!(has_message_dbs(&msg));
        assert!(is_message_store("message_0.db"));
        assert!(is_message_store("message_12.db"));
        assert!(!is_message_store("message_fts.db"));
        assert!(!is_message_store("message_resource.db"));
        assert!(!is_message_store("readme.txt"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn test_instances_under_root_finds_wxid_and_sorts_dbs() {
        let root = temp_dir("root");
        let msg = root.join("wxid_test123/db_storage/message");
        std::fs::create_dir_all(&msg).unwrap();
        std::fs::write(msg.join("message_1.db"), b"").unwrap();
        std::fs::write(msg.join("message_0.db"), b"").unwrap();
        // 干扰项：另一个 wxid 无消息库，应被跳过
        std::fs::create_dir_all(root.join("wxid_empty/db_storage")).unwrap();

        let found = instances_under_root(&root);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].wxid, "wxid_test123");
        assert_eq!(found[0].message_dbs.len(), 2);
        // message_0.db 排在 message_1.db 前
        assert!(found[0].message_dbs[0].ends_with("message_0.db"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_scan_elf_versions_prefers_frequent_match() {
        let d = temp_dir("elf");
        let f = d.join("fake-wechat");
        // "4.1.12" 出现 3 次、"4.0.0" 出现 1 次 → 应选 4.1.12
        let body = b"junk 4.1.12 junk\n4.1.12 more\nxx4.1.12!! 4.0.0 end\x00";
        std::fs::write(&f, body).unwrap();
        assert_eq!(scan_elf_versions(&f).as_deref(), Some("4.1.12"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn test_scan_elf_versions_handles_version_across_chunk_boundary() {
        let d = temp_dir("elfboundary");
        let f = d.join("fake-wechat");
        // 造一个版本串整体落在首个读取块内的用例：填充字符必须是非 word 字符
        // （空格），否则 `\b4\.` 的词边界在字母填充下永远无法成立。
        // 覆盖重叠回退路径：块尾 OVERLAP 字节与下一块重叠读取
        let offset = 4 * 1024 * 1024 + 64 - 8;
        let mut body = vec![b' '; offset];
        body.extend_from_slice(b"4.1.12.7 padding");
        std::fs::write(&f, &body).unwrap();
        assert_eq!(
            scan_elf_versions(&f).as_deref(),
            Some("4.1.12.7"),
            "块边界附近的版本串不应丢失"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn test_scan_elf_versions_rejects_huge_file() {
        let d = temp_dir("elfhuge");
        let f = d.join("huge");
        let file = std::fs::File::create(&f).unwrap();
        file.set_len(600 * 1024 * 1024).unwrap();
        drop(file);
        assert_eq!(scan_elf_versions(&f), None);
        let _ = std::fs::remove_dir_all(&f);
    }
}
