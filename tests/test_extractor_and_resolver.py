"""Tests for Pass 1 extraction, Pass 2 cross-file linking, and SQLite store."""

from __future__ import annotations

from pathlib import Path

from pyward.engine import evaluate_rule
from pyward.rules import RuleSpec
from pyward.store import FactStore


def _write_files(root: Path, files: dict[str, str]) -> None:
    for rel, content in files.items():
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")


def test_all_tables_and_relative_type_checking_lazy_imports(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "app/__init__.py": (
                "from .services import Service as Service\n"
                "__all__ = ['Service']\n"
            ),
            "app/services/__init__.py": (
                "from .orders import OrderService\n"
                "__all__ = ['OrderService']\n"
            ),
            "app/services/orders.py": (
                "from typing import TYPE_CHECKING\n"
                "if TYPE_CHECKING:\n"
                "    from ..models import Order\n"
                "class BaseService:\n"
                "    def ping(self) -> str:\n"
                "        return 'pong'\n"
                "class OrderService(BaseService):\n"
                "    def run(self) -> str:\n"
                "        from ..helpers import format_ok\n"
                "        return format_ok(self.ping())\n"
            ),
            "app/models.py": "class Order:\n    pass\n",
            "app/helpers.py": "def format_ok(val: str) -> str:\n    return val.upper()\n",
            "app/services/alias_pkg.py": "from . import orders\nService = orders.OrderService\n",
        },
    )
    # Fix app/__init__.py to reference existing symbol
    _write_files(
        tmp_path,
        {
            "app/__init__.py": (
                "from .services import OrderService\n"
                "__all__ = ['OrderService']\n"
            ),
        },
    )

    with FactStore(":memory:") as store:
        stats = store.index(tmp_path)
        assert stats.parse_errors == []
        assert stats.table_counts["modules"] == 6
        assert stats.table_counts["symbols"] > 0
        assert stats.table_counts["reexports"] >= 2
        assert stats.table_counts["inherits"] == 1

        # Verify TYPE_CHECKING relative import from app.services.orders -> app.models
        _, tc_rows = store.query(
            """
            SELECT to_module_id, target_symbol_id, is_type_checking, is_lazy, is_internal
            FROM imports
            WHERE from_module_id = 'app.services.orders' AND imported_name = 'Order';
            """
        )
        assert tc_rows == [("app.models", "app.models:Order", 1, 0, 1)]

        # Verify function-local import sets is_lazy=1 and in_symbol_id
        _, lazy_rows = store.query(
            """
            SELECT to_module_id, target_symbol_id, is_lazy, in_symbol_id
            FROM imports
            WHERE from_module_id = 'app.services.orders' AND imported_name = 'format_ok';
            """
        )
        assert lazy_rows == [
            ("app.helpers", "app.helpers:format_ok", 1, "app.services.orders:OrderService.run")
        ]

        # Verify self.ping() resolves to inherited BaseService.ping
        _, call_rows = store.query(
            """
            SELECT to_symbol_id, resolution_status
            FROM refs
            WHERE from_symbol_id = 'app.services.orders:OrderService.run'
              AND raw_expr = 'self.ping';
            """
        )
        assert call_rows == [("app.services.orders:BaseService.ping", "resolved")]


