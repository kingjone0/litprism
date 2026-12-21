"""API Key 的安全存储。

为什么不能明文放 config.yaml
----------------------------
配置文件会被复制、备份、误传到 Git。明文 Key 一旦泄露就是真实损失。

存储策略（按可用性降级）
------------------------
1. **Windows DPAPI**（首选）—— 用当前 Windows 用户凭据加密。
   密文只在这台机器、这个用户下能解，换机器或换用户都解不开。
   **不需要额外管理主密钥** —— 这正是它的价值。
2. **本地随机密钥 + AES-GCM**（非 Windows）—— 主密钥放在权限受限的文件里。
3. **Base64 混淆**（兜底）—— **不是加密**，会在状态里明确标注 `weak`，
   让用户知道风险，而不是误以为安全。

存储位置：``<数据目录>/secrets.json``（已加入 .gitignore）
"""

from __future__ import annotations

import base64
import json
import os
import secrets
import uuid
from pathlib import Path
from typing import Any

PREFIX_DPAPI = "dpapi:"
PREFIX_AES = "aesgcm:"
PREFIX_WEAK = "weak:"


def _try_dpapi() -> tuple[Any, Any] | None:
    """Windows DPAPI via stdlib ctypes (crypt32.dll), no pywin32 required.

    Produces and consumes the exact same blob format as ``win32crypt`` and
    ``litprism-core`` Rust DPAPI (description ``"litprism"``, flags ``0``).
    """
    if os.name != "nt":
        return None
    try:
        import ctypes
        from ctypes import wintypes

        crypt32 = ctypes.WinDLL("crypt32", use_last_error=True)
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

        class _DataBlob(ctypes.Structure):
            _fields_ = [("cbData", wintypes.DWORD), ("pbData", ctypes.POINTER(ctypes.c_char))]

        crypt32.CryptProtectData.argtypes = [
            ctypes.POINTER(_DataBlob),
            wintypes.LPCWSTR,
            ctypes.POINTER(_DataBlob),
            wintypes.LPVOID,
            wintypes.LPVOID,
            wintypes.DWORD,
            ctypes.POINTER(_DataBlob),
        ]
        crypt32.CryptProtectData.restype = wintypes.BOOL
        crypt32.CryptUnprotectData.argtypes = [
            ctypes.POINTER(_DataBlob),
            ctypes.POINTER(wintypes.LPWSTR),
            ctypes.POINTER(_DataBlob),
            wintypes.LPVOID,
            wintypes.LPVOID,
            wintypes.DWORD,
            ctypes.POINTER(_DataBlob),
        ]
        crypt32.CryptUnprotectData.restype = wintypes.BOOL
        kernel32.LocalFree.argtypes = [wintypes.HLOCAL]
        kernel32.LocalFree.restype = wintypes.HLOCAL

        def _make_blob(raw: bytes):
            buf = ctypes.create_string_buffer(raw, len(raw))
            return _DataBlob(len(raw), ctypes.cast(buf, ctypes.POINTER(ctypes.c_char))), buf

        def _protect(raw: bytes) -> bytes:
            in_blob, _keep = _make_blob(raw)
            out_blob = _DataBlob()
            if not crypt32.CryptProtectData(
                ctypes.byref(in_blob), "litprism", None, None, None, 0, ctypes.byref(out_blob)
            ):
                raise ctypes.WinError(ctypes.get_last_error())
            try:
                return ctypes.string_at(out_blob.pbData, out_blob.cbData)
            finally:
                if out_blob.pbData:
                    kernel32.LocalFree(ctypes.cast(out_blob.pbData, wintypes.HLOCAL))

        def _unprotect(raw: bytes) -> bytes:
            in_blob, _keep = _make_blob(raw)
            out_blob = _DataBlob()
            if not crypt32.CryptUnprotectData(
                ctypes.byref(in_blob), None, None, None, None, 0, ctypes.byref(out_blob)
            ):
                raise ctypes.WinError(ctypes.get_last_error())
            try:
                return ctypes.string_at(out_blob.pbData, out_blob.cbData)
            finally:
                if out_blob.pbData:
                    kernel32.LocalFree(ctypes.cast(out_blob.pbData, wintypes.HLOCAL))

        return _protect, _unprotect
    except Exception:  # noqa: BLE001
        return None


def _try_cryptography() -> Any:
    try:
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM  # type: ignore

        return AESGCM
    except Exception:  # noqa: BLE001
        return None


