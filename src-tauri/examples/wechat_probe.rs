//! 真机探针：打印微信环境检测结果（数据目录 / 进程 / 版本 / 消息库），
//! 并尝试密钥提取与链接扫描（需 ptrace 权限，失败时打印结构化错误）。
//!
//! 用法：
//! - `cargo run --example wechat_probe`                  仅检测 + 扫描链接
//! - `cargo run --example wechat_probe -- --fetch <目录> [条数]`
//!     额外把前 N 条链接实际抓取并转换为 Markdown 写入目录（验证转换管线）
//!
//! 密钥步骤被 ptrace_scope 拒绝时，按提示执行
//! `sudo sysctl kernel.yama.ptrace_scope=0` 后重试。

/// --fetch 模式：实际抓取前 N 条链接并转换写入（验证 fetch→convert→write 管线）
fn fetch_and_convert(links: &[glim_reader_lib::wechat::messages::LinkItem], dir: &str, limit: usize) {
    use glim_reader_lib::wechat::fetch;
    std::fs::create_dir_all(dir).expect("创建输出目录失败");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async move {
        let client = match fetch::build_client() {
            Ok(c) => c,
            Err(e) => {
                println!("HTTP 客户端构建失败: {e}");
                return;
            }
        };
        for link in links.iter().take(limit) {
            match fetch::fetch_page(&client, &link.url).await {
                Err(e) => println!("✗ 抓取失败 {}: {e}", link.url),
                Ok(page) => {
                    let source_url = fetch::resolve_source_url(&page);
                    let title = if link.title.is_empty() {
                        link.url.clone()
                    } else {
                        link.title.clone()
                    };
                    let article =
                        fetch::html_to_article(&page.body, &title, &link.desc, &source_url);
                    let final_title = if article.title.trim().is_empty() {
                        title
                    } else {
                        article.title.trim().to_string()
                    };
                    let stem = fetch::sanitize_filename(&final_title, &source_url);
                    let path = std::path::Path::new(dir).join(format!("{stem}.md"));
                    let md = fetch::build_markdown(
                        &final_title,
                        &source_url,
                        article.byline.as_deref(),
                        article.excerpt.as_deref(),
                        Some(&fetch::unix_seconds_to_date(link.create_time)),
                        &article.markdown,
                    );
                    match std::fs::write(&path, &md) {
                        Ok(_) => println!(
                            "✓ 已写入 {}（{} 字节，简版兜底={}）",
                            path.display(),
                            md.len(),
                            article.degraded
                        ),
                        Err(e) => println!("✗ 写入失败 {}: {e}", path.display()),
                    }
                }
            }
        }
    });
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fetch_mode = args.first().map(|s| s == "--fetch").unwrap_or(false);
    let fetch_dir = if fetch_mode {
        args.get(1).cloned().unwrap_or_else(|| "/tmp/glim-wechat-probe-out".into())
    } else {
        String::new()
    };
    let fetch_limit: usize = if fetch_mode {
        args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3)
    } else {
        0
    };

    println!("== 微信环境探测 ==");
    let instances = glim_reader_lib::wechat::detect::discover_instances();
    if instances.is_empty() {
        println!("未找到微信数据目录（xwechat_files 各候选根均无消息库）");
    }
    for inst in &instances {
        println!(
            "实例: wxid={} 根={} 消息库={} 个",
            inst.wxid,
            inst.root,
            inst.message_dbs.len()
        );
        for db in &inst.message_dbs {
            println!("  - {db}");
        }
    }
    let info = glim_reader_lib::wechat::detect::detect_wechat_info();
    println!(
        "进程: pid={:?} exe={:?}",
        info.pid, info.exe_path
    );
    println!(
        "版本: {:?} (来源 {:?}) → 策略 {:?}",
        info.version,
        info.version_source,
        glim_reader_lib::wechat::keyring::strategy_for(info.version.as_deref())
    );

    let Some(inst) = instances.first() else {
        return;
    };
    let Some(pid) = info.pid else {
        println!("微信未运行，跳过密钥提取");
        return;
    };
    println!("== 尝试密钥提取（pid {pid}） ==");
    match glim_reader_lib::wechat::keyring::scan_memory_candidates(pid) {
        Err(e) => println!("密钥提取失败: {e}"),
        Ok(candidates) => {
            println!("候选密钥 {} 个", candidates.len());
            match glim_reader_lib::wechat::keyring::match_keys_for_dbs(&candidates, &inst.message_dbs) {
                Err(e) => println!("密钥校验失败: {e}"),
                Ok(keys) => {
                    println!("校验通过 {} 个库", keys.len());
                    let pairs: Vec<(String, [u8; 32])> = keys.into_iter().collect();
                    match glim_reader_lib::wechat::messages::collect_links(&pairs) {
                        Err(e) => println!("链接扫描失败: {e}"),
                        Ok(links) => {
                            println!("文件传输助手链接 {} 条:", links.len());
                            for l in &links {
                                println!("  [{}] {}  {}", l.create_time, l.title, l.url);
                            }
                            if fetch_mode {
                                fetch_and_convert(&links, &fetch_dir, fetch_limit);
                            }
                        }
                    }
                }
            }
        }
    }
}
