//! 微信 4.x 消息库解析：定位「文件传输助手」会话表，抽取文本与链接卡片中的 URL。
//!
//! 表结构事实（wxextract DATA_CONTRACT 交叉验证）：
//! - 每会话一表 `Msg_<MD5(username)>`；文件传输助手 username = `filehelper`
//!   （md5 hex 大小写约定跨版本不定，运行时查 sqlite_master 后忽略大小写匹配）
//! - 列：local_id, server_id, local_type, real_sender_id, create_time, status,
//!   source, message_content, WCDB_CT_source, WCDB_CT_message_content
//! - `local_type = (subType << 32) | type`；type=1 文本、49 appmsg（链接/文件/引用卡片）
//! - `WCDB_CT_message_content == 4` 时 content 为 zstd 压缩，否则 UTF-8 明文
//! - type=49 的 content 是 XML：标题/描述/链接在 `<appmsg>` 的 `<title>/<des>/<url>`

use super::decrypt::{self, EncKey};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

pub const FILEHELPER_USERNAME: &str = "filehelper";
/// zstd 解压与消息内容处理的单条上限（防异常数据撑爆内存）
const MAX_CONTENT_BYTES: usize = 4 * 1024 * 1024;

/// 抽取出的一个链接（已按 URL 去重，保留最早一条的时间与元数据）。
/// Deserialize：前端在 run 阶段把勾选的链接回传给 wechat_import_run。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LinkItem {
    pub url: String,
    pub title: String,
    pub desc: String,
    /// 消息创建时间（Unix 秒）
    pub create_time: i64,
}

#[derive(Debug)]
pub enum MessageError {
    Db(String),
}

impl std::fmt::Display for MessageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MessageError::Db(m) => write!(f, "消息库读取失败: {}", m),
        }
    }
}

/// `Msg_<md5(username)>` 的 md5 部分（小写 hex；匹配时忽略大小写）。
pub fn session_md5(username: &str) -> String {
    let mut h = Md5::new();
    h.update(username.as_bytes());
    hex_lower(&h.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// 文本消息中的 URL 抽取：RFC3986 常用字符集 + 常见尾随标点裁剪。
/// 中文标点不在字符集内，自然截断（如 "https://a.com，看这个" 只取到 .com）。
pub fn extract_urls_from_text(text: &str) -> Vec<String> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"https?://[A-Za-z0-9\-._~:/?#\[\]@!$&'()*+,;=%]+").unwrap()
    });
    let mut out = Vec::new();
    for m in re.find_iter(text) {
        let mut url = m.as_str().to_string();
        // 裁剪句尾标点（URL 字符集无法区分"链接的一部分"与"句读"）
        while let Some(last) = url.chars().last() {
            if matches!(last, '.' | ',' | ';' | ':' | ')' | ']' | '}' | '!' | '?' | '\'' | '"') {
                url.pop();
            } else {
                break;
            }
        }
        if url.len() > 8 {
            out.push(url);
        }
    }
    out
}

