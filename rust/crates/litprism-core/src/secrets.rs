//! Local API key secret storage, wire-compatible with Python `src/litprism/secrets.py`.
//!
//! Storage backends (priority order):
//! 1. Windows DPAPI (`dpapi:<base64>`) with description `"litprism"` — byte-compatible
//!    with Python `win32crypt.CryptProtectData(..., "litprism", None, None, None, 0)`.
//! 2. Local random AES-256-GCM key (`aesgcm:<base64(nonce12 + ct)>`, AAD `b"litprism"`).
//! 3. Base64 obfuscation fallback (`weak:<base64>`), explicitly flagged as non-encrypted.

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use thiserror::Error;
use uuid::Uuid;

pub const PREFIX_DPAPI: &str = "dpapi:";
pub const PREFIX_AES: &str = "aesgcm:";
pub const PREFIX_WEAK: &str = "weak:";
const AAD: &[u8] = b"litprism";

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("密钥不能为空")]
    EmptySecret,
    #[error("DPAPI 加密或解密失败: {0}")]
    Dpapi(String),
    #[error("AES-GCM 加密或解密失败: {0}")]
    AesGcm(String),
    #[error("密钥解码失败: {0}")]
    Decode(String),
    #[error("读写密钥文件失败: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, Serialize)]
pub struct SecretStoreInfo {
    pub backend: String,
    pub path: String,
    pub count: usize,
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretBackend {
    Dpapi,
    AesGcm,
    Weak,
}

impl SecretBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dpapi => "dpapi",
            Self::AesGcm => "aesgcm",
            Self::Weak => "weak",
        }
    }
}

pub struct SecretStore {
    dir: PathBuf,
    path: PathBuf,
    key_path: PathBuf,
    backend: SecretBackend,
    data: BTreeMap<String, String>,
}

impl SecretStore {
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, SecretError> {
        #[cfg(windows)]
        let backend = SecretBackend::Dpapi;
        #[cfg(not(windows))]
        let backend = SecretBackend::AesGcm;
        Self::open_with_backend(data_dir, backend)
    }

