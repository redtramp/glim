//! 密钥获取：按微信客户端版本分派策略，并从运行进程内存提取/校验密钥。
//!
//! 版本事实（wxextract 源码级调研结论）：
//! - 微信 ≤ 4.1.12：WCDB 把派生好的 32 字节 raw key 以 `x'<64hex key><32hex salt>'`
//!   字面量缓存在进程内存 → 扫描 /proc/<pid>/mem 提取候选，用目标库页 1 HMAC 验证
//! - 微信 ≥ 4.1.13：内存不再缓存 key，需要 ptrace 断点捕获（本期明确报不支持，接口预留）

use super::decrypt::{self, EncKey};
use std::collections::HashMap;
use std::io::{Read, Seek};
use std::path::Path;

/// 新版密钥机制分界（≥ 此版本内存扫描不可用）
const FIRST_UNSUPPORTED: (u64, u64, u64) = (4, 1, 13);

/// 按版本分派的密钥策略。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyStrategy {
    /// 内存扫描 `x'...'` 字面量（≤ 4.1.12 或版本未知时的行为式回退）
    MemoryLiteralScan,
    /// 新版机制暂不支持（版本号用于 UI 展示）
    NotSupported { version: String },
}

impl KeyStrategy {
    /// 传给前端的短标识
    pub fn tag(&self) -> &'static str {
        match self {
            KeyStrategy::MemoryLiteralScan => "memory-literal",
            KeyStrategy::NotSupported { .. } => "unsupported",
        }
    }
}

/// 解析 "4.1.12" / "4.1.12.16" 形式版本号为三元组；解析失败返回 None。
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let nums: Vec<u64> = v
        .trim()
        .split('.')
        .map(|p| p.trim().parse::<u64>().ok())
        .collect::<Option<_>>()?;
    if nums.is_empty() || nums.len() > 4 || nums.iter().any(|&n| n > 100_000) {
        return None;
    }
    let get = |i: usize| nums.get(i).copied().unwrap_or(0);
    Some((nums[0], get(1), get(2)))
}

/// 版本 → 策略分派规则：
/// - None（检测失败）或解析失败 → 内存扫描尝试（行为式判定兜底：扫描 0 命中再报错）
/// - ≥ 4.1.13 → NotSupported（UI 展示精确版本）
pub fn strategy_for(version: Option<&str>) -> KeyStrategy {
    match version.and_then(parse_version) {
        Some(v) if v >= FIRST_UNSUPPORTED => KeyStrategy::NotSupported {
            version: version.unwrap().to_string(),
        },
        _ => KeyStrategy::MemoryLiteralScan,
    }
}

/// 内存扫描提取的候选密钥（微信为每个打开的库各缓存一份 key+salt 对）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateKey {
    pub key: EncKey,
    pub salt: [u8; 16],
}

/// 在字节缓冲中扫描 `x'<64hex key><32hex salt>'` 字面量。
/// 独立成纯函数以便合成缓冲单测（真实来源是 /proc/<pid>/mem 的区域内容）。
/// 用 memchr 跳转定位 `x` 前缀（SIMD 加速），全缓冲扫描仅做一次线性遍历。
pub fn extract_memory_literals(buf: &[u8]) -> Vec<CandidateKey> {
    let mut out = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = memchr::memchr(b'x', &buf[search_from..]) {
        let i = search_from + rel;
        search_from = i + 1;
        if buf.get(i + 1) != Some(&b'\'') {
            continue;
        }
        // 需要完整的 96 hex + 收尾引号；越界说明缓冲到此结束
        let Some(hex) = buf.get(i + 2..i + 2 + 96) else {
            break;
        };
        if buf.get(i + 2 + 96) != Some(&b'\'') || !hex.iter().all(u8::is_ascii_hexdigit) {
            continue;
        }
        let decode = |s: &[u8]| -> Vec<u8> {
            (0..s.len() / 2)
                .map(|k| {
                    let hi = (s[2 * k] as char).to_digit(16).unwrap() as u8;
                    let lo = (s[2 * k + 1] as char).to_digit(16).unwrap() as u8;
                    (hi << 4) | lo
                })
                .collect()
        };
        let mut key = [0u8; 32];
        let mut salt = [0u8; 16];
        key.copy_from_slice(&decode(&hex[..64]));
        salt.copy_from_slice(&decode(&hex[64..]));
        let cand = CandidateKey { key, salt };
        if !out.contains(&cand) {
            out.push(cand);
        }
        search_from = i + 2 + 96 + 1;
    }
    out
}

