"""Offline regression checks for the Windows migration acceptance script."""
import sqlite3
import sys
from contextlib import closing
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from check_electron_to_tauri_migration import (  # noqa: E402
    check_study_retained,
    sidecar_backend,
    study_fingerprints,
)


@pytest.fixture
def baseline(tmp_path):
    for folder in ("data", "restored-v17"):
        root = tmp_path / folder
        root.mkdir()
        with closing(sqlite3.connect(root / "litprism.db")) as db:
            for table in (
                "conversations", "messages", "chat_runs", "chat_run_calls",
                "semantic_runs", "semantic_reviews", "evidence_sources",
                "annotations", "deliverables", "compare_runs", "compare_run_calls",
            ):
                db.execute(f"CREATE TABLE {table}(content TEXT)")
                if folder == "data" or not table.startswith("compare_"):
                    db.execute(f"INSERT INTO {table} VALUES ('original')")
            db.commit()
    expected = study_fingerprints(tmp_path)
    assert len(expected) == 22
    check_study_retained(tmp_path, expected)
    return expected


@pytest.mark.parametrize("folder,table,change", [
    ("data", "messages", "UPDATE messages SET content='changed'"),
    ("restored-v17", "semantic_reviews", "UPDATE semantic_reviews SET content='changed'"),
    ("data", "compare_run_calls", "DELETE FROM compare_run_calls"),
    ("restored-v17", "compare_runs", "INSERT INTO compare_runs VALUES ('unexpected')"),
])
def test_detect_changes(tmp_path, baseline, folder, table, change):
    with closing(sqlite3.connect(tmp_path / folder / "litprism.db")) as db:
        db.execute(change)
        db.commit()
    with pytest.raises(AssertionError, match=f"{folder}/{table}"):
        check_study_retained(tmp_path, baseline)


def test_missing_db_not_recreated(tmp_path, baseline):
    db = tmp_path / "restored-v17/litprism.db"
    db.unlink()
    with pytest.raises(sqlite3.OperationalError):
        check_study_retained(tmp_path, baseline)
    assert not db.exists()


def test_no_restored_secrets(tmp_path, baseline):
    (tmp_path / "restored-v17/secrets.json").touch()
    with pytest.raises(AssertionError, match="restored secrets"):
        check_study_retained(tmp_path, baseline)


def test_local_default_home_guard_precedes_mkdir(tmp_path, monkeypatch):
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    monkeypatch.setenv("RUNNER_ENVIRONMENT", "local")
    home = tmp_path / "LitPrism"
    with pytest.raises(RuntimeError, match="default user directory"):
        with sidecar_backend(tmp_path / "unused.exe", home, allow_default_home=True):
            pytest.fail("Unexpected backend launch")
    assert not home.exists()
