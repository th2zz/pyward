"""Tests for framework entry-point packs and Schema v1 -> v2 auto-migration."""

from __future__ import annotations

import sqlite3
from pathlib import Path

from pyward.engine import evaluate_rules
from pyward.entrypoints import populate_entrypoints
from pyward.rules import validate_rule_dict
from pyward.schema import SCHEMA_VERSION
from pyward.store import FactStore


def _write_files(root: Path, files: dict[str, str]) -> None:
    for rel, content in files.items():
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")


def test_all_five_entrypoint_packs_and_dead_symbols(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "pyproject.toml": (
                '[project]\nname = "demo"\nversion = "0.1.0"\n'
                "[project.scripts]\n"
                'demo-cli = "app.cli:entry"\n'
                '[project.entry-points."demo.plugins"]\n'
                'p1 = "app.plugins:plugin_fn"\n'
            ),
            "app/__init__.py": "",
            "app/cli.py": "def entry():\n    return 1\n",
            "app/plugins.py": "def plugin_fn():\n    return 2\n",
            "app/main_runner.py": (
                "def main_helper():\n    return 3\n"
                "if __name__ == '__main__':\n"
                "    main_helper()\n"
            ),
            "app/schemas.py": (
                "from pydantic import BaseModel, field_validator\n"
                "class BaseSchema(BaseModel):\n    pass\n"
                "class OrderSchema(BaseSchema):\n"
                "    amount: int\n"
                "    @field_validator('amount')\n"
                "    def check_amount(cls, v):\n"
                "        return v\n"
            ),
            "app/web.py": (
                "from fastapi import FastAPI, Depends\n"
                "def lifespan(app):\n    yield\n"
                "def get_db():\n    return 'db'\n"
                "app = FastAPI(lifespan=lifespan)\n"
                "@app.get('/items')\n"
                "def list_items(db = Depends(get_db)):\n"
                "    return db\n"
            ),
            "app/orphans.py": "def genuinely_dead():\n    return 99\n",
            "tests/__init__.py": "",
            "tests/conftest.py": "def pytest_configure(config):\n    return config\n",
            "tests/test_app.py": (
                "import pytest\n"
                "@pytest.fixture\n"
                "def sample_fix():\n    return 1\n"
                "def test_ok(sample_fix):\n    assert sample_fix == 1\n"
                "class TestSuite:\n"
                "    def test_method(self):\n        assert True\n"
            ),
        },
    )

    rule = validate_rule_dict(
        {
            "id": "dead-check",
            "severity": "warning",
            "kind": "dead_symbols",
            "message": "Dead symbol",
            "entrypoint_packs": [
                "fastapi",
                "pytest",
                "pydantic",
                "cli-main",
                "pyproject-scripts",
            ],
        }
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        count = populate_entrypoints(store, tmp_path)
        assert count >= 10
        _, ep_rows = store.query("SELECT symbol_id, pack FROM entrypoints;")
        ep_map = {(str(s), str(p)) for s, p in ep_rows}

        assert ("app.cli:entry", "pyproject-scripts") in ep_map
        assert ("app.plugins:plugin_fn", "pyproject-scripts") in ep_map
        assert ("app.main_runner", "cli-main") in ep_map
        assert ("app.schemas:OrderSchema", "pydantic") in ep_map
        assert ("app.schemas:OrderSchema.check_amount", "pydantic") in ep_map
        assert ("app.web:list_items", "fastapi") in ep_map
        assert ("app.web:get_db", "fastapi") in ep_map
        assert ("app.web:lifespan", "fastapi") in ep_map
        assert ("tests.conftest:pytest_configure", "pytest") in ep_map
        assert ("tests.test_app:sample_fix", "pytest") in ep_map
        assert ("tests.test_app:test_ok", "pytest") in ep_map
        assert ("tests.test_app:TestSuite.test_method", "pytest") in ep_map

        diags = evaluate_rules(store, tmp_path, [rule])
        dead_syms = {d.primary_location.symbol for d in diags}
        assert dead_syms == {"app.orphans:genuinely_dead"}


def test_schema_v1_migrates_cleanly_to_v2(tmp_path: Path) -> None:
    db_path = tmp_path / ".pyward" / "cache.sqlite"
    db_path.parent.mkdir(parents=True)
    conn = sqlite3.connect(db_path)
    conn.execute("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
    conn.execute("INSERT INTO meta(key, value) VALUES ('schema_version', '1');")
    conn.execute("CREATE TABLE modules (id TEXT PRIMARY KEY);")
    conn.commit()
    conn.close()

    (tmp_path / "mod.py").write_text("def hello():\n    return 1\n", encoding="utf-8")
    with FactStore(db_path) as store:
        stats = store.index(tmp_path)
        assert stats.table_counts["modules"] == 1
        _, ver_rows = store.query("SELECT value FROM meta WHERE key = 'schema_version';")
        assert ver_rows == [(str(SCHEMA_VERSION),)]
        _, cols = store.query("PRAGMA table_info(call_sites);")
        assert len(cols) > 0