def test_example1_transitive_import_boundary_cte(tmp_path: Path) -> None:
    """Verify Example 1 from docs/design-facts-and-rules.md runs via recursive CTE."""
    _write_files(
        tmp_path,
        {
            "app/__init__.py": "",
            "app/routers/__init__.py": "",
            "app/routers/orders.py": "def router_helper(): ...\n",
            "app/helpers/__init__.py": "",
            "app/helpers/links.py": "from app.routers.orders import router_helper\n",
            "app/controllers/__init__.py": "",
            "app/controllers/orders.py": "from app.helpers.links import router_helper\n",
            "app/controllers/tc_only.py": (
                "from typing import TYPE_CHECKING\n"
                "if TYPE_CHECKING:\n"
                "    from app.routers.orders import router_helper\n"
            ),
        },
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        _, rows = store.query(
            """
            WITH RECURSIVE paths(start_mod, cur_mod, path, depth) AS (
                SELECT
                    from_module_id,
                    to_module_id,
                    from_module_id || ' -> ' || to_module_id,
                    1
                FROM imports
                WHERE is_internal = 1
                  AND is_type_checking = 0
                  AND from_module_id LIKE 'app.controllers.%'
                UNION ALL
                SELECT
                    p.start_mod,
                    i.to_module_id,
                    p.path || ' -> ' || i.to_module_id,
                    p.depth + 1
                FROM paths p
                JOIN imports i ON i.from_module_id = p.cur_mod
                WHERE i.is_internal = 1
                  AND i.is_type_checking = 0
                  AND p.depth < 10
                  AND instr(p.path, i.to_module_id) = 0
            )
            SELECT start_mod, cur_mod, path
            FROM paths
            WHERE cur_mod LIKE 'app.routers.%';
            """
        )
        assert rows == [
            (
                "app.controllers.orders",
                "app.routers.orders",
                "app.controllers.orders -> app.helpers.links -> app.routers.orders",
            )
        ]


def test_example2_fastapi_auth_sql_query(tmp_path: Path) -> None:
    """Verify Example 2 SQL invariant from docs/design-facts-and-rules.md."""
    _write_files(
        tmp_path,
        {
            "app/__init__.py": "",
            "app/auth.py": (
                "class CurrentUser:\n    pass\n"
                "def require_permission(perm: str) -> None:\n    pass\n"
            ),
            "app/routers/__init__.py": "",
            "app/routers/orders.py": (
                "from app.auth import CurrentUser, require_permission as check_perm\n"
                "@router.post('/ok-param')\n"
                "def create_ok(user: 'CurrentUser'):\n"
                "    return {'ok': True}\n\n"
                "@router.delete('/ok-call/{id}')\n"
                "def delete_ok(id: int):\n"
                "    check_perm('orders:delete')\n\n"
                "@router.post('/bad')\n"
                "def create_bad():\n"
                "    return {'ok': False}\n"
            ),
        },
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        _, rows = store.query(
            """
            SELECT s.id, m.file_path, s.line, s.col
            FROM symbols s
            JOIN modules m ON m.id = s.module_id
            JOIN decorators d ON d.target_symbol_id = s.id
            WHERE d.root_name IN ('router', 'app')
              AND d.attr_name IN ('post', 'put', 'delete', 'patch')
              AND NOT EXISTS (
                  SELECT 1 FROM parameters p
                  WHERE p.symbol_id = s.id
                    AND (
                        p.annotation_symbol_id = 'app.auth:CurrentUser'
                        OR p.annotation_expr LIKE '%CurrentUser%'
                    )
              )
              AND NOT EXISTS (
                  SELECT 1 FROM refs r
                  WHERE r.from_symbol_id = s.id
                    AND r.ref_kind = 'call'
                    AND r.to_symbol_id = 'app.auth:require_permission'
              );
            """
        )
        assert len(rows) == 1
        assert rows[0][0] == "app.routers.orders:create_bad"
        assert rows[0][1] == "app/routers/orders.py"


def test_example3_reexport_and_alias_call_resolution(tmp_path: Path) -> None:
    """Verify Example 3: multi-hop __init__.py re-export + alias resolves to canonical symbol."""
    _write_files(
        tmp_path,
        {
            "app/__init__.py": "",
            "app/legacy_billing.py": "def charge(amount: int) -> int:\n    return amount\n",
            "app/services/__init__.py": (
                "from app.legacy_billing import charge as legacy_charge\n"
            ),
            "app/checkout/__init__.py": "",
            "app/checkout/flow.py": (
                "from app.services import legacy_charge as do_bill\n"
                "def run():\n"
                "    do_bill(100)\n"
            ),
        },
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        _, rows = store.query(
            """
            SELECT from_symbol_id, to_symbol_id, resolution_status, line
            FROM refs
            WHERE from_module_id = 'app.checkout.flow' AND ref_kind = 'call';
            """
        )
        assert rows == [("app.checkout.flow:run", "app.legacy_billing:charge", "resolved", 3)]


def test_cyclic_reexports_and_overload_dedup(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "pkg/__init__.py": "",
            "pkg/a.py": "from pkg.b import ghost\n__all__ = ['ghost']\n",
            "pkg/b.py": "from pkg.a import ghost\n__all__ = ['ghost']\n",
            "pkg/over.py": (
                "from typing import overload\n"
                "@overload\n"
                "def parse(x: int) -> int: ...\n"
                "def parse(x):\n"
                "    return x\n"
            ),
        },
    )

    with FactStore(":memory:") as store:
        stats = store.index(tmp_path)
        assert stats.parse_errors == []
        _, over_rows = store.query(
            "SELECT id, line FROM symbols "
            "WHERE module_id = 'pkg.over' AND name = 'parse' ORDER BY line;"
        )
        assert over_rows == [("pkg.over:parse#2", 3), ("pkg.over:parse", 4)]


def test_dynamic_escapes_detected(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "dyn.py": (
                "import importlib\n"
                "from other import *\n"
                "__all__ = [x for x in ['a']]\n"
                "def load(obj):\n"
                "    mod = importlib.import_module('plugins.billing')\n"
                "    fn = getattr(obj, 'run')\n"
                "    ns = globals()\n"
                "    eval('1 + 1')\n"
                "    return mod, fn, ns\n"
            ),
        },
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        _, rows = store.query(
            "SELECT kind, target_hint FROM dynamic_escapes ORDER BY line, col;"
        )
        assert rows == [
            ("wildcard_import", "other"),
            ("dynamic_all", "__all__"),
            ("importlib", "plugins.billing"),
            ("getattr", "run"),
            ("globals_locals", None),
            ("exec_eval", None),
        ]


def test_incremental_cache_relinks_and_prunes_deleted_files(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "pkg/__init__.py": "",
            "pkg/a.py": "from pkg.b import target\ndef call():\n    return target()\n",
            "pkg/b.py": "def target():\n    return 1\n",
            "pkg/unused.py": "def tmp():\n    pass\n",
        },
    )
    db_file = tmp_path / ".pyward" / "cache.sqlite"

    # 1. Cold run
    with FactStore(db_file) as store:
        s1 = store.index(tmp_path)
        assert s1.total_files == 4
        assert s1.cache_hits == 0
        assert s1.cache_misses == 4

    # 2. Warm run -> 100% cache hits
    with FactStore(db_file) as store:
        s2 = store.index(tmp_path)
        assert s2.cache_hits == 4
        assert s2.cache_misses == 0
        assert s2.deleted_files == 0

    # 3. Modify pkg/b.py (rename `target` -> `other`) without touching pkg/a.py
    _write_files(tmp_path, {"pkg/b.py": "def other():\n    return 2\n"})
    with FactStore(db_file) as store:
        s3 = store.index(tmp_path)
        assert s3.cache_hits == 3
        assert s3.cache_misses == 1
        _, rows = store.query(
            "SELECT to_symbol_id, resolution_status FROM refs WHERE from_symbol_id = 'pkg.a:call';"
        )
        assert rows == [(None, "unresolved")]

    # 4. Delete pkg/unused.py
    (tmp_path / "pkg" / "unused.py").unlink()
    with FactStore(db_file) as store:
        s4 = store.index(tmp_path)
        assert s4.total_files == 3
        assert s4.deleted_files == 1
        assert s4.table_counts["modules"] == 3


def test_syntax_error_file_reported_without_crashing(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "good.py": "def ok():\n    return 1\n",
            "broken.py": "def bad(:\n    pass\n",
        },
    )

    with FactStore(":memory:") as store:
        stats = store.index(tmp_path)
        assert len(stats.parse_errors) == 1
        assert "broken.py" in stats.parse_errors[0]
        assert stats.table_counts["modules"] == 1


