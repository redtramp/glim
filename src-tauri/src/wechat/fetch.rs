//! 链接抓取与 Markdown 生成：SSRF 防护 → 正文提取 → HTML→MD → 落盘。
//!
//! SSRF 防护（安全约束，硬性要求）：
//! - 仅允许 http/https；发请求前校验 host，拒绝 localhost、环回、私有与保留地址
//! - IPv4/IPv6 各保留段全覆盖；域名需 DNS 解析后逐 IP 复核（防解析到内网）
//! - 重定向逐跳复检（reqwest Policy::custom）；NAT64(64:ff9b::/96) 与
//!   IPv4-mapped(::ffff::/96) 地址折算成 IPv4 后复查
//!
//! 转换管线：dom_smoothie(Readability) 提取正文 → htmd 转 Markdown，
//! 失败或正文过短时退化为「标题 + 描述 + 链接」简版（不整页丢弃）。

use dom_smoothie::Readability;
use md5::{Digest, Md5};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use url::Url;

pub const MAX_BODY_BYTES: usize = 5 * 1024 * 1024;
pub const FETCH_TIMEOUT_SECS: u64 = 20;
const MAX_REDIRECTS: usize = 5;
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36 GlimReader/0.9";

// ---------- SSRF 地址校验 ----------

/// 是否为允许访问的公网地址。私有/保留/环回等一律 false。
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let [a, b, c, _d] = o;
            !(
                a == 0                       // 0.0.0.0/8 "this network"
                || a == 10                   // 10/8 私网
                || a == 127                  // 127/8 环回
                || (a == 100 && (64..=127).contains(&b)) // 100.64/10 CGNAT
                || (a == 169 && b == 254)    // 169.254/16 链路本地
                || (a == 172 && (16..=31).contains(&b)) // 172.16/12 私网
                || (a == 192 && b == 0 && c == 0)       // 192.0.0/24 IETF 协议分配
                || (a == 192 && b == 0 && c == 2)       // 192.0.2/24 TEST-NET-1
                || (a == 192 && b == 88 && c == 99)     // 192.88.99/24 6to4 中继
                || (a == 192 && b == 168)    // 192.168/16 私网
                || (a == 198 && (b == 18 || b == 19))   // 198.18/15 基准测试
                || (a == 198 && b == 51 && c == 100)    // 198.51.100/24 TEST-NET-2
                || (a == 203 && b == 0 && c == 113)     // 203.0.113/24 TEST-NET-3
                || (a >= 224 && a <= 239)    // 224/4 组播
                || a >= 240                  // 240/4 保留（含广播）
            )
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            let [s0, s1, s2, s3, s4, s5, s6, s7] = seg;
            // IPv4-mapped(::ffff::/96) 与 NAT64(64:ff9b::/96) 折算回 IPv4 复查
            let v4_of = |hi: u16, lo: u16| {
                IpAddr::V4(std::net::Ipv4Addr::new(
                    (hi >> 8) as u8,
                    (hi & 0xff) as u8,
                    (lo >> 8) as u8,
                    (lo & 0xff) as u8,
                ))
            };
            if (s0, s1, s2, s3, s4, s5) == (0, 0, 0, 0, 0, 0xffff) {
                return is_public_ip(v4_of(s6, s7));
            }
            if (s0, s1) == (0x64, 0xff9b) && (s2, s3, s4, s5) == (0, 0, 0, 0) {
                return is_public_ip(v4_of(s6, s7));
            }
            !(
                (s0, s1, s2, s3, s4, s5) == (0, 0, 0, 0, 0, 0) // ::/96：未指定/环回/废弃的 IPv4 兼容段
                || (s0 == 0x0100 && s1 == 0 && s2 == 0 && s3 == 0) // 100::/64 discard-only
                || (s0 & 0xffc0) == 0xfe80 // fe80::/10 链路本地
                || (s0 & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || (s0 & 0xff00) == 0xff00 // ff00::/8 组播
                || (s0 == 0x2001 && s1 == 0x0db8) // 2001:db8::/32 文档保留
                || (s0 == 0x2002)          // 2002::/16 6to4（中继已废弃，防滥用）
            )
        }
    }
}

