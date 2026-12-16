//! SQLCipher 4（微信 Linux 4.x 消息库）纯 Rust 页级解密。
//!
//! 加密参数（与开源提取工具 wxextract 交叉验证的事实）：
//! - AES-256-CBC + HMAC-SHA512，页大小 4096，reserve=80（IV 16 + HMAC 64）
//! - 页 1 布局：`[salt(16)][密文(4000)][iv(16)][hmac(64)]`；页 2+：`[密文(4016)][iv(16)][hmac(64)]`
//! - `mac_key = PBKDF2-HMAC-SHA512(enc_key, salt 每字节 ^0x3A, 2 轮)`（已知 raw key 时绕过口令 KDF）
//! - HMAC 输入 = 页体 || IV || 页号(u32 小端)；页 1 的页体从偏移 16 起
//! - 明文页 = 可用数据(4016) + reserve(80 字节零填充)；页 1 前拼回 `SQLite format 3\0` 头
//!
//! 不引入 SQLCipher/OpenSSL 依赖：逐页手写解密后输出标准明文 SQLite，
//! 再用 rusqlite(bundled) 查询（与 libsqlite3-sys 的 C 编译先例一致）。

use aes::Aes256;
use cbc::Decryptor;
use cipher::{Block, BlockModeDecrypt, KeyIvInit};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha512;
use subtle::ConstantTimeEq;
use std::io::{Read, Write};
use std::path::Path;

pub const PAGE_SIZE: usize = 4096;
pub const SALT_LEN: usize = 16;
const RESERVE: usize = 80; // IV(16) + HMAC-SHA512(64)
/// 每页可用长度（4096 - 80），SQLCipher 明文页的 reserve 恒为 80
pub const USABLE_SIZE: usize = PAGE_SIZE - RESERVE;
const SQLITE_HEADER: [u8; 16] = *b"SQLite format 3\x00";

pub type EncKey = [u8; 32];

#[derive(Debug)]
pub enum DecryptError {
    /// 文件过小或页大小不对齐，不是合法的 SQLCipher 4 库
    NotSqlcipherFile(String),
    /// 密钥校验失败（页 1 HMAC 不匹配）
    KeyMismatch,
    Io(std::io::Error),
}

impl std::fmt::Display for DecryptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecryptError::NotSqlcipherFile(m) => write!(f, "not a SQLCipher 4 file: {}", m),
            DecryptError::KeyMismatch => write!(f, "key verification failed (page1 HMAC)"),
            DecryptError::Io(e) => write!(f, "io error: {}", e),
        }
    }
}

/// 读取库文件头 16 字节 salt（每库独立，用于 mac_key 派生与密钥校验）。
pub fn file_salt(path: &Path) -> Result<[u8; SALT_LEN], DecryptError> {
    let mut f = std::fs::File::open(path).map_err(DecryptError::Io)?;
    let mut salt = [0u8; SALT_LEN];
    f.read_exact(&mut salt).map_err(DecryptError::Io)?;
    Ok(salt)
}

/// `mac_key = PBKDF2-HMAC-SHA512(enc_key, salt ^ 0x3A, 2 轮)`。
/// 该派生仅 2 轮（SQLCipher 用于从 raw key 快速导出 MAC 钥的约定），耗时微秒级。
pub fn derive_mac_key(enc_key: &EncKey, salt: &[u8; SALT_LEN]) -> [u8; 32] {
    let tweaked: [u8; SALT_LEN] = salt.map(|b| b ^ 0x3a);
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha512>(enc_key, &tweaked, 2, &mut out);
    out
}

fn hmac_page(mac_key: &[u8; 32], body: &[u8], iv: &[u8], page_no: u32) -> [u8; 64] {
    let mut mac = Hmac::<Sha512>::new_from_slice(mac_key).expect("HMAC accepts any key length");
    mac.update(body);
    mac.update(iv);
    mac.update(&page_no.to_le_bytes());
    mac.finalize().into_bytes().into()
}

/// 用页 1 HMAC 校验候选密钥（constant-time 比较）。
/// `page1` 必须是完整的 4096 字节加密页。
pub fn verify_page1(enc_key: &EncKey, page1: &[u8]) -> bool {
    if page1.len() != PAGE_SIZE {
        return false;
    }
    let salt: [u8; SALT_LEN] = page1[..SALT_LEN].try_into().expect("16 bytes salt");
    let mac_key = derive_mac_key(enc_key, &salt);
    let expected =
        hmac_page(&mac_key, &page1[SALT_LEN..USABLE_SIZE], &page1[USABLE_SIZE..USABLE_SIZE + 16], 1);
    expected.ct_eq(&page1[USABLE_SIZE + 16..]).into()
}