def test_dogfood_pyward_repository() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    with FactStore(":memory:") as store:
        stats = store.index(repo_root)
        assert stats.parse_errors == []
        _, cli_rows = store.query(
            "SELECT id, kind FROM symbols WHERE id = 'pyward.cli:main';"
        )
        assert cli_rows == [("pyward.cli:main", "function")]
        _, test_rows = store.query(
            "SELECT to_symbol_id FROM refs "
            "WHERE from_module_id = 'tests.test_cli' AND to_symbol_id = 'pyward.cli:main';"
        )
        assert len(test_rows) >= 1


def test_nested_conditional_symbols_with_same_name_do_not_collide(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "example.py": (
                "def a(flag):\n"
                "    if flag:\n"
                "        def helper():\n"
                "            pass\n\n"
                "def b(flag):\n"
                "    if flag:\n"
                "        def helper():\n"
                "            pass\n\n"
                "def c(flag):\n"
                "    if flag:\n"
                "        def helper():\n"
                "            return 1\n"
                "    else:\n"
                "        def helper():\n"
                "            return 2\n\n"
                "def d():\n"
                "    try:\n"
                "        with ctx():\n"
                "            class Inner:\n"
                "                def run(self):\n"
                "                    pass\n"
                "    except Exception:\n"
                "        class Inner:\n"
                "            def run(self):\n"
                "                pass\n\n"
                "def e(val):\n"
                "    match val:\n"
                "        case 1:\n"
                "            def matched():\n"
                "                return 1\n"
                "        case _:\n"
                "            def matched():\n"
                "                return 0\n"
            ),
        },
    )

    with FactStore(":memory:") as store:
        stats = store.index(tmp_path)
        assert stats.parse_errors == []
        _, rows = store.query("SELECT id FROM symbols ORDER BY id;")
        ids = {r[0] for r in rows}
        assert {
            "example:a.helper",
            "example:b.helper",
            "example:c.helper",
            "example:c.helper#2",
            "example:d.Inner",
            "example:d.Inner.run",
            "example:d.Inner#2",
            "example:d.Inner#2.run",
            "example:e.matched",
            "example:e.matched#2",
        }.issubset(ids)