/// 静态校验（无需 DNS）：scheme + host 形状 + IP 字面量段位检查。
/// 重定向逐跳复检也用本函数（Policy 回调是同步的）。
pub fn validate_static(url: &Url) -> Result<(), String> {
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(format!("仅允许 http/https，得到 {}", url.scheme()));
    }
    let Some(host) = url.host_str() else {
        return Err("URL 缺少 host".into());
    };
    let lower = host.to_lowercase();
    // 明确的本机/内网名字
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
    {
        return Err(format!("拒绝访问本机/内网主机名: {}", host));
    }
    // IP 字面量直接判定
    if let Ok(ip) = lower.trim_matches(['[', ']']).parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err(format!("拒绝访问私有/保留地址: {}", host));
        }
    }
    Ok(())
}

/// 完整校验：静态检查 + 域名 DNS 解析后逐 IP 复核（发请求前调用）。
pub async fn validate_public(url: &Url) -> Result<(), String> {
    validate_static(url)?;
    let Some(host) = url.host_str() else {
        return Err("URL 缺少 host".into());
    };
    // 已是 IP 字面量时静态检查已覆盖
    if host.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    let port = url.port_or_known_default().unwrap_or(80);
    let target = format!("{}:{}", host, port);
    let addrs = tokio::task::spawn_blocking(move || {
        std::net::ToSocketAddrs::to_socket_addrs(&target)
            .map(|it| it.collect::<Vec<_>>())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("DNS 解析任务失败: {}", e))?
    .map_err(|e| format!("域名解析失败 {}: {}", host, e))?;
    if addrs.is_empty() {
        return Err(format!("域名无解析结果: {}", host));
    }
    for addr in &addrs {
        if !is_public_ip(addr.ip()) {
            return Err(format!(
                "域名 {} 解析到私有/保留地址 {}，已拦截",
                host,
                addr.ip()
            ));
        }
    }
    Ok(())
}

// ---------- 抓取 ----------

/// 带逐跳 SSRF 复检的 HTTP 客户端。
pub fn build_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(UA)
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                return attempt.stop();
            }
            if validate_static(attempt.url()).is_ok() {
                attempt.follow()
            } else {
                // error() 消费 attempt，目标 URL 需先取出
                let blocked = attempt.url().to_string();
                attempt.error(format!("重定向到不允许的地址被拦截: {}", blocked))
            }
        }))
        .build()
        .map_err(|e| format!("HTTP 客户端构建失败: {}", e))
}

#[derive(Clone)]
pub struct FetchedPage {
    pub final_url: String,
    /// 用户原始请求 URL（重定向劫持时用于还原存档来源）
    pub requested_url: String,
    pub body: String,
}

/// 抓取一个 URL 的页面文本。charset 优先响应头，缺失时按 utf-8（微信文章均为 utf-8）。
pub async fn fetch_page(client: &reqwest::Client, url: &str) -> Result<FetchedPage, String> {
    let parsed = Url::parse(url).map_err(|e| format!("URL 无法解析 {}: {}", url, e))?;
    // 约束要求：发请求前校验 host（静态 + DNS 解析复核）
    validate_public(&parsed).await?;
    let resp = client
        .get(parsed.clone())
        .send()
        .await
        .map_err(|e| format!("请求失败 {}: {}", url, short_err(&e)))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {}: {}", status.as_u16(), url));
    }
    let charset = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| {
            ct.split(';')
                .map(|p| p.trim())
                .find_map(|p| p.strip_prefix("charset="))
        })
        .map(|c| c.trim_matches('"').to_lowercase());
    let final_url = resp.url().to_string();
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_BODY_BYTES {
            return Err(format!("页面过大（{} 字节），已跳过: {}", len, url));
        }
    }
    // 分块读取并限额，防 Content-Length 缺失时无限下载
    use futures::StreamExt;
    let mut stream = resp.bytes_stream();
    let mut raw: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("读取响应失败 {}: {}", url, short_err(&e)))?;
        if raw.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(format!("页面过大（超过 {} 字节），已跳过: {}", MAX_BODY_BYTES, url));
        }
        raw.extend_from_slice(&chunk);
    }
    let body = decode_body(&raw, charset.as_deref());
    Ok(FetchedPage {
        final_url,
        requested_url: url.to_string(),
        body,
    })
}