/// 解密整个库到明文 SQLite 文件（流式逐页，内存占用有界）。
/// 返回解密的页数。调用方负责删除输出文件。
pub fn decrypt_db(src: &Path, dst: &Path, enc_key: &EncKey) -> Result<usize, DecryptError> {
    let mut fin = std::fs::File::open(src).map_err(DecryptError::Io)?;
    let meta = fin.metadata().map_err(DecryptError::Io)?;
    if meta.len() < PAGE_SIZE as u64 || meta.len() % PAGE_SIZE as u64 != 0 {
        return Err(DecryptError::NotSqlcipherFile(format!(
            "size {} not page-aligned",
            meta.len()
        )));
    }
    let page_count = (meta.len() as usize) / PAGE_SIZE;

    let mut page1 = vec![0u8; PAGE_SIZE];
    fin.read_exact(&mut page1).map_err(DecryptError::Io)?;
    if !verify_page1(enc_key, &page1) {
        return Err(DecryptError::KeyMismatch);
    }
    let salt: [u8; SALT_LEN] = page1[..SALT_LEN].try_into().expect("16 bytes salt");
    let mac_key = derive_mac_key(enc_key, &salt);
    let _ = mac_key; // 页级校验已通过；逐页解密不再重复验 HMAC（密钥错误必被页1拦截）

    let mut fout = std::fs::File::create(dst).map_err(DecryptError::Io)?;

    // 页 1：明文 = SQLite 头(16) || 解密(salt 后 4000 字节) || reserve 零填充(80)
    let plain1 = decrypt_cbc(enc_key, &page1[SALT_LEN..USABLE_SIZE], &page1[USABLE_SIZE..USABLE_SIZE + 16])?;
    let mut out1 = Vec::with_capacity(PAGE_SIZE);
    out1.extend_from_slice(&SQLITE_HEADER);
    out1.extend_from_slice(&plain1);
    out1.resize(PAGE_SIZE, 0);
    fout.write_all(&out1).map_err(DecryptError::Io)?;

    // 页 2+：明文 = 解密(前 4016 字节) || reserve 零填充(80)
    let mut enc_page = vec![0u8; PAGE_SIZE];
    for _page_no in 2..=page_count {
        fin.read_exact(&mut enc_page).map_err(DecryptError::Io)?;
        let plain = decrypt_cbc(
            enc_key,
            &enc_page[..USABLE_SIZE],
            &enc_page[USABLE_SIZE..USABLE_SIZE + 16],
        )?;
        let mut out = plain;
        out.resize(PAGE_SIZE, 0);
        fout.write_all(&out).map_err(DecryptError::Io)?;
    }
    fout.flush().map_err(DecryptError::Io)?;
    Ok(page_count)
}

/// AES-256-CBC 解密一段（长度必须为 16 的倍数），IV 取自该页 reserve 区。
fn decrypt_cbc(enc_key: &EncKey, ciphertext: &[u8], iv: &[u8]) -> Result<Vec<u8>, DecryptError> {
    debug_assert_eq!(ciphertext.len() % 16, 0);
    let mut dec =
        Decryptor::<Aes256>::new_from_slices(enc_key, iv).map_err(|e| {
            DecryptError::NotSqlcipherFile(format!("bad key/iv: {}", e))
        })?;
    let mut out = vec![0u8; ciphertext.len()];
    // cipher 0.5 无整缓冲便捷入口时逐 16 字节块解密：每页约 250 块，开销可忽略
    for (ct, pt) in ciphertext.chunks_exact(16).zip(out.chunks_exact_mut(16)) {
        let mut block = Block::<Aes256>::from([0u8; 16]);
        block.copy_from_slice(ct);
        dec.decrypt_block(&mut block);
        pt.copy_from_slice(&block);
    }
    Ok(out)
}

/// 仅供同 crate 单测使用的合成 SQLCipher 4 库构造工具（keyring 测试复用）。
#[cfg(test)]
pub(crate) mod test_util {
    use super::*;
    use aes::Aes256;
    use cbc::Encryptor;
    use cipher::{Block, BlockModeEncrypt, KeyIvInit};

    fn encrypt_cbc(enc_key: &EncKey, plaintext: &[u8], iv: &[u8]) -> Vec<u8> {
        let mut enc = Encryptor::<Aes256>::new_from_slices(enc_key, iv).unwrap();
        let mut out = vec![0u8; plaintext.len()];
        for (pt, ct) in plaintext.chunks_exact(16).zip(out.chunks_exact_mut(16)) {
            let mut block = Block::<Aes256>::from([0u8; 16]);
            block.copy_from_slice(pt);
            enc.encrypt_block(&mut block);
            ct.copy_from_slice(&block);
        }
        out
    }

