"""Desktop SQLite ownership must also exclude unchanged v1.0.0 clients."""
import json
import sqlite3
import sys
from contextlib import closing

import pytest

from litprism import config, sidecar
from litprism.db import KnowledgeBase
from litprism.verify import PaperVerifier
from litprism.whitelist import Whitelist


@pytest.fixture
def cfg(tmp_path):
    cfg = config.Config()
    cfg.app.data_dir = str(tmp_path / "data")
    cfg.export.notes_dir = str(tmp_path / "notes")
    cfg.ensure_dirs()
    return cfg


def test_idle_wal_owner_prevents_migration_and_handshake(cfg, monkeypatch, capsys):
    monkeypatch.setattr(config, "load_config", lambda: cfg)
    monkeypatch.setattr(sys, "argv", ["litprism-sidecar"])
    with closing(sqlite3.connect(cfg.db_path)) as legacy:
        legacy.execute("PRAGMA journal_mode=WAL")
        legacy.execute("PRAGMA user_version=17")
        assert not legacy.in_transaction
        assert sidecar.main() == 23
        output = capsys.readouterr()
        assert output.out.strip() == "LITPRISM_DATABASE_BUSY"
        assert "旧版 Electron" in output.err
        assert legacy.execute("PRAGMA user_version").fetchone() == (17,)
        assert not legacy.execute("SELECT name FROM sqlite_master").fetchall()
        legacy.execute("CREATE TABLE still_writable (id INTEGER)")


def test_desktop_owns_file_across_transactions_and_allows_online_backup(cfg, tmp_path):
    with closing(KnowledgeBase(cfg, desktop_exclusive=True)) as owner:
        with owner.tx() as db:
            db.execute("CREATE TABLE marker (value TEXT)")
            db.execute("INSERT INTO marker VALUES ('kept')")
        with pytest.raises(ValueError), owner.tx() as db:
            db.execute("DELETE FROM marker")
            raise ValueError
        with closing(sqlite3.connect(cfg.db_path, timeout=0)) as second:
            with pytest.raises(sqlite3.OperationalError, match="locked"):
                second.execute("PRAGMA user_version")
            with pytest.raises(sqlite3.OperationalError, match="locked"):
                second.execute("INSERT INTO marker VALUES ('unexpected')")
        with closing(sqlite3.connect(":memory:")) as snapshot:
            owner._con.backup(snapshot)
            assert snapshot.execute("SELECT * FROM marker").fetchall() == [("kept",)]
        with closing(KnowledgeBase(cfg, tmp_path / "other.db", desktop_exclusive=True)):
            pass
    with closing(sqlite3.connect(cfg.db_path, timeout=0)) as reopened:
        assert reopened.execute("SELECT * FROM marker").fetchall() == [("kept",)]
        assert reopened.execute("PRAGMA integrity_check").fetchone() == ("ok",)


def test_corrupt_database_not_reported_as_busy(cfg):
    cfg.db_path.write_bytes(b"not a database" * 100)
    with pytest.raises(sqlite3.DatabaseError, match="not a database"):
        KnowledgeBase(cfg, desktop_exclusive=True)
    cfg.db_path.rename(cfg.db_path.with_suffix(".bad"))


def test_verification_audit_survives_exclusive_desktop_restart(cfg):
    title = "Offline verification audit"
    with closing(KnowledgeBase(cfg, desktop_exclusive=True)) as owner:
        whitelist = Whitelist(owner)
        verifier = PaperVerifier(cfg, whitelist)
        verifier._sources.clear()
        assert verifier.verify(title=title, log=True).level == "unchecked"
        whitelist.add(title=title, reason="Fixture checked", level_at_confirm="unchecked")
        assert verifier.verify(title=title, log=True).level == "manual_confirmed"
        verifier.verify(title=title, log=False)
    with closing(sqlite3.connect(cfg.db_path.as_uri() + "?mode=ro", uri=True)) as db:
        rows = db.execute("SELECT level, result FROM verify_log WHERE query=? ORDER BY rowid", (title,)).fetchall()
        assert [level for level, _ in rows] == ["unchecked", "manual_confirmed"]
        assert json.loads(rows[1][1])["original_level"] == "unchecked"
