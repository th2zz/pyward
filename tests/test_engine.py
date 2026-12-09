"""Integration tests for rule evaluation, witness paths, and output formatters."""

from __future__ import annotations

import json
from pathlib import Path

from pyward.diagnostics import format_json, format_sarif, format_text
from pyward.engine import evaluate_rules
from pyward.rules import validate_rule_dict
from pyward.store import FactStore


def _write_files(root: Path, files: dict[str, str]) -> None:
    for rel, content in files.items():
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")


def test_forbid_import_path_witness_and_lazy_toggle(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "app/__init__.py": "",
            "app/routers/__init__.py": "",
            "app/routers/orders.py": "def route_fn(): ...\n",
            "app/helpers/__init__.py": "",
            "app/helpers/links.py": "from app.routers.orders import route_fn\n",
            "app/controllers/__init__.py": "",
            "app/controllers/orders.py": "from app.helpers.links import route_fn\n",
            "app/controllers/lazy_ctrl.py": (
                "def handler():\n"
                "    from app.routers.orders import route_fn\n"
                "    return route_fn()\n"
            ),
        },
    )

    rule_default = validate_rule_dict(
        {
            "id": "no-ctrl-to-router",
            "message": "bad import path",
            "preset": "forbid_import_path",
            "from_modules": "app.controllers.**",
            "to_modules": "app.routers.**",
            "ignore_lazy": False,
        }
    )
    rule_ignore_lazy = validate_rule_dict(
        {
            "id": "no-ctrl-to-router",
            "message": "bad import path",
            "preset": "forbid_import_path",
            "from_modules": "app.controllers.**",
            "to_modules": "app.routers.**",
            "ignore_lazy": True,
        }
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        diags_all = evaluate_rules(store, tmp_path, [rule_default])
        assert len(diags_all) == 2

        transitive = next(
            d for d in diags_all if d.primary_location.file == "app/controllers/orders.py"
        )
        assert [h.from_module for h in transitive.witness_path] == [
            "app.controllers.orders",
            "app.helpers.links",
        ]
        assert [h.to_module for h in transitive.witness_path] == [
            "app.helpers.links",
            "app.routers.orders",
        ]
        assert transitive.witness_path[0].snippet == "from app.helpers.links import route_fn"

        diags_no_lazy = evaluate_rules(store, tmp_path, [rule_ignore_lazy])
        assert len(diags_no_lazy) == 1
        assert diags_no_lazy[0].primary_location.file == "app/controllers/orders.py"


def test_require_contract_inheritance_and_forbid_transitive_import(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "app/__init__.py": "",
            "app/base.py": "class DomainService: ...\n",
            "app/mid.py": "from sqlalchemy.orm import Session\n",
            "app/good_service.py": (
                "from app.base import DomainService\n"
                "class GoodService(DomainService):\n"
                "    def run(self):\n"
                "        return 1\n"
            ),
            "app/bad_service.py": (
                "from app.base import DomainService\n"
                "from app.mid import Session\n"
                "class MidService(DomainService):\n"
                "    pass\n"
                "class DeepBadService(MidService):\n"
                "    def run(self, s: Session):\n"
                "        return s\n"
            ),
        },
    )

    rule = validate_rule_dict(
        {
            "id": "domain-no-sqlalchemy",
            "message": "DomainService cannot import sqlalchemy.",
            "preset": "require_contract",
            "where": {
                "symbol_kind": "class",
                "inherits_from": "app.base:DomainService",
                "exclude_modules": "app.base",
            },
            "forbid": {"imports": "sqlalchemy.**"},
        }
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        diags = evaluate_rules(store, tmp_path, [rule])
        syms = {d.primary_location.symbol for d in diags}
        assert syms == {"app.bad_service:MidService", "app.bad_service:DeepBadService"}
        assert len(diags[0].witness_path) == 2


def test_dead_symbols_dynamic_escapes_confidence_downgrade(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "app/__init__.py": "",
            "app/static_mod.py": "def dead_certain():\n    return 1\n",
            "app/dyn_mod.py": (
                "def maybe_used():\n    return 2\n"
                "def dispatch(name: str):\n"
                "    return globals()[name]()\n"
            ),
            "app/main.py": (
                "from app.dyn_mod import dispatch\n"
                "def run():\n"
                "    return dispatch('maybe_used')\n"
            ),
        },
    )

    rule_min_med = validate_rule_dict(
        {
            "id": "dead-check",
            "severity": "warning",
            "message": "Dead symbol",
            "preset": "dead_symbols",
            "entrypoints": {"symbols": ["app.main:run"]},
            "min_confidence": "medium",
        }
    )
    rule_min_high = validate_rule_dict(
        {
            "id": "dead-check",
            "severity": "warning",
            "message": "Dead symbol",
            "preset": "dead_symbols",
            "entrypoints": {"symbols": ["app.main:run"]},
            "min_confidence": "high",
        }
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        diags_med = evaluate_rules(store, tmp_path, [rule_min_med])
        by_sym = {d.primary_location.symbol: d for d in diags_med}
        assert by_sym["app.static_mod:dead_certain"].confidence == "high"
        assert by_sym["app.dyn_mod:maybe_used"].confidence == "medium"
        assert len(by_sym["app.dyn_mod:maybe_used"].uncertainty) == 1

        diags_high = evaluate_rules(store, tmp_path, [rule_min_high])
        assert [d.primary_location.symbol for d in diags_high] == ["app.static_mod:dead_certain"]


def test_diagnostic_formatters_text_json_sarif(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "app/__init__.py": "",
            "app/a.py": "from app.b import x\n",
            "app/b.py": "x = 1\n",
        },
    )
    rule = validate_rule_dict(
        {
            "id": "no-a-to-b",
            "severity": "error",
            "message": "a must not import b",
            "preset": "forbid_import_path",
            "from_modules": "app.a",
            "to_modules": "app.b",
            "suggest": "remove import",
        }
    )
    with FactStore(":memory:") as store:
        store.index(tmp_path)
        diags = evaluate_rules(store, tmp_path, [rule])

    text_out = format_text(diags)
    assert "error[no-a-to-b]" in text_out
    assert "witness path:" in text_out
    assert "help: remove import" in text_out

    json_payload = json.loads(format_json(diags, diff_base="origin/main"))
    assert json_payload["schema_version"] == "1.0"
    assert json_payload["diff_base"] == "origin/main"
    assert len(json_payload["diagnostics"]) == 1

    sarif_payload = json.loads(format_sarif(diags))
    assert sarif_payload["version"] == "2.1.0"
    assert sarif_payload["runs"][0]["results"][0]["ruleId"] == "no-a-to-b"