fn is_http_url(url: &str) -> bool {
    let lower = url.trim().to_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// type=49 appmsg XML 解析：返回 (标题, 全部 <url> 文本, 描述)。
/// 用 quick-xml 事件流而非正则：标题可含 `<`/实体/CDATA，正则会截断。
pub fn extract_appmsg_parts(xml: &str) -> (Option<String>, Vec<String>, Option<String>) {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    // 不开 trim_text：实体（&amp;）两侧的空格会被裁掉导致拼接丢空格；
    // 缩进噪音由 flush_text 的 trim 兜底
    reader.config_mut().trim_text(false);
    let mut title: Option<String> = None;
    let mut desc: Option<String> = None;
    let mut urls: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    // 实体（&amp; 等）会被拆成多个 Text 事件，必须跨事件累积到元素结束再定值
    let mut text_buf = String::new();

    fn flush_text(
        current: &Option<String>,
        raw: &str,
        title: &mut Option<String>,
        desc: &mut Option<String>,
        urls: &mut Vec<String>,
    ) {
        let Some(name) = current else { return };
        let s = raw.trim();
        if s.is_empty() {
            return;
        }
        match name.as_str() {
            "title" if title.is_none() => *title = Some(s.to_string()),
            "des" if desc.is_none() => *desc = Some(s.to_string()),
            "url" => urls.push(s.to_string()),
            _ => {}
        }
    }

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                // 嵌套元素（如 refermsg 内的 url）：先把外层累积文本结算掉
                flush_text(&current, &text_buf, &mut title, &mut desc, &mut urls);
                text_buf.clear();
                current = Some(e.name().as_ref().to_string());
            }
            Ok(Event::Text(e)) => {
                // 0.42 的实体反转义在 escape::unescape 自由函数上
                if let Ok(s) = quick_xml::escape::unescape(e.as_ref()) {
                    text_buf.push_str(&s);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                // 实体引用独立成事件且不含定界符（内容为 "amp"/"#38" 等），
                // 补回 &...; 形式再反转义
                let raw = format!("&{};", e.as_ref());
                match quick_xml::escape::unescape(&raw) {
                    Ok(s) => text_buf.push_str(&s),
                    Err(_) => text_buf.push_str(&raw),
                }
            }
            Ok(Event::CData(e)) => {
                text_buf.push_str(e.as_ref());
            }
            Ok(Event::End(_)) => {
                flush_text(&current, &text_buf, &mut title, &mut desc, &mut urls);
                text_buf.clear();
                current = None;
            }
            Ok(Event::Eof) => {
                // 畸形 XML 可能缺 End 标签，EOF 时结算剩余累积文本
                flush_text(&current, &text_buf, &mut title, &mut desc, &mut urls);
                break;
            }
            Err(_) => break, // 畸形 XML 尽力解析，剩余字段留空
            Ok(_) => {}
        }
        buf.clear();
    }
    (title, urls, desc)
}

/// 解密后的消息库 → 全部链接（库内去重、按时间升序）。
pub fn extract_links_from_decrypted(path: &Path) -> Result<Vec<LinkItem>, MessageError> {
    let conn = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|e| MessageError::Db(e.to_string()))?;

    // 定位 filehelper 会话表（md5 hex 大小写跨版本不定，忽略大小写匹配）
    let md5_hex = session_md5(FILEHELPER_USERNAME);
    let table = {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table'")
            .map_err(|e| MessageError::Db(e.to_string()))?;
        let names: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| MessageError::Db(e.to_string()))?
            .filter_map(|r| r.ok())
            .collect();
        names.into_iter().find(|name| {
            name.strip_prefix("Msg_")
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(&md5_hex))
        })
    };
    let Some(table) = table else {
        // filehelper 从未有过消息时该表不存在，属正常情况
        return Ok(Vec::new());
    };

    // 列结构防御式确认：压缩标记列在个别版本可能缺省
    let has_ct_flag = {
        let mut stmt = conn
            .prepare(&format!(r#"PRAGMA table_info("{}")"#, table))
            .map_err(|e| MessageError::Db(e.to_string()))?;
        let names: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| MessageError::Db(e.to_string()))?
            .filter_map(|r| r.ok())
            .collect();
        names.iter().any(|c| c == "WCDB_CT_message_content")
    };
    let sql = if has_ct_flag {
        format!(
            r#"SELECT local_type, create_time, message_content, WCDB_CT_message_content
               FROM "{}" ORDER BY create_time ASC"#,
            table
        )
    } else {
        format!(
            r#"SELECT local_type, create_time, message_content, NULL
               FROM "{}" ORDER BY create_time ASC"#,
            table
        )
    };

    let mut stmt = conn.prepare(&sql).map_err(|e| MessageError::Db(e.to_string()))?;
    let mut rows = stmt.query([]).map_err(|e| MessageError::Db(e.to_string()))?;
    let mut by_url: HashMap<String, LinkItem> = HashMap::new();
    loop {
        // rusqlite 0.43：Rows::next 返回 Result<Option<&Row>>
        let row = match rows.next().map_err(|e| MessageError::Db(e.to_string()))? {
            Some(r) => r,
            None => break,
        };
        use rusqlite::types::Value;
        let local_type: i64 = row.get(0).unwrap_or(0);
        let create_time: i64 = row.get(1).unwrap_or(0);
        let content_val: Value = row.get(2).unwrap_or(Value::Null);
        let ct_flag: i64 = row.get(3).unwrap_or(0);
        let raw: Vec<u8> = match content_val {
            Value::Blob(b) => b,
            Value::Text(s) => s.into_bytes(),
            _ => continue,
        };
        if raw.is_empty() {
            continue;
        }
        let content: Vec<u8> = if ct_flag == 4 {
            match zstd::bulk::decompress(&raw, MAX_CONTENT_BYTES) {
                Ok(c) => c,
                Err(_) => continue, // 解压失败的消息跳过，不影响其余
            }
        } else {
            raw
        };
        if content.len() > MAX_CONTENT_BYTES {
            continue;
        }
        let text = String::from_utf8_lossy(&content);
        let msg_type = (local_type & 0xFFFF_FFFF) as u32;

        // type=49 链接/文件/引用卡片（XML）；type=1 文本可能含裸链接
        let (title, urls, desc) = if msg_type == 49 {
            let (t, mut u, d) = extract_appmsg_parts(&text);
            u.sort();
            u.dedup();
            (t, u, d)
        } else if msg_type == 1 {
            let snippet: String = text.chars().take(80).collect();
            (None, extract_urls_from_text(&text), Some(snippet))
        } else {
            continue;
        };

        for url in urls {
            if !is_http_url(&url) {
                continue;
            }
            let entry = by_url.entry(url.clone()).or_insert_with(|| LinkItem {
                url: url.clone(),
                title: title.clone().unwrap_or_default(),
                desc: desc.clone().unwrap_or_default(),
                create_time,
            });
            // 同 URL 多条：保留最早时间；标题/描述为空时用后补的非空值
            if create_time < entry.create_time {
                entry.create_time = create_time;
            }
            if entry.title.is_empty() {
                if let Some(t) = &title {
                    if !t.is_empty() {
                        entry.title = t.clone();
                    }
                }
            }
            if entry.desc.is_empty() {
                if let Some(d) = &desc {
                    if !d.is_empty() {
                        entry.desc = d.clone();
                    }
                }
            }
        }
    }
    let mut items: Vec<LinkItem> = by_url.into_values().collect();
    items.sort_by_key(|i| i.create_time);
    Ok(items)
}