/// 分块大小与重叠：重叠保证字面量跨块边界不丢失
const SCAN_CHUNK: u64 = 8 * 1024 * 1024;
const SCAN_OVERLAP: u64 = 1024;

/// 扫描一段连续可读内存 [start, end)（纯函数，便于合成字节流单测）。
/// 读取不越过区域尾；尾部不足一个重叠长度时整块前进，保证必然收敛。
fn scan_region<R: Read + Seek>(mem: &mut R, start: u64, end: u64) -> Vec<CandidateKey> {
    let mut out = Vec::new();
    let mut pos = start;
    // 复用缓冲，避免每块重新分配 8MB
    let mut buf = Vec::with_capacity((SCAN_CHUNK + SCAN_OVERLAP) as usize);
    while pos < end {
        let want = SCAN_CHUNK.min(end - pos);
        let read_len = (want + SCAN_OVERLAP).min(end - pos);
        buf.clear();
        buf.resize(read_len as usize, 0);
        if mem.seek(std::io::SeekFrom::Start(pos)).is_err() {
            break;
        }
        match mem.read(&mut buf) {
            Ok(n) if n > 0 => {
                for cand in extract_memory_literals(&buf[..n]) {
                    if !out.contains(&cand) {
                        out.push(cand);
                    }
                }
            }
            _ => break, // 区域中途被释放（EIO/ESRCH）或读完，结束本区域
        }
        // 前进一块并保留重叠；块小于重叠时整块前进（必须严格前进以防死循环）
        pos += if want > SCAN_OVERLAP {
            want - SCAN_OVERLAP
        } else {
            want
        };
    }
    out
}

/// 扫描运行中微信进程内存，提取全部候选密钥。
#[cfg(target_os = "linux")]
pub fn scan_memory_candidates(pid: u32) -> Result<Vec<CandidateKey>, super::WechatError> {
    const MAX_REGION: u64 = 128 * 1024 * 1024; // 单区域读取上限
    const MAX_TOTAL: u64 = 8 * 1024 * 1024 * 1024; // 总扫描量上限（微信内存可达数 GB）

    let mut mem = std::fs::File::open(format!("/proc/{pid}/mem")).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            // kernel.yama.ptrace_scope=1 时跨进程读内存被拒
            super::WechatError::NoPermission(
                "无权读取微信进程内存（kernel.yama.ptrace_scope=1）。\
                 可执行 `sudo sysctl kernel.yama.ptrace_scope=0` 后重试，\
                 或以 root 运行一次本应用。"
                    .into(),
            )
        } else {
            super::WechatError::Db(format!("打开 /proc/{pid}/mem 失败: {}", e))
        }
    })?;

    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).map_err(|e| {
        super::WechatError::Db(format!("读取 /proc/{pid}/maps 失败: {}", e))
    })?;

    let mut out: Vec<CandidateKey> = Vec::new();
    let mut total_read: u64 = 0;
    for line in maps.lines() {
        let Some((range, rest)) = line.split_once(' ') else {
            continue;
        };
        let Some((start_s, end_s)) = range.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end)) = (
            u64::from_str_radix(start_s, 16),
            u64::from_str_radix(end_s, 16),
        ) else {
            continue;
        };
        let perms = rest.split_whitespace().next().unwrap_or("");
        if !perms.contains('r') {
            continue;
        }
        let region_len = end - start;
        if region_len > MAX_REGION {
            continue;
        }
        // 区域名过滤：匿名区域（无路径）与微信自身映射才可能有 WCDB 缓存串；
        // 跳过其它 .so/.ttf 等系统文件映射，减少无谓读取
        let pathname = rest
            .split_whitespace()
            .nth(5)
            .unwrap_or("")
            .to_lowercase();
        let pathname = pathname.trim_start_matches("deleted").trim();
        if !pathname.is_empty()
            && !pathname.contains("wechat")
            && !pathname.contains("weixin")
            && pathname != "[heap]"
            && pathname != "[stack]"
        {
            continue;
        }
        if total_read + region_len > MAX_TOTAL {
            break;
        }
        total_read += region_len;
        for cand in scan_region(&mut mem, start, end) {
            if !out.contains(&cand) {
                out.push(cand);
            }
        }
    }
    Ok(out)
}

