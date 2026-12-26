"""发布脚本的校验逻辑：宁可打不出来，也不要打出"看起来新"的旧产物。"""
import importlib.util
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]


def _load(script='release.py'):
    spec = importlib.util.spec_from_file_location('litprism_release', ROOT / 'packaging' / script)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_tauri_rejects_inconsistent_versions(tmp_path, monkeypatch):
    pytest.importorskip("tomllib")
    release = _load("release_tauri.py")
    monkeypatch.setattr(release, "TAURI_CRATE", tmp_path)
    (tmp_path / "Cargo.toml").write_text('[package]\nversion = "1.1.0"', encoding="utf-8")
    config = tmp_path / "tauri.conf.json"
    config.write_text('{"version": "1.0.0"}', encoding="utf-8")
    with pytest.raises(SystemExit, match="版本不一致"):
        release.desktop_version()
    config.write_text('{"version": "1.1.0"}', encoding="utf-8")
    assert release.desktop_version() == "1.1.0"


def test_tauri_allows_only_nsis_bundle_marker_change(tmp_path):
    release = _load('release_tauri.py')
    built = tmp_path / 'built.exe'
    installed = tmp_path / 'installed.exe'
    built.write_bytes(b'first__TAURI_BUNDLE_TYPE_VAR_UNKlast')
    installed.write_bytes(b'first__TAURI_BUNDLE_TYPE_VAR_NSSlast')
    release.verify_nsis_shell(built, installed)
    installed.write_bytes(b'first__TAURI_BUNDLE_TYPE_VAR_NSSold!')
    with pytest.raises(RuntimeError, match='桌面程序'):
        release.verify_nsis_shell(built, installed)


def test_tauri_detects_missing_extra_and_stale_files(tmp_path, monkeypatch):
    release = _load('release_tauri.py')
    monkeypatch.setattr(release, 'ROOT', tmp_path)
    source = tmp_path / 'src/litprism/web/static/index.html'
    config = tmp_path / 'config/config.example.yaml'
    bundle = tmp_path / 'sidecar'
    installed = bundle / '_internal/litprism/web/static/index.html'
    sample = bundle / '_internal/config/config.example.yaml'
    for path in (source, config, installed, sample):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b'current')
    hashes = release.file_hashes(bundle)
    release.verify_sidecar(bundle, hashes)
    extra = bundle / 'old.dll'
    extra.write_bytes(b'old')
    with pytest.raises(RuntimeError, match='old.dll'):
        release.verify_sidecar(bundle, hashes)
    extra.unlink()
    installed.unlink()
    with pytest.raises(RuntimeError, match='index.html'):
        release.verify_sidecar(bundle, hashes)
    installed.write_bytes(b'old')
    with pytest.raises(RuntimeError, match='静态资源'):
        release.verify_sidecar(bundle, release.file_hashes(bundle))
    installed.write_bytes(source.read_bytes())
    sample.write_bytes(b'old')
    with pytest.raises(RuntimeError, match='配置样例'):
        release.verify_sidecar(bundle, release.file_hashes(bundle))


def test_schema_version_matches_source():
    release = _load()
    sys.path.insert(0, str(ROOT / 'src'))
    from litprism.schema import SCHEMA_VERSION
    assert release.code_schema_version() == SCHEMA_VERSION


def test_sha256_reads_whole_file(tmp_path):
    release = _load()
    target = tmp_path / 'a.bin'
    target.write_bytes(b'litprism' * 1000)
    import hashlib
    assert release.sha256(target) == hashlib.sha256(b'litprism' * 1000).hexdigest()


def test_verify_rejects_installer_with_old_sidecar(tmp_path, monkeypatch):
    """安装包里嵌的 sidecar 与 dist 不同 → 必须失败，不能只比时间。"""
    release = _load()
    dist_exe = tmp_path / 'dist' / 'litprism-sidecar.exe'
    dist_exe.parent.mkdir()
    dist_exe.write_bytes(b'NEW' * 1000)
    unpacked = tmp_path / 'installer' / 'win-unpacked' / 'resources' / 'litprism-sidecar.exe'
    unpacked.parent.mkdir(parents=True)
    unpacked.write_bytes(b'OLD' * 1000)
    (tmp_path / 'installer' / 'LitPrism-Setup-0.1.0.exe').write_bytes(b'setup')

    monkeypatch.setattr(release, 'SIDECAR', dist_exe)
    monkeypatch.setattr(release, 'UNPACKED_SIDECAR', unpacked)
    monkeypatch.setattr(release, 'INSTALLER_DIR', tmp_path / 'installer')
    monkeypatch.setattr(release, 'MANIFEST', tmp_path / 'manifest.json')

    try:
        release.verify(15)
    except SystemExit as exc:
        assert '体积' in str(exc) or '内容' in str(exc)
    else:
        raise AssertionError('旧 sidecar 应被拒绝')


def test_verify_writes_manifest_when_hashes_match(tmp_path, monkeypatch):
    release = _load()
    payload = b'SAME' * 1000
    dist_exe = tmp_path / 'dist' / 'sidecar.exe'
    dist_exe.parent.mkdir()
    dist_exe.write_bytes(payload)
    unpacked = tmp_path / 'installer' / 'win-unpacked' / 'resources' / 'litprism-sidecar.exe'
    unpacked.parent.mkdir(parents=True)
    unpacked.write_bytes(payload)
    setup = tmp_path / 'installer' / 'LitPrism-Setup-0.1.0.exe'
    setup.write_bytes(b'setup')
    import os
    os.utime(setup, (dist_exe.stat().st_atime + 5, dist_exe.stat().st_mtime + 5))

    monkeypatch.setattr(release, 'SIDECAR', dist_exe)
    monkeypatch.setattr(release, 'UNPACKED_SIDECAR', unpacked)
    monkeypatch.setattr(release, 'INSTALLER_DIR', tmp_path / 'installer')
    monkeypatch.setattr(release, 'MANIFEST', tmp_path / 'manifest.json')

    manifest = release.verify(15)
    assert manifest['schema'] == 15
    assert (tmp_path / 'manifest.json').exists()
    assert manifest['sidecar']['bytes'] == len(payload)