/// 临时解密文件守卫：作用域结束自动删除（对齐 lib.rs 的 TempFileGuard 模式）。
struct TempDecrypted(std::path::PathBuf);
impl Drop for TempDecrypted {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 逐个解密消息库并抽取链接，合并去重后按时间升序返回。
/// `dbs` 为 (加密库路径, 该库密钥) 列表；任一库解密失败即整体报错。
pub fn collect_links(dbs: &[(String, EncKey)]) -> Result<Vec<LinkItem>, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut merged: HashMap<String, LinkItem> = HashMap::new();
    for (idx, (enc_path, key)) in dbs.iter().enumerate() {
        let tmp = std::env::temp_dir().join(format!("glim-wechat-dec-{}-{}.db", stamp, idx));
        let guard = TempDecrypted(tmp.clone());
        decrypt::decrypt_db(Path::new(enc_path), &tmp, key)
            .map_err(|e| format!("{}: {}", enc_path, e))?;
        for item in extract_links_from_decrypted(&tmp).map_err(|e| {
            format!("{}: {}", enc_path, e)
        })? {
            let entry = merged.entry(item.url.clone()).or_insert(item.clone());
            if item.create_time < entry.create_time {
                entry.create_time = item.create_time;
            }
            if entry.title.is_empty() && !item.title.is_empty() {
                entry.title = item.title.clone();
            }
            if entry.desc.is_empty() && !item.desc.is_empty() {
                entry.desc = item.desc.clone();
            }
        }
        drop(guard);
    }
    let mut out: Vec<LinkItem> = merged.into_values().collect();
    out.sort_by_key(|i| i.create_time);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_session_md5_matches_known_value() {
        // wxextract 给出的 filehelper 表名 md5（忽略大小写约定）
        assert_eq!(
            session_md5(FILEHELPER_USERNAME),
            "9e20f478899dc29eb19741386f9343c8"
        );
    }

    #[test]
    fn test_extract_urls_from_text() {
        let cases = [
            (
                "看这个 https://example.com/a?b=1&c=2 很不错",
                vec!["https://example.com/a?b=1&c=2"],
            ),
            ("https://a.com，看这个", vec!["https://a.com"]),
            (
                "两个 https://a.com/x. 和 https://b.com",
                vec!["https://a.com/x", "https://b.com"],
            ),
            ("weixin://dl/business 不算链接", vec![]),
            ("ftp://nope.example 无 http", vec![]),
            ("(https://a.com/path) 括号内", vec!["https://a.com/path"]),
        ];
        for (text, expect) in cases {
            assert_eq!(extract_urls_from_text(text), expect, "文本: {}", text);
        }
    }