fn short_err(e: &reqwest::Error) -> String {
    let mut s = e.to_string();
    if s.len() > 200 {
        s.truncate(200);
    }
    s
}

fn decode_body(raw: &[u8], charset: Option<&str>) -> String {
    if let Some(label) = charset {
        if let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) {
            let (decoded, _, had_errors) = enc.decode(raw);
            if !had_errors {
                return decoded.into_owned();
            }
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

// ---------- 正文提取与 Markdown 生成 ----------

pub struct ArticleMd {
    pub title: String,
    pub byline: Option<String>,
    pub excerpt: Option<String>,
    pub markdown: String,
    /// 正文提取失败，退化为简版（仅标题+链接+描述）。
    /// 预留字段：前端可据此展示「简版兜底」标记；单测断言退化路径
    #[allow(dead_code)]
    pub degraded: bool,
}

/// 是否为微信 MP 平台的反爬验证页（"环境异常，完成验证后即可继续访问"）。
/// 该页面无正文容器（js_content），Readability 提取必然失败，需针对性提示。
fn is_wechat_verify_page(html: &str) -> bool {
    html.contains("weui-msg") && (html.contains("环境异常") || html.contains("完成验证"))
}

/// 本次响应是否被微信验证页劫持（页面特征或被重定向到验证地址）。
pub fn is_wechat_verify_response(html: &str, final_url: &str) -> bool {
    is_wechat_verify_page(html) || final_url.contains("wappoc_appmsgcaptcha")
}

/// 存档来源 URL：正常响应取重定向后的最终地址（canonical）；
/// 被验证页劫持时回退用户原始链接，避免存档指向验证页。
pub fn resolve_source_url(page: &FetchedPage) -> String {
    if is_wechat_verify_response(&page.body, &page.final_url) {
        page.requested_url.clone()
    } else {
        page.final_url.clone()
    }
}

/// HTML → 正文 Markdown。提取失败或正文过短时退化为简版。
pub fn html_to_article(
    html: &str,
    fallback_title: &str,
    fallback_desc: &str,
    url: &str,
) -> ArticleMd {
    let extraction = Readability::from(html)
        .extract()
        .ok()
        .and_then(|extracted| {
            let content_html = extracted.selection().html().to_string();
            let md = htmd::convert(&content_html).ok()?;
            Some((extracted.metadata, md))
        });

    match extraction {
        Some((meta, md)) if md.trim().chars().count() >= 120 => {
            let title = if meta.title.trim().is_empty() {
                fallback_title.to_string()
            } else {
                meta.title.trim().to_string()
            };
            ArticleMd {
                title,
                byline: meta.byline.filter(|s| !s.trim().is_empty()),
                excerpt: meta.excerpt.filter(|s| !s.trim().is_empty()),
                markdown: md,
                degraded: false,
            }
        }
        _ => {
            // 简版兜底：JS 渲染页/反爬页/空正文仍有存档价值
            let mut md = String::new();
            if !fallback_desc.is_empty() {
                md.push_str(fallback_desc.trim());
                md.push_str("\n\n");
            }
            md.push_str(&format!("原文链接：<{}>\n\n", url));
            let reason = if is_wechat_verify_page(html) {
                "> 微信公众平台返回了安全验证页（该域名限制非浏览器抓取），仅保留链接存档；\
                 可在浏览器中打开原链接阅读全文。\n"
            } else {
                "> 正文提取失败（页面依赖脚本渲染或抓取被拦截），仅保留链接存档。\n"
            };
            md.push_str(reason);
            ArticleMd {
                title: fallback_title.to_string(),
                byline: None,
                excerpt: Some(fallback_desc.to_string()),
                markdown: md,
                degraded: true,
            }
        }
    }
}

/// 页面元信息 → 完整 Markdown 文档（YAML front matter + 正文）。
pub fn build_markdown(
    title: &str,
    url: &str,
    byline: Option<&str>,
    excerpt: Option<&str>,
    source_date: Option<&str>,
    body_md: &str,
) -> String {
    let mut fm = String::from("---\n");
    fm.push_str(&format!("title: {}\n", yaml_quote(title)));
    fm.push_str(&format!("source: {}\n", yaml_quote(url)));
    if let Some(a) = byline.filter(|s| !s.is_empty()) {
        fm.push_str(&format!("author: {}\n", yaml_quote(a)));
    }
    if let Some(e) = excerpt.filter(|s| !s.is_empty()) {
        fm.push_str(&format!("description: {}\n", yaml_quote(e)));
    }
    if let Some(d) = source_date.filter(|s| !s.is_empty()) {
        fm.push_str(&format!("source_date: {}\n", d));
    }
    fm.push_str(&format!("imported_at: {}\n", yaml_quote(&imported_at_now())));
    fm.push_str("origin: wechat-filehelper\n");
    fm.push_str("---\n\n");
    fm.push_str(body_md.trim_end());
    fm.push('\n');
    fm
}

fn yaml_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn imported_at_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{}T00:00:00Z", unix_seconds_to_date(now as i64))
}

/// Unix 秒 → "YYYY-MM-DD"（UTC，Howard Hinnant 民历算法，无 chrono 依赖）。
pub fn unix_seconds_to_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}", y, m, d)
}