def test_from_package_import_submodule_exposes_module_edge(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "example/__init__.py": "",
            "example/core/__init__.py": "",
            "example/shared/__init__.py": "",
            "example/web/__init__.py": "",
            "example/web/endpoint.py": "def handle():\n    return 200\n",
            "example/shared/helper.py": "import example.web.endpoint\n",
            "example/core/job.py": "from example.shared import helper\n",
            "example/core/job_alias.py": "from example.shared import helper as h\n",
            "example/core/job_rel.py": "from ..shared import helper\n",
            "ns_pkg/leaf.py": "def fn():\n    return 1\n",
            "ns_caller.py": "from ns_pkg import leaf\n",
        },
    )

    with FactStore(":memory:") as store:
        stats = store.index(tmp_path)
        assert stats.parse_errors == []

        _, imp_rows = store.query(
            """
            SELECT from_module_id, to_module_id, imported_name, target_symbol_id, is_internal
            FROM imports
            WHERE from_module_id IN (
                'example.core.job', 'example.core.job_alias', 'example.core.job_rel', 'ns_caller'
            )
            ORDER BY from_module_id;
            """
        )
        assert imp_rows == [
            ("example.core.job", "example.shared.helper", None, "example.shared.helper", 1),
            ("example.core.job_alias", "example.shared.helper", None, "example.shared.helper", 1),
            ("example.core.job_rel", "example.shared.helper", None, "example.shared.helper", 1),
            ("ns_caller", "ns_pkg.leaf", None, "ns_pkg.leaf", 1),
        ]

        forbid_rule = RuleSpec(
            id="core-web-boundary",
            preset="forbid_import_path",
            severity="error",
            message="Keep web dependencies out of core.",
            config={
                "from_modules": ["example.core.**"],
                "to_modules": ["example.web.**"],
                "ignore_type_checking": True,
                "ignore_lazy": False,
            },
        )
        forbid_diags = evaluate_rule(store, tmp_path, forbid_rule)
        assert [d.primary_location.symbol for d in forbid_diags] == [
            "example.core.job",
            "example.core.job_alias",
            "example.core.job_rel",
        ]
        assert [h.to_module for h in forbid_diags[0].witness_path] == [
            "example.shared.helper",
            "example.web.endpoint",
        ]

        restrict_rule = RuleSpec(
            id="restrict-web",
            preset="restrict_import",
            severity="error",
            message="Only shared may import web.",
            config={
                "targets": ["example.web.**"],
                "allow_in": ["example.web.**"],
                "allow_symbols": [],
                "mode": "transitive",
                "ignore_type_checking": True,
                "ignore_lazy": False,
            },
        )
        restrict_diags = evaluate_rule(store, tmp_path, restrict_rule)
        by_sym = {d.primary_location.symbol: d for d in restrict_diags}
        assert "example.core.job" in by_sym
        assert [h.to_module for h in by_sym["example.core.job"].witness_path] == [
            "example.shared.helper",
            "example.web.endpoint",
        ]


def test_from_package_import_direct_init_symbol_keeps_symbol_precedence(tmp_path: Path) -> None:
    _write_files(
        tmp_path,
        {
            "pkg/__init__.py": "def helper():\n    return 'top'\n",
            "pkg/helper.py": "VALUE = 1\n",
            "caller.py": "from pkg import helper\n",
        },
    )

    with FactStore(":memory:") as store:
        store.index(tmp_path)
        _, rows = store.query(
            """
            SELECT to_module_id, imported_name, target_symbol_id
            FROM imports
            WHERE from_module_id = 'caller';
            """
        )
        assert rows == [("pkg", "helper", "pkg:helper")]