def test_restrict_import_direct_vs_transitive_with_allow_symbols(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "src/__init__.py": "",
            "src/datasource/__init__.py": "",
            "src/datasource/http.py": "import httpx\ndef fetch():\n    return httpx.get('x')\n",
            "src/helpers/__init__.py": "",
            "src/helpers/raw.py": "import httpx\ndef fetch_raw():\n    return httpx.get('x')\n",
            "src/routers/__init__.py": "",
            "src/routers/via_ds.py": (
                "from httpx import HTTPStatusError\n"
                "from src.datasource.http import fetch\n"
            ),
            "src/routers/via_helper.py": "from src.helpers.raw import fetch_raw\n",
        },
    )

    direct_rule = validate_rule_dict(
        {
            "id": "restrict-httpx-direct",
            "kind": "restrict_import",
            "targets": ["httpx.**"],
            "allow_in": ["src.datasource.**"],
            "allow_symbols": ["httpx:*Error"],
            "mode": "direct",
            "message": "Use src.datasource for httpx.",
        }
    )
    transitive_rule = validate_rule_dict(
        {
            "id": "restrict-httpx-transitive",
            "kind": "restrict_import",
            "targets": ["httpx.**"],
            "allow_in": ["src.datasource.**"],
            "allow_symbols": ["httpx:*Error"],
            "mode": "transitive",
            "message": "No transitive httpx outside datasource.",
        }
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        direct_diags = evaluate_rules(store, tmp_path, [direct_rule])
        assert [d.primary_location.file for d in direct_diags] == ["src/helpers/raw.py"]

        trans_diags = evaluate_rules(store, tmp_path, [transitive_rule])
        assert {d.primary_location.symbol for d in trans_diags} == {
            "src.helpers.raw",
            "src.routers.via_helper",
        }
        via_helper_diag = next(
            d for d in trans_diags if d.primary_location.symbol == "src.routers.via_helper"
        )
        assert [h.to_module for h in via_helper_diag.witness_path] == [
            "src.helpers.raw",
            "httpx",
        ]


def test_forbid_usage_catches_subscript_alias_and_dedups_inherits(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "src/__init__.py": "",
            "src/config/__init__.py": "",
            "src/config/settings.py": (
                "import os\n"
                "from pydantic_settings import BaseSettings\n"
                "class AppCfg(BaseSettings):\n"
                "    key: str = os.getenv('KEY', '')\n"
            ),
            "src/app_mod.py": (
                "import os\n"
                "from os import environ as env, getenv as g\n"
                "from pydantic_settings import BaseSettings\n"
                "def bad1():\n"
                "    return os.environ['A']\n"
                "def bad2():\n"
                "    return os.environ.get('B')\n"
                "def bad3():\n"
                "    return env['C']\n"
                "def bad4():\n"
                "    return g('D')\n"
                "class LocalCfg(BaseSettings):\n"
                "    pass\n"
            ),
        },
    )

    rule = validate_rule_dict(
        {
            "id": "centralize-settings",
            "kind": "forbid_usage",
            "targets": [
                "os:getenv",
                "os:environ",
                "os:environ.*",
                "pydantic_settings:BaseSettings",
            ],
            "allow_in": ["src.config.**"],
            "message": "Use centralized settings.",
        }
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        diags = evaluate_rules(store, tmp_path, [rule])
        assert all(d.primary_location.file == "src/app_mod.py" for d in diags)
        lines = [d.primary_location.line for d in diags]
        assert lines == [5, 7, 9, 11, 12]
        assert diags[-1].witness_path[0].kind == "inherits"