class SecretStore:
    """本地密钥存储。接口只暴露 ref，不暴露明文。"""

    def __init__(self, data_dir: str | Path):
        self.dir = Path(data_dir)
        self.dir.mkdir(parents=True, exist_ok=True)
        self.path = self.dir / "secrets.json"
        self._key_path = self.dir / ".secrets.key"
        self._data: dict[str, str] = self._load()

    # ------------------------------------------------------------------
    @property
    def backend(self) -> str:
        if _try_dpapi() is not None:
            return "dpapi"
        if _try_cryptography() is not None:
            return "aesgcm"
        return "weak"

    def describe(self) -> dict:
        info = {
            "backend": self.backend,
            "path": str(self.path),
            "count": len(self._data),
        }
        if self.backend == "dpapi":
            info["note"] = "使用 Windows DPAPI 加密，绑定当前用户与本机。"
        elif self.backend == "aesgcm":
            info["note"] = "使用本地 AES-GCM 加密，主密钥存放于同目录受限文件。"
        else:
            info["note"] = (
                "⚠️ 未找到可用的加密库，当前仅为 Base64 混淆，**不是加密**。"
                "请安装 cryptography 后重新保存密钥。"
            )
        return info

    # ------------------------------------------------------------------
    def set(self, name: str, plaintext: str) -> str:
        """保存明文，返回 ref（可写入 providers.api_key_ref）。"""
        if not plaintext:
            raise ValueError("密钥不能为空")
        token = self._encrypt(plaintext)
        ref = f"{name}_{uuid.uuid4().hex[:8]}"
        self._data[ref] = token
        self._save()
        return ref

    def get(self, ref: str | None) -> str | None:
        if not ref:
            return None
        token = self._data.get(ref)
        if token is None:
            return None
        try:
            return self._decrypt(token)
        except Exception:  # noqa: BLE001
            return None

    def delete(self, ref: str | None) -> bool:
        if not ref or ref not in self._data:
            return False
        del self._data[ref]
        self._save()
        return True

    def has(self, ref: str | None) -> bool:
        return bool(ref) and ref in self._data

    def mask(self, ref: str | None) -> str:
        """给界面用的掩码文本 —— 绝不返回明文。"""
        if not self.has(ref):
            return "未配置"
        plain = self.get(ref)
        if plain is None:
            return "无法解密"
        if len(plain) <= 8:
            return "已配置"
        return f"{plain[:4]}…{plain[-4:]}"

    # ------------------------------------------------------------------
    # 加密后端
    # ------------------------------------------------------------------
    def _encrypt(self, plaintext: str) -> str:
        dpapi = _try_dpapi()
        if dpapi is not None:
            blob = dpapi[0](plaintext.encode("utf-8"))
            return PREFIX_DPAPI + base64.b64encode(blob).decode()

        AESGCM = _try_cryptography()
        if AESGCM is not None:
            key = self._aes_key()
            nonce = os.urandom(12)
            ct = AESGCM(key).encrypt(nonce, plaintext.encode("utf-8"), b"litprism")
            return PREFIX_AES + base64.b64encode(nonce + ct).decode()

        return PREFIX_WEAK + base64.b64encode(plaintext.encode("utf-8")).decode()

    def _decrypt(self, token: str) -> str:
        if token.startswith(PREFIX_DPAPI):
            dpapi = _try_dpapi()
            if dpapi is None:
                raise RuntimeError("当前系统不支持 Windows DPAPI，无法解密 DPAPI 密文")
            blob = base64.b64decode(token[len(PREFIX_DPAPI):])
            return dpapi[1](blob).decode("utf-8")

        if token.startswith(PREFIX_AES):
            AESGCM = _try_cryptography()
            if AESGCM is None:
                raise RuntimeError("缺少 cryptography，无法解密 AES-GCM 密文")
            raw = base64.b64decode(token[len(PREFIX_AES):])
            nonce, ct = raw[:12], raw[12:]
            return AESGCM(self._aes_key()).decrypt(nonce, ct, b"litprism").decode("utf-8")

        if token.startswith(PREFIX_WEAK):
            return base64.b64decode(token[len(PREFIX_WEAK):]).decode("utf-8")

        # 兼容历史：无前缀视为 weak
        return base64.b64decode(token).decode("utf-8")

    def _aes_key(self) -> bytes:
        if self._key_path.exists():
            return base64.b64decode(self._key_path.read_text(encoding="utf-8").strip())
        key = secrets.token_bytes(32)
        self._key_path.write_text(base64.b64encode(key).decode(), encoding="utf-8")
        try:  # 尽力收紧权限（Windows 上不一定完全生效）
            os.chmod(self._key_path, 0o600)
        except Exception:  # noqa: BLE001
            pass
        return key

    # ------------------------------------------------------------------
    def _load(self) -> dict[str, str]:
        if not self.path.exists():
            return {}
        try:
            raw = json.loads(self.path.read_text(encoding="utf-8"))
            return raw if isinstance(raw, dict) else {}
        except (json.JSONDecodeError, OSError):
            return {}

    def _save(self) -> None:
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps(self._data, ensure_ascii=False, indent=2), encoding="utf-8")
        tmp.replace(self.path)