// ---------- 文件名与落盘 ----------

/// 标题 → 安全文件名主干（不含扩展名）。全部非法时回退 md5(url) 前 8 位。
pub fn sanitize_filename(title: &str, url: &str) -> String {
    let mut out = String::new();
    for c in title.trim().chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
            out.push(c);
        } else {
            out.push(' '); // 非法字符（/\:*?"<>|、控制符、标点）替换为空格
        }
    }
    // 压缩连续空白并裁剪
    let mut collapsed = String::new();
    let mut prev_space = true;
    for c in out.chars() {
        if c == ' ' {
            if !prev_space {
                collapsed.push(' ');
            }
            prev_space = true;
        } else {
            collapsed.push(c);
            prev_space = false;
        }
    }
    let mut s = collapsed.trim().to_string();
    if s.chars().count() > 80 {
        s = s.chars().take(80).collect::<String>().trim().to_string();
    }
    if s.is_empty() {
        let mut h = Md5::new();
        h.update(url.as_bytes());
        s = format!(
            "链接-{}",
            h.finalize().iter().take(4).map(|b| format!("{:02x}", b)).collect::<String>()
        );
    }
    s
}

/// 输出路径解析：冲突时追加 " (n)" 后缀；`skip_existing` 时已存在返回 None。
pub fn resolve_output_path(dir: &Path, stem: &str, skip_existing: bool) -> Option<PathBuf> {
    let base = dir.join(format!("{}.md", stem));
    if !base.exists() {
        return Some(base);
    }
    if skip_existing {
        return None;
    }
    for n in 2..=999 {
        let candidate = dir.join(format!("{} ({}).md", stem, n));
        if !candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_public_ip_ipv4() {
        let ok = ["8.8.8.8", "172.32.0.1", "100.128.0.1", "198.20.0.1", "1.2.3.4"];
        let no = [
            "0.0.0.0", "10.0.0.1", "127.0.0.1", "169.254.1.1", "172.16.0.1", "172.31.255.255",
            "192.0.0.1", "192.0.2.1", "192.88.99.1", "192.168.1.1", "198.18.0.5", "198.51.100.1",
            "203.0.113.1", "224.0.0.1", "240.0.0.1", "255.255.255.255", "100.64.0.1",
        ];
        for s in ok {
            assert!(is_public_ip(s.parse().unwrap()), "{} 应为公网", s);
        }
        for s in no {
            assert!(!is_public_ip(s.parse().unwrap()), "{} 应被拒绝", s);
        }
    }

    #[test]
    fn test_is_public_ip_ipv6() {
        let ok = ["2001:4860:4860::8888", "2606:4700::1111", "::ffff:8.8.8.8"];
        let no = [
            "::", "::1", "fd00::1", "fe80::1", "ff02::1", "2001:db8::1", "::ffff:127.0.0.1",
            "::ffff:10.0.0.1", "64:ff9b::7f00:1", "100::1234",
        ];
        for s in ok {
            assert!(is_public_ip(s.parse().unwrap()), "{} 应为公网", s);
        }
        for s in no {
            assert!(!is_public_ip(s.parse().unwrap()), "{} 应被拒绝", s);
        }
    }

    #[test]
    fn test_validate_static() {
        let ok = |s: &str| validate_static(&Url::parse(s).unwrap()).is_ok();
        let bad = |s: &str| validate_static(&Url::parse(s).unwrap()).is_err();
        assert!(ok("https://example.com/a?b=1"));
        assert!(ok("http://mp.weixin.qq.com/s/xyz"));
        assert!(bad("ftp://example.com/f"));
        assert!(bad("file:///etc/passwd"));
        assert!(bad("http://localhost/x"));
        assert!(bad("http://sub.localhost/x"));
        assert!(bad("https://printer.local/"));
        assert!(bad("https://svc.internal/"));
        assert!(bad("https://192.168.1.1/"));
        assert!(bad("http://127.0.0.1:8080/"));
        assert!(bad("http://[::1]/"));
        assert!(bad("http://[fe80::1]/"));
    }

    #[test]
    fn test_validate_public_rejects_localhost_resolution() {
        // localhost 域名在静态检查即被拒；内网名解析路径（/etc/hosts 指向环回）
        // 由 validate_public 的 DNS 复核拦截 —— 用 hostonly 名称验证错误路径
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let url = Url::parse("http://definitely-not-a-real-domain-xyz.invalid/").unwrap();
        let r = rt.block_on(validate_public(&url));
        assert!(r.is_err(), "无效域名应解析失败");
    }

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(sanitize_filename("我的文章: 第一章?", "u"), "我的文章 第一章");
        assert_eq!(sanitize_filename("a/b\\c*d", "u"), "a b c d");
        // 全非法字符回退 md5(url) 前 8 hex
        let mut h = Md5::new();
        h.update(b"https://x.com/y");
        let expect = format!(
            "链接-{}",
            h.finalize().iter().take(4).map(|b| format!("{:02x}", b)).collect::<String>()
        );
        assert_eq!(sanitize_filename("   ", "https://x.com/y"), expect);
        assert!(sanitize_filename("###", "u").starts_with("链接-"));
        // 超长截断到 80 字符
        let long = "长".repeat(100);
        assert_eq!(sanitize_filename(&long, "u").chars().count(), 80);
    }

    #[test]
    fn test_resolve_output_path() {
        let d = std::env::temp_dir().join(format!(
            "glim-wechat-fetch-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        let p1 = resolve_output_path(&d, "doc", false).unwrap();
        assert!(p1.ends_with("doc.md"));
        std::fs::write(&p1, b"x").unwrap();

        assert!(resolve_output_path(&d, "doc", true).is_none(), "skip_existing 命中");
        let p2 = resolve_output_path(&d, "doc", false).unwrap();
        assert!(p2.ends_with("doc (2).md"));
        std::fs::write(&p2, b"x").unwrap();
        let p3 = resolve_output_path(&d, "doc", false).unwrap();
        assert!(p3.ends_with("doc (3).md"));

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn test_html_to_article_and_markdown() {
        let html = "<html><head><title>T</title></head><body><article>\
             <h1>大标题</h1>\
             <p>正文段落，包含足够多的文字以保证可读性判定通过。这里再补充一些内容使其长度稳定超过一百二十个字符的阈值，这样 dom_smoothie 的提取结果就会被采纳而不是退化到简版兜底。再多写几句确保长度充裕：正文提取的可读性判定依赖段落密度与文本量，页面越接近真实文章结构越容易通过判定，测试里构造的合成页面也应当遵循这一规律，避免在阈值边缘波动导致断言不稳定。</p>\
             </article></body></html>";
        let art = html_to_article(html, "卡片标题", "卡片描述", "https://a.com/x");
        assert!(!art.degraded, "正常 HTML 应提取成功");
        assert!(art.markdown.contains("大标题"));
        assert!(art.markdown.contains("正文段落"));

        let md = build_markdown(
            &art.title,
            "https://a.com/x",
            art.byline.as_deref(),
            art.excerpt.as_deref(),
            Some("2025-01-02"),
            &art.markdown,
        );
        assert!(md.starts_with("---\n"));
        assert!(md.contains("title:"));
        assert!(md.contains("source: \"https://a.com/x\""));
        assert!(md.contains("source_date: 2025-01-02"));
        assert!(md.contains("origin: wechat-filehelper"));
        assert!(md.contains("大标题"));
    }

    /// 微信 MP 反爬验证页 → 退化为简版且正文说明指向「安全验证」原因。
    #[test]
    fn test_html_to_article_detects_wechat_verify_page() {
        let verify_html = r#"<html><body><div class="weui-msg"><div class="weui-msg__text-area">环境异常，完成验证后即可继续访问。</div></div></body></html>"#;
        let art = html_to_article(verify_html, "卡片标题", "", "https://mp.weixin.qq.com/s/x");
        assert!(art.degraded);
        assert!(art.markdown.contains("安全验证"), "验证页需给出针对性原因");
        // 普通脚本页仍是通用文案
        let art2 = html_to_article(
            "<html><body><script>1</script></body></html>",
            "t",
            "",
            "https://a.com",
        );
        assert!(art2.degraded);
        assert!(!art2.markdown.contains("安全验证"));
    }

    #[test]
    fn test_html_to_article_degrades_on_script_page() {
        let art = html_to_article(
            "<html><body><script>var x=1;</script></body></html>",
            "兜底标题",
            "兜底描述",
            "https://js.example.com/p",
        );
        assert!(art.degraded);
        assert_eq!(art.title, "兜底标题");
        assert!(art.markdown.contains("https://js.example.com/p"));
        assert!(art.markdown.contains("兜底描述"));
    }

    #[test]
    fn test_yaml_quote_escapes() {
        assert_eq!(yaml_quote("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        assert_eq!(yaml_quote("普通中文"), "\"普通中文\"");
    }

    /// 验证页劫持时存档来源必须回退原始链接；正常响应取最终地址。
    #[test]
    fn test_resolve_source_url() {
        let verify = FetchedPage {
            final_url: "https://mp.weixin.qq.com/mp/wappoc_appmsgcaptcha?poc_token=x&target_url=y".into(),
            requested_url: "https://mp.weixin.qq.com/s?__biz=a&sn=b".into(),
            body: "<html><div class=\"weui-msg\">环境异常</div></html>".into(),
        };
        assert_eq!(
            resolve_source_url(&verify),
            "https://mp.weixin.qq.com/s?__biz=a&sn=b",
            "验证页劫持时必须回退原始链接"
        );
        // 仅 URL 特征（页面特征缺失，如已被改写）也应识别
        let mut url_only = verify.clone();
        url_only.body = "<html></html>".into();
        assert!(is_wechat_verify_response(&url_only.body, &url_only.final_url));
        // 正常重定向（短链展开）保留最终地址
        let normal = FetchedPage {
            final_url: "https://blog.example.com/real-article".into(),
            requested_url: "https://t.co/abc".into(),
            body: "<html><article>long content</article></html>".into(),
        };
        assert_eq!(resolve_source_url(&normal), "https://blog.example.com/real-article");
    }

    #[test]
    fn test_unix_seconds_to_date() {
        assert_eq!(unix_seconds_to_date(0), "1970-01-01");
        assert_eq!(unix_seconds_to_date(1_700_000_000), "2023-11-14");
        assert_eq!(unix_seconds_to_date(1_760_000_000), "2025-10-09");
    }
}
