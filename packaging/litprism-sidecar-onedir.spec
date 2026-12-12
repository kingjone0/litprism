# -*- mode: python ; coding: utf-8 -*-
# LitPrism sidecar onedir 打包配置（路线 B：Tauri 2 外壳 + Python onedir）
#
# 相比 onefile 的核心改进：
#   1. 启动不再把 ~140 MB 解压到 %TEMP%\_MEI*，冷启动从 3–15s 降到 ~1s；
#   2. 单 OS 进程运行（无 bootloader 启动器 + 子进程双 PID 分裂），杜绝孤儿进程；
#   3. 安装包由 NSIS LZMA 整包压缩，体积远小于 Electron + onefile。

from pathlib import Path

PROJECT_ROOT = Path(SPECPATH).resolve().parent
SRC = PROJECT_ROOT / "src"
STATIC_DIR = SRC / "litprism" / "web" / "static"
CONFIG_EXAMPLE = PROJECT_ROOT / "config" / "config.example.yaml"

block_cipher = None

a = Analysis(
    [str(Path(SPECPATH) / "sidecar_entry.py")],
    pathex=[str(SRC)],
    binaries=[],
    datas=[
        (str(STATIC_DIR / "*"), "litprism/web/static"),
        (str(CONFIG_EXAMPLE), "config"),
    ],
    hiddenimports=[
        "uvicorn.logging",
        "uvicorn.loops.auto",
        "uvicorn.protocols.http.auto",
        "uvicorn.protocols.websockets.auto",
        "uvicorn.lifespan.on",
        "uvicorn.error",
    ],
    hookspath=[],
    hooks_config={},
    runtime_hooks=[],
    excludes=[
        "tkinter",
        "matplotlib",
        "numpy",
        "scipy",
        "pandas",
        "numba",
        "llvmlite",
        "PIL",
        "Pillow",
        "openpyxl",
        "sklearn",
        "torch",
        "cv2",
        "sympy",
        "pyarrow",
        "pytest",
        "IPython",
    ],
    noarchive=False,
)

pyz = PYZ(a.pure, a.zipped_data, cipher=block_cipher)

exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name="litprism-sidecar",
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=False,          # UPX 对 pymupdf DLL 常出问题，宁稳勿坏
    console=True,       # sidecar 握手行走 stdout，外壳以 CREATE_NO_WINDOW 隐藏
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)

coll = COLLECT(
    exe,
    a.binaries,
    a.zipfiles,
    a.datas,
    strip=False,
    upx=False,
    name="litprism-sidecar",
)
