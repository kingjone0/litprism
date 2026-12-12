"""一行重建发布所需 sidecar 产物：

    python packaging/build.py            # 默认 onefile（兼容 Electron 发布链）
    python packaging/build.py --onedir   # onedir 模式（路线 B：Tauri 2 外壳 + 零解压冷启动）

产物固定落 ``packaging/dist/``：
- onefile: ``packaging/dist/litprism-sidecar.exe``
- onedir:  ``packaging/dist/litprism-sidecar/litprism-sidecar.exe`` + ``_internal/``
"""

from __future__ import annotations

import argparse
import shutil
import subprocess
import sys
from pathlib import Path

PKG = Path(__file__).resolve().parent
ROOT = PKG.parent
SPEC_ONEFILE = PKG / "litprism-sidecar.spec"
SPEC_ONEDIR = PKG / "litprism-sidecar-onedir.spec"
DIST = PKG / "dist"
WORK = PKG / "build"


def _dir_size_bytes(path: Path) -> int:
    return sum(p.stat().st_size for p in path.rglob("*") if p.is_file())


def build_sidecar(*, onedir: bool = False) -> int:
    try:
        import PyInstaller  # noqa: F401
    except ImportError:
        print("缺少 PyInstaller：python -m pip install pyinstaller", file=sys.stderr)
        return 1

    spec = SPEC_ONEDIR if onedir else SPEC_ONEFILE
    if onedir:
        target_dir = DIST / "litprism-sidecar"
        if target_dir.exists():
            shutil.rmtree(target_dir, ignore_errors=True)

    cmd = [
        sys.executable, "-m", "PyInstaller", str(spec),
        "--noconfirm", "--clean",
        "--distpath", str(DIST),
        "--workpath", str(WORK),
    ]
    print("$", " ".join(cmd), flush=True)
    rc = subprocess.run(cmd, cwd=str(ROOT)).returncode
    if rc != 0:
        return rc

    if onedir:
        out_dir = DIST / "litprism-sidecar"
        exe = out_dir / "litprism-sidecar.exe"
        if not exe.is_file():
            print("未找到 onedir sidecar 产物，构建可能失败", file=sys.stderr)
            return 1
        total_mb = _dir_size_bytes(out_dir) / 1024 / 1024
        print(f"\nsidecar (onedir)：{exe}  (目录总计 {total_mb:.1f} MB)")
    else:
        exe = DIST / "litprism-sidecar.exe"
        if not exe.is_file():
            print("未找到 sidecar 产物，构建可能失败", file=sys.stderr)
            return 1
        print(f"\nsidecar (onefile)：{exe}  ({exe.stat().st_size / 1024 / 1024:.1f} MB)")

    shutil.rmtree(WORK, ignore_errors=True)  # 中间产物不留
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="构建 LitPrism Python sidecar")
    parser.add_argument("--onedir", action="store_true", help="使用 onedir 目录模式（Tauri 2 路线 B）")
    args = parser.parse_args()

    rc = build_sidecar(onedir=args.onedir)
    if rc != 0:
        return rc
    if args.onedir:
        print("\n完成。Tauri 2 外壳将自动加载 packaging/dist/litprism-sidecar/litprism-sidecar.exe")
    else:
        print("\n完成。桌面壳从源码运行：node_modules/electron/dist/electron.exe desktop-electron/main.js")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