#[cfg(not(target_os = "linux"))]
pub fn scan_memory_candidates(_pid: u32) -> Result<Vec<CandidateKey>, super::WechatError> {
    Err(super::WechatError::PlatformUnsupported(
        "内存扫描仅支持 Linux".into(),
    ))
}

/// 为每个消息库确定唯一密钥：用候选逐个做页 1 HMAC 校验。
/// 返回 db 路径 → 密钥；校验失败的库不出现在结果中（由调用方报告）。
pub fn match_keys_for_dbs(
    candidates: &[CandidateKey],
    db_paths: &[String],
) -> Result<HashMap<String, EncKey>, super::WechatError> {
    let mut out = HashMap::new();
    for db in db_paths {
        let path = Path::new(db);
        let page1 = read_first_page(path)?;
        let salt = decrypt::file_salt(path)
            .map_err(|e| super::WechatError::Db(format!("{}: {}", db, e)))?;
        let _ = &salt;
        for cand in candidates {
            if decrypt::verify_page1(&cand.key, &page1) {
                out.insert(db.clone(), cand.key);
                break;
            }
        }
    }
    Ok(out)
}

fn read_first_page(path: &Path) -> Result<Vec<u8>, super::WechatError> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)
        .map_err(|e| super::WechatError::Db(format!("打开 {} 失败: {}", path.display(), e)))?;
    let mut page = vec![0u8; decrypt::PAGE_SIZE];
    f.read_exact(&mut page)
        .map_err(|e| super::WechatError::Db(format!("{} 过小: {}", path.display(), e)))?;
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_version() {
        assert_eq!(parse_version("4.1.12"), Some((4, 1, 12)));
        assert_eq!(parse_version("4.1.13.5"), Some((4, 1, 13)));
        assert_eq!(parse_version("4.2.0"), Some((4, 2, 0)));
        assert_eq!(parse_version("abc"), None);
        assert_eq!(parse_version("4.x.1"), None);
        assert_eq!(parse_version("4.1"), Some((4, 1, 0)));
    }

    #[test]
    fn test_strategy_dispatch() {
        assert_eq!(
            strategy_for(Some("4.1.12")),
            KeyStrategy::MemoryLiteralScan
        );
        assert_eq!(
            strategy_for(Some("4.1.12.9")),
            KeyStrategy::MemoryLiteralScan
        );
        assert_eq!(
            strategy_for(Some("4.1.13")),
            KeyStrategy::NotSupported {
                version: "4.1.13".into()
            }
        );
        assert_eq!(
            strategy_for(Some("4.2.0.1")),
            KeyStrategy::NotSupported {
                version: "4.2.0.1".into()
            }
        );
        // 版本未知 → 行为式回退：仍尝试内存扫描
        assert_eq!(strategy_for(None), KeyStrategy::MemoryLiteralScan);
        assert_eq!(
            strategy_for(Some("weird")),
            KeyStrategy::MemoryLiteralScan
        );
    }

    /// 字面量构造辅助：x'<64hex key><32hex salt>'（key 32 字节、salt 16 字节）
    fn literal(key_byte: u8, salt_byte: u8) -> String {
        let key = vec![key_byte; 32];
        let salt = vec![salt_byte; 16];
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{:02x}", b)).collect::<String>();
        format!("x'{}{}'", hex(&key), hex(&salt))
    }

    /// 回归：区域尾不足一个重叠长度（1024）时必须整块前进并终止，
    /// 不得原地打转（修复前该场景在真机上死循环 28 分钟）。
    #[test]
    fn test_scan_region_tiny_region_terminates() {
        let mut data = vec![0u8; 512]; // < SCAN_OVERLAP
        data.extend_from_slice(literal(0xab, 0xcd).as_bytes());
        data.extend_from_slice(b"tail");
        let mut cursor = std::io::Cursor::new(data);
        let cands = scan_region(&mut cursor, 0, 512 + 99 + 4);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].key, [0xab; 32]);
        assert_eq!(cands[0].salt, [0xcd; 16]);
    }

    /// 回归：字面量跨块边界（8MB - 4 起步）必须在后续分块读取中被找回。
    #[test]
    fn test_scan_region_literal_across_chunk_boundary() {
        // 造 2 块大小的数据，字面量骑在第一块末尾
        let mut data = vec![0u8; (SCAN_CHUNK - 4) as usize];
        data.extend_from_slice(literal(0x11, 0x22).as_bytes());
        data.resize(data.len() + SCAN_CHUNK as usize, 0);
        let total = data.len() as u64;
        let mut cursor = std::io::Cursor::new(data);
        let cands = scan_region(&mut cursor, 0, total);
        assert_eq!(cands.len(), 1, "跨块字面量必须命中");
        assert_eq!(cands[0].key, [0x11; 32]);
    }

    /// 区域内重复字面量去重。
    #[test]
    fn test_scan_region_dedup() {
        let lit = literal(0x33, 0x44);
        let data = format!("{lit}junk{lit}more{lit}").into_bytes();
        let total = data.len() as u64;
        let mut cursor = std::io::Cursor::new(data);
        assert_eq!(scan_region(&mut cursor, 0, total).len(), 1);
    }

    #[test]
    fn test_extract_memory_literals() {
        // 合成微信内存中的 WCDB 缓存串：x'<64hex key><32hex salt>'
        let key_hex = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let salt_hex = "deadbeefdeadbeefdeadbeefdeadbeef";
        let literal = format!("x'{}{}'", key_hex, salt_hex);
        let mut buf = Vec::new();
        buf.extend_from_slice(b"junk data around ");
        buf.extend_from_slice(literal.as_bytes());
        buf.extend_from_slice(b" trailing");
        // 重复一份（应去重）
        buf.extend_from_slice(literal.as_bytes());
        // 干扰项：长度不足的串不应命中
        buf.extend_from_slice(b"x'00112233'");

        let cands = extract_memory_literals(&buf);
        assert_eq!(cands.len(), 1, "重复与残缺项应被过滤");
        let c = &cands[0];
        let expect_key: Vec<u8> = (0..32)
            .map(|k| u8::from_str_radix(&key_hex[2 * k..2 * k + 2], 16).unwrap())
            .collect();
        let expect_salt: Vec<u8> = (0..16)
            .map(|k| u8::from_str_radix(&salt_hex[2 * k..2 * k + 2], 16).unwrap())
            .collect();
        assert_eq!(&c.key[..], &expect_key[..]);
        assert_eq!(&c.salt[..], &expect_salt[..]);
    }

    /// 密钥匹配端到端：两个库各自独立 salt/enc_key（真实微信每库独立），
    /// 候选集中含正确密钥时必须逐库精确命中，混入错误候选不误报。
    #[test]
    fn test_match_keys_for_dbs() {
        let d = std::env::temp_dir().join(format!(
            "glim-wechat-keyring-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        let key_a: EncKey = [0x11u8; 32];
        let salt_a: [u8; 16] = [0xaa; 16];
        let key_b: EncKey = [0x22u8; 32];
        let salt_b: [u8; 16] = [0xbb; 16];

        let db_a = d.join("message_0.db");
        let db_b = d.join("message_1.db");
        decrypt::test_util::write_sqlcipher_fixture(&vec![0u8; decrypt::PAGE_SIZE], &db_a, &key_a, &salt_a);
        decrypt::test_util::write_sqlcipher_fixture(&vec![0u8; decrypt::PAGE_SIZE], &db_b, &key_b, &salt_b);

        let candidates = vec![
            CandidateKey { key: [0x33u8; 32], salt: salt_a }, // 噪声候选
            CandidateKey { key: key_a, salt: salt_a },
            CandidateKey { key: key_b, salt: salt_b },
        ];
        let paths = vec![db_a.to_string_lossy().to_string(), db_b.to_string_lossy().to_string()];
        let matched = match_keys_for_dbs(&candidates, &paths).unwrap();
        assert_eq!(matched.get(&paths[0]), Some(&key_a));
        assert_eq!(matched.get(&paths[1]), Some(&key_b));

        // 候选缺失 db_b 的密钥 → 该库不出现在结果里
        let partial = match_keys_for_dbs(&candidates[..2], &paths).unwrap();
        assert!(partial.contains_key(&paths[0]));
        assert!(!partial.contains_key(&paths[1]));

        // 文件不存在 → 返回错误
        let missing = match_keys_for_dbs(&candidates, &vec!["/nonexistent/x.db".into()]);
        assert!(missing.is_err());

        let _ = std::fs::remove_dir_all(&d);
    }
}
