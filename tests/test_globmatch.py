"""Tests for dotted module and canonical symbol glob matching."""

from __future__ import annotations

from pyward.globmatch import match_module, match_symbol


def test_match_module_double_star() -> None:
    assert match_module("app.controllers", "app.controllers.**")
    assert match_module("app.controllers.orders", "app.controllers.**")
    assert match_module("app.controllers.v2.orders", "app.controllers.**")
    assert not match_module("app.controllers_v2", "app.controllers.**")
    assert match_module("app.v1.orders", "app.**.orders")
    assert match_module("app.orders", "app.**.orders")
    assert not match_module("app.orders.items", "app.**.orders")


def test_match_module_single_star() -> None:
    assert match_module("app.controllers.orders", "app.controllers.*")
    assert not match_module("app.controllers.v2.orders", "app.controllers.*")
    assert match_module("pyward.cli", "pyward.cli")


def test_match_symbol_patterns() -> None:
    assert match_symbol("app.legacy_billing:charge", "app.legacy_billing:charge")
    assert match_symbol("app.legacy_billing:charge", "app.legacy_billing:*")
    assert match_symbol("app.v2.auth:CurrentUser", "app.**.auth:CurrentUser")
    assert not match_symbol("app.legacy_billing", "app.legacy_billing:charge")
    assert match_symbol("sqlalchemy.orm:Session", "sqlalchemy.**")
    assert match_symbol("db.execute", "*.execute")
    assert match_symbol("app.auth:CurrentUser", "CurrentUser")