    pub fn open_with_backend(
        data_dir: impl AsRef<Path>,
        backend: SecretBackend,
    ) -> Result<Self, SecretError> {
        let dir = data_dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let path = dir.join("secrets.json");
        let key_path = dir.join(".secrets.key");
        let data = load_map(&path);
        Ok(Self {
            dir,
            path,
            key_path,
            backend,
            data,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn backend(&self) -> &'static str {
        self.backend.as_str()
    }

    pub fn describe(&self) -> SecretStoreInfo {
        let note = match self.backend {
            SecretBackend::Dpapi => "使用 Windows DPAPI 加密，绑定当前用户与本机。".to_string(),
            SecretBackend::AesGcm => {
                "使用本地 AES-GCM 加密，主密钥存放于同目录受限文件。".to_string()
            }
            SecretBackend::Weak => {
                "⚠️ 未找到可用的加密后端，当前仅为 Base64 混淆，**不是加密**。".to_string()
            }
        };
        SecretStoreInfo {
            backend: self.backend.as_str().to_string(),
            path: self.path.to_string_lossy().to_string(),
            count: self.data.len(),
            note,
        }
    }

    pub fn set(&mut self, name: &str, plaintext: &str) -> Result<String, SecretError> {
        if plaintext.is_empty() {
            return Err(SecretError::EmptySecret);
        }
        let token = self.encrypt(plaintext)?;
        let short = &Uuid::new_v4().simple().to_string()[..8];
        let reference = format!("{name}_{short}");
        self.data.insert(reference.clone(), token);
        self.save()?;
        Ok(reference)
    }

    pub fn get(&self, reference: Option<&str>) -> Option<String> {
        let reference = reference.filter(|s| !s.is_empty())?;
        let token = self.data.get(reference)?;
        self.decrypt(token).ok()
    }

    pub fn delete(&mut self, reference: Option<&str>) -> Result<bool, SecretError> {
        let Some(reference) = reference.filter(|s| !s.is_empty()) else {
            return Ok(false);
        };
        if self.data.remove(reference).is_none() {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    pub fn has(&self, reference: Option<&str>) -> bool {
        reference
            .filter(|s| !s.is_empty())
            .map(|r| self.data.contains_key(r))
            .unwrap_or(false)
    }

    /// Masked label for UI display — never returns plaintext.
    pub fn mask(&self, reference: Option<&str>) -> String {
        if !self.has(reference) {
            return "未配置".to_string();
        }
        let plain = self.get(reference).unwrap_or_default();
        let chars: Vec<char> = plain.chars().collect();
        if chars.len() <= 8 {
            return "已配置".to_string();
        }
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}…{tail}")
    }

    fn encrypt(&self, plaintext: &str) -> Result<String, SecretError> {
        match self.backend {
            SecretBackend::Dpapi => {
                let blob = dpapi_protect(plaintext.as_bytes())?;
                Ok(format!("{PREFIX_DPAPI}{}", B64.encode(blob)))
            }
            SecretBackend::AesGcm => {
                let key = self.aes_key()?;
                let cipher = Aes256Gcm::new_from_slice(&key)
                    .map_err(|e| SecretError::AesGcm(e.to_string()))?;
                let mut nonce_bytes = [0u8; 12];
                getrandom::fill(&mut nonce_bytes)
                    .map_err(|e| SecretError::AesGcm(e.to_string()))?;
                let ct = cipher
                    .encrypt(
                        Nonce::from_slice(&nonce_bytes),
                        Payload {
                            msg: plaintext.as_bytes(),
                            aad: AAD,
                        },
                    )
                    .map_err(|e| SecretError::AesGcm(e.to_string()))?;
                let mut combined = Vec::with_capacity(12 + ct.len());
                combined.extend_from_slice(&nonce_bytes);
                combined.extend_from_slice(&ct);
                Ok(format!("{PREFIX_AES}{}", B64.encode(combined)))
            }
            SecretBackend::Weak => Ok(format!("{PREFIX_WEAK}{}", B64.encode(plaintext.as_bytes()))),
        }
    }

    fn decrypt(&self, token: &str) -> Result<String, SecretError> {
        if let Some(rest) = token.strip_prefix(PREFIX_DPAPI) {
            let blob = B64
                .decode(rest)
                .map_err(|e| SecretError::Decode(e.to_string()))?;
            let plain = dpapi_unprotect(&blob)?;
            return String::from_utf8(plain).map_err(|e| SecretError::Decode(e.to_string()));
        }
        if let Some(rest) = token.strip_prefix(PREFIX_AES) {
            let raw = B64
                .decode(rest)
                .map_err(|e| SecretError::Decode(e.to_string()))?;
            if raw.len() < 12 {
                return Err(SecretError::AesGcm("密文长度不足".into()));
            }
            let (nonce_bytes, ct) = raw.split_at(12);
            let key = self.aes_key()?;
            let cipher = Aes256Gcm::new_from_slice(&key)
                .map_err(|e| SecretError::AesGcm(e.to_string()))?;
            let plain = cipher
                .decrypt(
                    Nonce::from_slice(nonce_bytes),
                    Payload { msg: ct, aad: AAD },
                )
                .map_err(|e| SecretError::AesGcm(e.to_string()))?;
            return String::from_utf8(plain).map_err(|e| SecretError::Decode(e.to_string()));
        }
        let b64 = token.strip_prefix(PREFIX_WEAK).unwrap_or(token);
        let raw = B64
            .decode(b64)
            .map_err(|e| SecretError::Decode(e.to_string()))?;
        String::from_utf8(raw).map_err(|e| SecretError::Decode(e.to_string()))
    }

    fn aes_key(&self) -> Result<[u8; 32], SecretError> {
        if self.key_path.exists() {
            let content = fs::read_to_string(&self.key_path)?;
            let decoded = B64
                .decode(content.trim())
                .map_err(|e| SecretError::Decode(e.to_string()))?;
            let key: [u8; 32] = decoded
                .try_into()
                .map_err(|_| SecretError::AesGcm("AES 主密钥长度必须为 32 字节".into()))?;
            return Ok(key);
        }
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|e| SecretError::AesGcm(e.to_string()))?;
        fs::write(&self.key_path, B64.encode(key))?;
        Ok(key)
    }

    fn save(&self) -> Result<(), SecretError> {
        let tmp = self.path.with_extension("tmp");
        let body = serde_json::to_string_pretty(&self.data)
            .map_err(|e| SecretError::Decode(e.to_string()))?;
        fs::write(&tmp, body)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

fn load_map(path: &Path) -> BTreeMap<String, String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    serde_json::from_str::<BTreeMap<String, String>>(&raw).unwrap_or_default()
}

#[cfg(windows)]
fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>, SecretError> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB},
    };
    let desc_utf16: Vec<u16> = "litprism\0".encode_utf16().collect();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    unsafe {
        let ok = CryptProtectData(
            &in_blob,
            desc_utf16.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
            &mut out_blob,
        );
        if ok == 0 || out_blob.pbData.is_null() {
            return Err(SecretError::Dpapi("CryptProtectData returned 0".into()));
        }
        let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        LocalFree(out_blob.pbData as _);
        Ok(bytes)
    }
}