    #[test]
    fn test_extract_appmsg_parts() {
        let xml = r#"<msg><appmsg appid="" sdkver="0">
            <title>架构演进 &amp; 实践</title>
            <des><![CDATA[包含 <特殊> 字符的描述]]></des>
            <type>5</type>
            <url>https://mp.example.com/s?__biz=1</url>
        </appmsg></msg>"#;
        let (title, urls, desc) = extract_appmsg_parts(xml);
        assert_eq!(title.as_deref(), Some("架构演进 & 实践"), "实体必须被反转义");
        assert_eq!(urls, vec!["https://mp.example.com/s?__biz=1"]);
        assert_eq!(desc.as_deref(), Some("包含 <特殊> 字符的描述"), "CDATA 原样保留");
    }

    #[test]
    fn test_extract_appmsg_parts_refermsg_and_malformed() {
        // 引用消息（subType=57）里 refermsg 也带 url，应一并收集
        let xml = r#"<msg><appmsg><title>转发</title><type>57</type><url>https://a.com/main</url>
            <refermsg><url>https://b.com/ref</url></refermsg></appmsg></msg>"#;
        let (_, urls, _) = extract_appmsg_parts(xml);
        assert!(urls.contains(&"https://a.com/main".to_string()));
        assert!(urls.contains(&"https://b.com/ref".to_string()));
        // 畸形 XML 不应 panic
        let (title, _, _) = extract_appmsg_parts("<msg><appmsg><title>残缺");
        assert_eq!(title.as_deref(), Some("残缺"));
    }