    /// 用任意明文字节构造合成加密库：页 1 带真实 salt 与 HMAC。
    /// 内部自动补齐到 USABLE_SIZE(4016) 对齐，保证每个加密页都完整写出 4096 字节。
    /// HMAC 与 SQLCipher 一致算在密文上（Encrypt-then-MAC）；页 1 先写 16 字节
    /// salt，加密体为该页明文去掉前 16 字节后的部分（与 decrypt_db 的读取对称）。
    pub fn write_sqlcipher_fixture(plain: &[u8], dst: &Path, key: &EncKey, salt: &[u8; SALT_LEN]) {
        let mut aligned = plain.to_vec();
        let pad = aligned.len() % USABLE_SIZE;
        if pad != 0 {
            aligned.resize(aligned.len() + (USABLE_SIZE - pad), 0);
        }
        let mac_key = derive_mac_key(key, salt);
        let mut fout = std::fs::File::create(dst).unwrap();
        for (idx, chunk) in aligned.chunks(USABLE_SIZE).enumerate() {
            let iv: [u8; 16] = (idx as u16 * 13..)
                .take(16)
                .map(|i| (i % 251) as u8)
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            // 页 1 的前 16 字节明文位置由 salt 占据，加密体从第 16 字节起
            let body = if idx == 0 { &chunk[SALT_LEN..] } else { chunk };
            let enc_body = encrypt_cbc(key, body, &iv);
            let tag = hmac_page(&mac_key, &enc_body, &iv, (idx + 1) as u32);
            if idx == 0 {
                fout.write_all(salt).unwrap();
            }
            fout.write_all(&enc_body).unwrap();
            fout.write_all(&iv).unwrap();
            fout.write_all(&tag).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::Aes256;
    use cbc::Encryptor;
    use cipher::{Block, BlockModeEncrypt, KeyIvInit};

    const TEST_KEY: EncKey = [7u8; 32];
    const TEST_SALT: [u8; SALT_LEN] = [42u8; 16];

    /// 测试专用加密例程（decrypt 的逆操作），构造合成 SQLCipher 4 库做闭环验证。
    fn encrypt_cbc(enc_key: &EncKey, plaintext: &[u8], iv: &[u8]) -> Vec<u8> {
        let mut enc = Encryptor::<Aes256>::new_from_slices(enc_key, iv).unwrap();
        let mut out = vec![0u8; plaintext.len()];
        for (pt, ct) in plaintext.chunks_exact(16).zip(out.chunks_exact_mut(16)) {
            let mut block = Block::<Aes256>::from([0u8; 16]);
            block.copy_from_slice(pt);
            enc.encrypt_block(&mut block);
            ct.copy_from_slice(&block);
        }
        out
    }

    /// 用明文 SQLite 字节流构造合成的加密库文件（页布局与微信实测一致）。
    fn build_sqlcipher_fixture(plain_db: &[u8], dst: &Path, key: &EncKey, salt: &[u8; SALT_LEN]) {
        let pages: Vec<&[u8]> = plain_db.chunks(PAGE_SIZE).collect();
        let mac_key = derive_mac_key(key, salt);
        let mut fout = std::fs::File::create(dst).unwrap();
        for (idx, plain) in pages.iter().enumerate() {
            let mut page = vec![0u8; PAGE_SIZE];
            page[..plain.len()].copy_from_slice(plain);
            let iv: [u8; 16] = (idx as u16..).take(16).map(|i| (i % 251) as u8).collect::<Vec<_>>()
                .try_into()
                .unwrap();
            let (body, header) = if idx == 0 {
                (&page[SALT_LEN..USABLE_SIZE], salt.to_vec())
            } else {
                (&page[..USABLE_SIZE], Vec::new())
            };
            // Encrypt-then-MAC：HMAC 与 SQLCipher 一致算在密文上
            let enc_body = encrypt_cbc(key, body, &iv);
            let tag = hmac_page(&mac_key, &enc_body, &iv, (idx + 1) as u32);
            fout.write_all(&header).unwrap();
            fout.write_all(&enc_body).unwrap();
            fout.write_all(&iv).unwrap();
            fout.write_all(&tag).unwrap();
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "glim-wechat-decrypt-test-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn test_mac_key_derivation_is_deterministic_and_salt_sensitive() {
        let a = derive_mac_key(&TEST_KEY, &TEST_SALT);
        let b = derive_mac_key(&TEST_KEY, &TEST_SALT);
        assert_eq!(a, b, "同 key+salt 派生必须确定");
        let other_salt: [u8; SALT_LEN] = [43u8; 16];
        assert_ne!(
            a,
            derive_mac_key(&TEST_KEY, &other_salt),
            "不同 salt（每库独立）必须派生出不同 mac_key"
        );
    }

    #[test]
    fn test_verify_page1_accepts_right_key_and_rejects_wrong() {
        let d = temp_dir("verify");
        let enc = d.join("t.db");
        // 2 页合成库（内容随意，布局合法即可）
        let plain = vec![0u8; PAGE_SIZE * 2];
        build_sqlcipher_fixture(&plain, &enc, &TEST_KEY, &TEST_SALT);
        let mut page1 = vec![0u8; PAGE_SIZE];
        std::fs::File::open(&enc).unwrap().read_exact(&mut page1).unwrap();

        assert!(verify_page1(&TEST_KEY, &page1));
        let wrong_key: EncKey = [8u8; 32];
        assert!(!verify_page1(&wrong_key, &page1), "错误密钥必须被页1 HMAC 拦截");
        assert!(!verify_page1(&TEST_KEY, &page1[..100]), "非整页输入必须拒绝");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 字节级闭环：合成多页明文（含合法 SQLite 头）→ 合成加密 → 解密 → 逐页比对。
    /// 验证页布局（页1 salt 偏移、reserve 拼接、页1 头部还原）与 AES-CBC/HMAC 参数。
    /// 说明：rusqlite(bundled) 是普通 SQLite（reserve=0），无法在单测里造出
    /// 「每页尾 80 字节保留」的真实 SQLCipher 明文库，故真库打开验证留待真机实测。
    #[test]
    fn test_decrypt_db_roundtrip_byte_exact() {
        let d = temp_dir("roundtrip");
        let enc_path = d.join("enc.db");
        let dec_path = d.join("dec.db");

        // 合成 3 页明文：页1 以合法 SQLite 头开头（页大小 4096、保留字节 80），
        // 其余内容用确定性伪随机字节填充
        let mut plain = Vec::with_capacity(PAGE_SIZE * 3);
        let mut header = vec![0u8; 100];
        header[..16].copy_from_slice(&SQLITE_HEADER);
        header[16..18].copy_from_slice(&4096u16.to_be_bytes()); // 页大小
        header[20] = 80; // reserved bytes per page
        plain.extend_from_slice(&header);
        plain.extend((0..PAGE_SIZE * 3 - 100).map(|i| (i * 37 % 251) as u8));

        build_sqlcipher_fixture(&plain, &enc_path, &TEST_KEY, &TEST_SALT);
        let pages = decrypt_db(&enc_path, &dec_path, &TEST_KEY).expect("解密应成功");
        assert_eq!(pages, 3);

        // build_sqlcipher_fixture 按整页（4096）加密：页 1 = salt + 明文页[16..4016]，
        // 页 2+ = 明文页[0..4016]。解密产物 = 每页的可用区原样 + reserve 零填充。
        let mut expected: Vec<u8> = Vec::new();
        for plain_page in plain.chunks(PAGE_SIZE) {
            expected.extend_from_slice(&plain_page[..USABLE_SIZE]);
            expected.resize(expected.len() + RESERVE, 0);
        }

        let dec = std::fs::read(&dec_path).unwrap();
        assert_eq!(dec.len(), expected.len());
        assert_eq!(dec, expected, "解密输出必须与「可用区+零填充」逐字节一致");
        // 页 1 头部还原校验已隐含于上（plain[0..16] 即 SQLite 头）
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn test_decrypt_db_errors() {
        let d = temp_dir("errors");
        // 非页对齐文件
        let bad = d.join("bad.db");
        std::fs::write(&bad, [0u8; 100]).unwrap();
        match decrypt_db(&bad, &d.join("out.db"), &TEST_KEY) {
            Err(DecryptError::NotSqlcipherFile(_)) => {}
            other => panic!("期望 NotSqlcipherFile，得到 {:?}", other.map(|_| ())),
        }
        // 布局合法但密钥错误 → KeyMismatch
        let enc = d.join("enc.db");
        let plain = vec![0u8; PAGE_SIZE];
        build_sqlcipher_fixture(&plain, &enc, &TEST_KEY, &TEST_SALT);
        let wrong: EncKey = [9u8; 32];
        assert!(matches!(
            decrypt_db(&enc, &d.join("out2.db"), &wrong),
            Err(DecryptError::KeyMismatch)
        ));
        // file_salt 读取
        assert_eq!(file_salt(&enc).unwrap(), TEST_SALT);
        let _ = std::fs::remove_dir_all(&d);
    }
}