#[cfg(windows)]
fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, SecretError> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB},
    };
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    unsafe {
        let ok = CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
            &mut out_blob,
        );
        if ok == 0 || out_blob.pbData.is_null() {
            return Err(SecretError::Dpapi("CryptUnprotectData returned 0".into()));
        }
        let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        LocalFree(out_blob.pbData as _);
        Ok(bytes)
    }
}

#[cfg(not(windows))]
fn dpapi_protect(_plaintext: &[u8]) -> Result<Vec<u8>, SecretError> {
    Err(SecretError::Dpapi("非 Windows 平台不支持 DPAPI".into()))
}

#[cfg(not(windows))]
fn dpapi_unprotect(_cipher: &[u8]) -> Result<Vec<u8>, SecretError> {
    Err(SecretError::Dpapi("非 Windows 平台不支持 DPAPI".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_default_backend_roundtrip_and_mask() {
        let tmp = TempDir::new().unwrap();
        let mut store = SecretStore::open(tmp.path()).unwrap();
        let secret = "sk-test-1234567890-abcdef";
        let r = store.set("openai", secret).unwrap();
        assert!(store.has(Some(&r)));
        assert_eq!(store.get(Some(&r)).as_deref(), Some(secret));
        assert_eq!(store.mask(Some(&r)), "sk-t…cdef");
        assert_eq!(store.mask(None), "未配置");

        // Reopen from disk
        let reopened = SecretStore::open(tmp.path()).unwrap();
        assert_eq!(reopened.get(Some(&r)).as_deref(), Some(secret));

        // Delete
        assert!(store.delete(Some(&r)).unwrap());
        assert!(!store.has(Some(&r)));
        assert_eq!(store.get(Some(&r)), None);
    }

    #[test]
    fn test_aes_gcm_and_weak_backends() {
        let tmp = TempDir::new().unwrap();
        let mut aes = SecretStore::open_with_backend(tmp.path(), SecretBackend::AesGcm).unwrap();
        let r_aes = aes.set("provider", "my-secret-value-9999").unwrap();
        assert_eq!(aes.get(Some(&r_aes)).as_deref(), Some("my-secret-value-9999"));

        let raw_json = fs::read_to_string(tmp.path().join("secrets.json")).unwrap();
        assert!(raw_json.contains("aesgcm:"));
        assert!(!raw_json.contains("my-secret-value-9999"));

        let mut weak = SecretStore::open_with_backend(tmp.path(), SecretBackend::Weak).unwrap();
        let r_weak = weak.set("short", "12345").unwrap();
        assert_eq!(weak.get(Some(&r_weak)).as_deref(), Some("12345"));
        assert_eq!(weak.mask(Some(&r_weak)), "已配置");
    }

    #[test]
    fn test_empty_secret_rejected() {
        let tmp = TempDir::new().unwrap();
        let mut store = SecretStore::open(tmp.path()).unwrap();
        assert!(matches!(store.set("k", ""), Err(SecretError::EmptySecret)));
    }
}