    /// 端到端：rusqlite 造含多种消息的明文库 → 抽取 → 断言去重/压缩/过滤。
    #[test]
    fn test_extract_links_from_decrypted() {
        let d = std::env::temp_dir().join(format!(
            "glim-wechat-messages-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let db_path = d.join("dec.db");

        // 字节串字面量只能 ASCII，中文 XML 用 str 传 .as_bytes()
        let zstd_xml = zstd::bulk::compress(
            r#"<msg><appmsg><title>压缩卡片</title><url>https://zstd.example.com/a</url></appmsg></msg>"#.as_bytes(),
            3,
        )
        .unwrap();

        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(&format!(
            r#"
            CREATE TABLE "Msg_{}" (
                local_id INTEGER PRIMARY KEY, server_id INTEGER, local_type INTEGER,
                real_sender_id INTEGER, create_time INTEGER, status INTEGER,
                source BLOB, message_content BLOB, WCDB_CT_source INTEGER,
                WCDB_CT_message_content INTEGER);
            INSERT INTO "Msg_{0}" (local_type, create_time, message_content, WCDB_CT_message_content)
                VALUES (49, 100, '<msg><appmsg><title>链接卡片</title><des>说明A</des><url>https://card.example.com/x</url></appmsg></msg>', 0);
            INSERT INTO "Msg_{0}" (local_type, create_time, message_content, WCDB_CT_message_content)
                VALUES (1, 200, '看 https://text.example.com/p1，还有 https://text.example.com/p1', 0);
            INSERT INTO "Msg_{0}" (local_type, create_time, message_content, WCDB_CT_message_content)
                VALUES (49, 300, '', 4);
            INSERT INTO "Msg_{0}" (local_type, create_time, message_content, WCDB_CT_message_content)
                VALUES (3, 400, '图片消息', 0);
            INSERT INTO "Msg_{0}" (local_type, create_time, message_content, WCDB_CT_message_content)
                VALUES (1, 500, 'weixin://not-a-web-link', 0);
            "#,
            session_md5(FILEHELPER_USERNAME).to_uppercase() // 大写表名，验证忽略大小写匹配
        ))
        .unwrap();
        conn.execute(
            &format!(
                r#"UPDATE "Msg_{}" SET message_content = ?1 WHERE create_time = 300"#,
                session_md5(FILEHELPER_USERNAME).to_uppercase()
            ),
            rusqlite::params![zstd_xml],
        )
        .unwrap();

        let items = extract_links_from_decrypted(&db_path).unwrap();
        let urls: Vec<&str> = items.iter().map(|i| i.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://card.example.com/x",
                "https://text.example.com/p1",
                "https://zstd.example.com/a",
            ],
            "按时间排序、图片/weixin:// 过滤、文本内同 URL 去重"
        );
        let card = &items[0];
        assert_eq!(card.title, "链接卡片");
        assert_eq!(card.desc, "说明A");
        assert_eq!(card.create_time, 100);
        assert_eq!(items[2].title, "压缩卡片", "zstd 内容必须解压");

        // 无 filehelper 表的库 → 空结果而非报错（从未有消息属正常）
        let empty_db = d.join("empty.db");
        let conn2 = rusqlite::Connection::open(&empty_db).unwrap();
        conn2
            .execute("CREATE TABLE Msg_deadc0de (local_type INTEGER)", [])
            .unwrap();
        let items2 = extract_links_from_decrypted(&empty_db).unwrap();
        assert!(items2.is_empty());

        let _ = std::fs::remove_dir_all(&d);
    }

    /// collect_links 全链路：明文库（带 80 字节保留区，模拟 SQLCipher 明文页布局）
    /// → 合成加密 → 解密 → 解析 → 跨库合并。
    #[test]
    fn test_collect_links_over_encrypted_dbs() {
        use decrypt::EncKey;
        use rusqlite::FileControl;
        let d = std::env::temp_dir().join(format!(
            "glim-wechat-collect-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        let table = format!("Msg_{}", session_md5(FILEHELPER_USERNAME));
        let mk_encrypted = |name: &str, urls: &[(&str, i64)], key: EncKey| {
            let plain_path = d.join(format!("{}.plain", name));
            {
                let conn = rusqlite::Connection::open(&plain_path).unwrap();
                // SQLCipher 明文库每页固定 80 字节保留区；在 schema 创建前设置，
                // 使页面内容永远不越过最后 80 字节 —— 与 decrypt 的页布局假设一致，
                // 解密产物才能被普通 SQLite 完整读回
                let mut reserve = 80i32;
                conn.file_control(Some("main"), FileControl::ReserveBytes(&mut reserve))
                    .unwrap();
                conn.execute_batch(&format!(
                    r#"CREATE TABLE "{}" (
                        local_id INTEGER PRIMARY KEY, local_type INTEGER,
                        create_time INTEGER, message_content BLOB, WCDB_CT_message_content INTEGER);"#,
                    table
                ))
                .unwrap();
                for (url, t) in urls {
                    let xml = format!(
                        r#"<msg><appmsg><title>{}</title><url>{}</url></appmsg></msg>"#,
                        url, url
                    );
                    conn.execute(
                        &format!(
                            r#"INSERT INTO "{}" (local_type, create_time, message_content, WCDB_CT_message_content) VALUES (49, ?, ?, 0)"#,
                            table
                        ),
                        rusqlite::params![t, xml.as_bytes()],
                    )
                    .unwrap();
                }
            }
            let plain = std::fs::read(&plain_path).unwrap();
            assert_eq!(plain.len() % 4096, 0, "SQLite 库必须页对齐");
            // 剥掉每页尾 80 字节保留区（SQLCipher 明文页的可用区恰为 4016，
            // 与 decrypt 的页布局假设一致），再交给 fixture 加密
            let mut stripped = Vec::with_capacity(plain.len());
            for page in plain.chunks(4096) {
                stripped.extend_from_slice(&page[..decrypt::USABLE_SIZE]);
            }
            let enc_path = d.join(format!("{}.db", name));
            let salt = [0x5au8; 16];
            decrypt::test_util::write_sqlcipher_fixture(&stripped, &enc_path, &key, &salt);
            enc_path
        };

        let key_a: EncKey = [0x01; 32];
        let key_b: EncKey = [0x02; 32];
        let db_a = mk_encrypted("m0", &[("https://a.example/1", 10)], key_a);
        let db_b = mk_encrypted("m1", &[("https://b.example/2", 20)], key_b);
        let items = collect_links(&[
            (db_a.to_string_lossy().to_string(), key_a),
            (db_b.to_string_lossy().to_string(), key_b),
        ])
        .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "https://a.example/1");
        assert_eq!(items[1].url, "https://b.example/2");

        // 错误密钥 → 返回 Err（包含库路径便于定位）
        let err = collect_links(&[(db_a.to_string_lossy().to_string(), [0xff; 32])]);
        assert!(err.is_err());

        let _ = std::fs::remove_dir_all(&d);
    }
}
