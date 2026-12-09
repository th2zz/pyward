"""Rule schema validation, YAML loading, and capability metadata."""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import yaml

VALID_SEVERITIES: frozenset[str] = frozenset({"error", "warning", "info"})
VALID_CONFIDENCES: frozenset[str] = frozenset({"high", "medium", "low"})
VALID_USAGE_KINDS: tuple[str, ...] = ("call", "attribute", "load", "inherits")
VALID_RESTRICT_MODES: frozenset[str] = frozenset({"direct", "transitive"})
VALID_ARG_KINDS: frozenset[str] = frozenset(
    {"fstring", "str_concat", "str_format", "literal", "starred"}
)

PRESET_CAPABILITIES: dict[str, dict[str, Any]] = {
    "forbid_import_path": {
        "summary": "Forbid direct or transitive module import paths and report witness hops.",
        "required": ["from (or from_modules)", "to (or to_modules)"],
        "optional": ["ignore_type_checking", "ignore_lazy", "suggest"],
    },
    "restrict_import": {
        "summary": (
            "Restrict imports of internal or third-party libraries to allowed modules, "
            "with optional symbol exemptions."
        ),
        "required": ["targets", "allow_in"],
        "optional": [
            "allow_symbols",
            "mode (direct | transitive)",
            "ignore_type_checking",
            "ignore_lazy",
            "suggest",
        ],
    },
    "forbid_usage": {
        "summary": (
            "Forbid calls, attributes, loads, and class inheritance of resolved symbols "
            "(generalizes `forbid_call` across aliases and __init__.py re-exports)."
        ),
        "required": ["targets (or target_symbols)"],
        "optional": [
            "allow_in (or allow_in_modules)",
            "forbid_in (or forbid_in_modules)",
            "kinds (call, attribute, load, inherits)",
            "suggest",
        ],
    },
    "call_contract": {
        "summary": (
            "Enforce argument, keyword, async, and loop constraints at resolved call sites."
        ),
        "required": ["targets", "at least one call constraint"],
        "optional": [
            "allow_in",
            "forbid_in",
            "require_kwargs",
            "forbid_kwargs",
            "require_kwarg_values",
            "forbid_kwarg_values",
            "min_args",
            "max_args",
            "forbid_arg_kinds",
            "forbid_arg_regex",
            "forbid_in_async",
            "forbid_in_loop",
            "suggest",
        ],
    },
    "require_contract": {
        "summary": "Enforce semantic contracts on symbols selected by `where`.",
        "required": ["where", "one of: require_any | require_all | forbid"],
        "optional": ["ignore_type_checking", "suggest"],
        "where_keys": [
            "in_modules",
            "exclude_modules",
            "symbol_kind",
            "decorated_with",
            "inherits_from",
            "name_matches",
        ],
        "clause_keys": [
            "calls",
            "imports",
            "has_parameter_annotation",
            "has_parameter_default_call",
            "has_decorator",
            "has_decorator_kwarg",
            "decorator_kwarg_values",
            "require_typed_params",
            "require_return_annotation",
            "max_lines",
        ],
    },
    "dead_symbols": {
        "summary": "Find symbols unreachable from entry points with dynamic-escape confidence.",
        "required": [],
        "optional": [
            "entrypoints",
            "entrypoint_packs",
            "include_kinds",
            "ignore_dunder",
            "ignore_public_all_exports",
            "downgrade_on_dynamic_escapes",
            "min_confidence",
            "suggest",
        ],
    },
}

CAPABILITY_BOUNDARIES: dict[str, list[str]] = {
    "can_check": [
        "Transitive module import paths (with TYPE_CHECKING and lazy-import filtering)",
        "Library encapsulation boundaries (direct or transitive, with allow_symbols)",
        "Resolved symbol usage across aliases, re-exports, & inheritance (call/attribute/load)",
        "Call-site argument contracts (kwargs, literal values, f-string/concat SQL, async/loops)",
        "Decorator, parameter-type, return-type, line-budget, & inheritance contracts",
        "Entry-point reachability & dead symbols with dynamic_escapes confidence",
        (
            "Anti-cheating suppression control "
            "(inline ignore disabled unless allow_inline_ignore=true)"
        ),
        "Custom multi-table joins over the fact tables via read-only Tier 2 SQL (query:)",
    ],
    "cannot_check": [
        "Runtime-computed values or dynamic strings (e.g., eval(user_input))",
        "Path-sensitive control flow & interprocedural taint tracking (use Semgrep / CodeQL)",
        "Full unannotated local variable type inference (use ty / pyright)",
        "Single-file style, formatting, and unused local vars (use Ruff)",
        "Purely syntactic AST pattern rewrites (use ast-grep)",
    ],
}

_TOP_LEVEL_META_KEYS = {
    "id",
    "severity",
    "message",
    "description",
    "kind",
    "preset",
    "config",
    "query",
    "suggest",
    "allow_inline_ignore",
    "require_ignore_reason",
    "tests",
}

_PRESET_ALLOWED_KEYS: dict[str, set[str]] = {
    "forbid_import_path": {
        "from",
        "from_modules",
        "to",
        "to_modules",
        "ignore_type_checking",
        "ignore_lazy",
        "suggest",
    },
    "restrict_import": {
        "targets",
        "allow_in",
        "allow_symbols",
        "mode",
        "ignore_type_checking",
        "ignore_lazy",
        "suggest",
    },
    "forbid_usage": {
        "targets",
        "target_symbols",
        "allow_in",
        "allow_in_modules",
        "forbid_in",
        "forbid_in_modules",
        "kinds",
        "suggest",
    },
    "forbid_call": {
        "targets",
        "target_symbols",
        "allow_in",
        "allow_in_modules",
        "forbid_in",
        "forbid_in_modules",
        "suggest",
    },
    "call_contract": {
        "targets",
        "target_symbols",
        "allow_in",
        "allow_in_modules",
        "forbid_in",
        "forbid_in_modules",
        "require_kwargs",
        "forbid_kwargs",
        "require_kwarg_values",
        "forbid_kwarg_values",
        "min_args",
        "max_args",
        "forbid_arg_kinds",
        "forbid_arg_regex",
        "forbid_in_async",
        "forbid_in_loop",
        "suggest",
    },
    "require_contract": {
        "where",
        "require_any",
        "require_all",
        "forbid",
        "ignore_type_checking",
        "suggest",
    },
    "dead_symbols": {
        "entrypoints",
        "entrypoint_packs",
        "include_kinds",
        "ignore_dunder",
        "ignore_public_all_exports",
        "downgrade_on_dynamic_escapes",
        "min_confidence",
        "suggest",
    },
}

_CONTRACT_WHERE_KEYS = {
    "in_modules",
    "exclude_modules",
    "symbol_kind",
    "decorated_with",
    "inherits_from",
    "name_matches",
}
_CONTRACT_CLAUSE_KEYS = {
    "calls",
    "imports",
    "has_parameter_annotation",
    "has_parameter_default_call",
    "has_decorator",
    "has_decorator_kwarg",
    "decorator_kwarg_values",
    "require_typed_params",
    "require_return_annotation",
    "max_lines",
}
_DEAD_ENTRYPOINT_KEYS = {"modules", "symbols", "decorators"}


class RuleValidationError(ValueError):
    """Raised when a YAML rule file fails schema validation."""


@dataclass(slots=True)
class RuleTestExpect:
    rule: str | None = None
    file: str | None = None
    symbol: str | None = None
    line: int | None = None
    confidence: str | None = None
    witness_modules: list[str] | None = None


@dataclass(slots=True)
class RuleTestCase:
    name: str
    files: dict[str, str]
    expect: list[RuleTestExpect] = field(default_factory=list)


@dataclass(slots=True)
class RuleTests:
    pass_cases: list[RuleTestCase] = field(default_factory=list)
    fail_cases: list[RuleTestCase] = field(default_factory=list)


@dataclass(slots=True)
class RuleSpec:
    id: str
    severity: str
    message: str
    preset: str | None = None
    config: dict[str, Any] = field(default_factory=dict)
    query: str | None = None
    suggest: str | None = None
    description: str | None = None
    allow_inline_ignore: bool = False
    require_ignore_reason: bool = True
    tests: RuleTests = field(default_factory=RuleTests)
    source_path: str | None = None


def _as_str_list(value: Any, field_name: str, rule_id: str) -> list[str]:
    if isinstance(value, str):
        return [value]
    if isinstance(value, list) and all(isinstance(v, str) for v in value):
        return list(value)
    raise RuleValidationError(
        f"Rule '{rule_id}': field '{field_name}' must be a string or list of strings."
    )


def _as_bool(value: Any, field_name: str, rule_id: str) -> bool:
    if isinstance(value, bool):
        return value
    raise RuleValidationError(f"Rule '{rule_id}': field '{field_name}' must be a boolean.")


def _as_non_neg_int(value: Any, field_name: str, rule_id: str, min_val: int = 0) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < min_val:
        raise RuleValidationError(
            f"Rule '{rule_id}': field '{field_name}' must be an integer >= {min_val}."
        )
    return value


def _as_scalar_dict(value: Any, field_name: str, rule_id: str) -> dict[str, Any]:
    if not isinstance(value, dict) or not value:
        raise RuleValidationError(
            f"Rule '{rule_id}': field '{field_name}' must be a non-empty mapping."
        )
    out: dict[str, Any] = {}
    for k, v in value.items():
        if not isinstance(k, str) or not k.strip():
            raise RuleValidationError(
                f"Rule '{rule_id}': keys in '{field_name}' must be non-empty strings."
            )
        if not (isinstance(v, (str, int, float, bool)) or v is None):
            raise RuleValidationError(
                f"Rule '{rule_id}': value for '{field_name}.{k}' must be a scalar."
            )
        out[k] = v
    return out


def _as_regex_dict(value: Any, field_name: str, rule_id: str) -> dict[str, str]:
    if not isinstance(value, dict) or not value:
        raise RuleValidationError(
            f"Rule '{rule_id}': field '{field_name}' must be a non-empty mapping."
        )
    out: dict[str, str] = {}
    for k, v in value.items():
        if not isinstance(k, (str, int)) or isinstance(k, bool):
            raise RuleValidationError(
                f"Rule '{rule_id}': keys in '{field_name}' must be arg indices or kwarg names."
            )
        if not isinstance(v, str) or not v:
            raise RuleValidationError(
                f"Rule '{rule_id}': regex for '{field_name}.{k}' must be a non-empty string."
            )
        try:
            re.compile(v)
        except re.error as exc:
            raise RuleValidationError(
                f"Rule '{rule_id}': invalid regex in '{field_name}.{k}': {exc}"
            ) from exc
        out[str(k)] = v
    return out


def _validate_clause_dict(
    raw: Any, section: str, rule_id: str
) -> dict[str, Any]:
    if not isinstance(raw, dict) or not raw:
        raise RuleValidationError(
            f"Rule '{rule_id}': '{section}' must be a non-empty mapping."
        )
    unknown = set(raw.keys()) - _CONTRACT_CLAUSE_KEYS
    if unknown:
        raise RuleValidationError(
            f"Rule '{rule_id}': unknown keys in '{section}': {sorted(unknown)}. "
            f"Allowed: {sorted(_CONTRACT_CLAUSE_KEYS)}."
        )
    out: dict[str, Any] = {}
    for k, v in raw.items():
        if k == "decorator_kwarg_values":
            out[k] = _as_scalar_dict(v, f"{section}.{k}", rule_id)
        elif k in {"require_typed_params", "require_return_annotation"}:
            out[k] = _as_bool(v, f"{section}.{k}", rule_id)
        elif k == "max_lines":
            out[k] = _as_non_neg_int(v, f"{section}.{k}", rule_id, min_val=1)
        else:
            out[k] = _as_str_list(v, f"{section}.{k}", rule_id)
    return out


def _parse_tests(raw_tests: Any, rule_id: str) -> RuleTests:
    if raw_tests is None:
        return RuleTests()
    if not isinstance(raw_tests, dict):
        raise RuleValidationError(f"Rule '{rule_id}': 'tests' must be a mapping.")
    unknown = set(raw_tests.keys()) - {"pass", "fail"}
    if unknown:
        raise RuleValidationError(
            f"Rule '{rule_id}': unknown keys in 'tests': {sorted(unknown)}. Allowed: pass, fail."
        )

    def _parse_cases(items: Any, kind: str) -> list[RuleTestCase]:
        if items is None:
            return []
        if not isinstance(items, list):
            raise RuleValidationError(f"Rule '{rule_id}': 'tests.{kind}' must be a list.")
        cases: list[RuleTestCase] = []
        for idx, item in enumerate(items):
            if not isinstance(item, dict):
                raise RuleValidationError(
                    f"Rule '{rule_id}': 'tests.{kind}[{idx}]' must be a mapping."
                )
            allowed = {"name", "files"} | ({"expect"} if kind == "fail" else set())
            bad_keys = set(item.keys()) - allowed
            if bad_keys:
                raise RuleValidationError(
                    f"Rule '{rule_id}': unknown keys in 'tests.{kind}[{idx}]': {sorted(bad_keys)}."
                )
            name = item.get("name")
            files = item.get("files")
            if not isinstance(name, str) or not name.strip():
                raise RuleValidationError(
                    f"Rule '{rule_id}': 'tests.{kind}[{idx}].name' must be a non-empty string."
                )
            if not isinstance(files, dict) or not all(
                isinstance(k, str) and isinstance(v, str) for k, v in files.items()
            ):
                raise RuleValidationError(
                    f"Rule '{rule_id}': 'tests.{kind}[{idx}].files' "
                    "must map paths to source strings."
                )

            expects: list[RuleTestExpect] = []
            if kind == "fail" and "expect" in item and item["expect"] is not None:
                raw_exp = item["expect"]
                if not isinstance(raw_exp, list):
                    raise RuleValidationError(
                        f"Rule '{rule_id}': 'tests.fail[{idx}].expect' must be a list."
                    )
                for exp_item in raw_exp:
                    if not isinstance(exp_item, dict):
                        raise RuleValidationError(
                            f"Rule '{rule_id}': expect entry in '{name}' must be a mapping."
                        )
                    exp_allowed = {
                        "rule",
                        "file",
                        "symbol",
                        "line",
                        "confidence",
                        "witness_modules",
                    }
                    bad_exp = set(exp_item.keys()) - exp_allowed
                    if bad_exp:
                        raise RuleValidationError(
                            f"Rule '{rule_id}': unknown expect keys in '{name}': {sorted(bad_exp)}."
                        )
                    wm = exp_item.get("witness_modules")
                    if wm is not None and not (
                        isinstance(wm, list) and all(isinstance(x, str) for x in wm)
                    ):
                        raise RuleValidationError(
                            f"Rule '{rule_id}': witness_modules in '{name}' "
                            "must be a list of strings."
                        )
                    expects.append(
                        RuleTestExpect(
                            rule=exp_item.get("rule"),
                            file=exp_item.get("file"),
                            symbol=exp_item.get("symbol"),
                            line=exp_item.get("line"),
                            confidence=exp_item.get("confidence"),
                            witness_modules=list(wm) if wm is not None else None,
                        )
                    )
            cases.append(RuleTestCase(name=name, files=dict(files), expect=expects))
        return cases

    return RuleTests(
        pass_cases=_parse_cases(raw_tests.get("pass"), "pass"),
        fail_cases=_parse_cases(raw_tests.get("fail"), "fail"),
    )


def validate_rule_dict(raw: dict[str, Any], source_path: str | None = None) -> RuleSpec:
    """Validate and normalize a single rule dictionary into a ``RuleSpec``."""
    rule_id = raw.get("id")
    if not isinstance(rule_id, str) or not rule_id.strip():
        raise RuleValidationError(
            f"{source_path or '<rule>'}: rule must have a non-empty string 'id'."
        )

    severity = raw.get("severity", "error")
    if severity not in VALID_SEVERITIES:
        raise RuleValidationError(
            f"Rule '{rule_id}': invalid severity '{severity}'. Allowed: {sorted(VALID_SEVERITIES)}."
        )

    message = raw.get("message")
    if not isinstance(message, str) or not message.strip():
        raise RuleValidationError(f"Rule '{rule_id}': 'message' must be a non-empty string.")

    description = raw.get("description")
    if description is not None and not isinstance(description, str):
        raise RuleValidationError(f"Rule '{rule_id}': 'description' must be a string.")

    kind_val = raw.get("kind")
    preset_val = raw.get("preset")
    if kind_val is not None and preset_val is not None:
        raise RuleValidationError(
            f"Rule '{rule_id}': specify either 'kind' or 'preset', not both."
        )
    preset = kind_val if kind_val is not None else preset_val
    query = raw.get("query")
    if preset is not None and query is not None:
        raise RuleValidationError(
            f"Rule '{rule_id}': 'kind'/'preset' and 'query' are mutually exclusive."
        )
    if preset is None and query is None:
        raise RuleValidationError(
            f"Rule '{rule_id}': must specify either 'kind' (Tier 1) or 'query' (Tier 2 SQL)."
        )

    tests = _parse_tests(raw.get("tests"), rule_id)
    top_suggest = raw.get("suggest")
    if top_suggest is not None and not isinstance(top_suggest, str):
        raise RuleValidationError(f"Rule '{rule_id}': 'suggest' must be a string.")
    allow_inline_ignore = _as_bool(
        raw.get("allow_inline_ignore", False), "allow_inline_ignore", rule_id
    )
    require_ignore_reason = _as_bool(
        raw.get("require_ignore_reason", True), "require_ignore_reason", rule_id
    )

    if query is not None:
        if not isinstance(query, str) or not query.strip():
            raise RuleValidationError(f"Rule '{rule_id}': 'query' must be a non-empty SQL string.")
        if "config" in raw and raw["config"] is not None:
            raise RuleValidationError(
                f"Rule '{rule_id}': 'config' cannot be used with a Tier 2 SQL 'query'."
            )
        unknown_top = set(raw.keys()) - _TOP_LEVEL_META_KEYS
        if unknown_top:
            raise RuleValidationError(
                f"Rule '{rule_id}': unknown keys {sorted(unknown_top)}."
            )
        return RuleSpec(
            id=rule_id,
            severity=severity,
            message=message,
            preset=None,
            config={},
            query=query,
            suggest=top_suggest,
            description=description,
            allow_inline_ignore=allow_inline_ignore,
            require_ignore_reason=require_ignore_reason,
            tests=tests,
            source_path=source_path,
        )

    assert isinstance(preset, str)
    if preset not in _PRESET_ALLOWED_KEYS:
        raise RuleValidationError(
            f"Rule '{rule_id}': unknown preset '{preset}'. "
            f"Supported presets: {sorted(_PRESET_ALLOWED_KEYS.keys())}."
        )

    nested_cfg = raw.get("config")
    if nested_cfg is not None and not isinstance(nested_cfg, dict):
        raise RuleValidationError(f"Rule '{rule_id}': 'config' must be a mapping.")

    allowed_preset_keys = _PRESET_ALLOWED_KEYS[preset]
    merged_cfg: dict[str, Any] = {}
    if nested_cfg:
        unknown_nested = set(nested_cfg.keys()) - allowed_preset_keys
        if unknown_nested:
            raise RuleValidationError(
                f"Rule '{rule_id}': unknown config keys for preset '{preset}': "
                f"{sorted(unknown_nested)}."
            )
        merged_cfg.update(nested_cfg)

    for key, val in raw.items():
        if key in _TOP_LEVEL_META_KEYS:
            continue
        if key not in allowed_preset_keys:
            raise RuleValidationError(
                f"Rule '{rule_id}': unknown key '{key}' for preset '{preset}'. "
                f"Allowed keys: {sorted(allowed_preset_keys)}."
            )
        if key in merged_cfg:
            raise RuleValidationError(
                f"Rule '{rule_id}': key '{key}' specified both at top-level and inside 'config'."
            )
        merged_cfg[key] = val

    suggest = merged_cfg.pop("suggest", top_suggest)
    if suggest is not None and not isinstance(suggest, str):
        raise RuleValidationError(f"Rule '{rule_id}': 'suggest' must be a string.")

    norm_cfg = _normalize_preset_config(preset, merged_cfg, rule_id)
    return RuleSpec(
        id=rule_id,
        severity=severity,
        message=message,
        preset=preset,
        config=norm_cfg,
        query=None,
        suggest=suggest,
        description=description,
        allow_inline_ignore=allow_inline_ignore,
        require_ignore_reason=require_ignore_reason,
        tests=tests,
        source_path=source_path,
    )


def _pick_alias(
    cfg: dict[str, Any],
    short_key: str,
    long_key: str,
    rule_id: str,
    *,
    required: bool = False,
    preset: str = "",
) -> Any:
    has_short = short_key in cfg
    has_long = long_key in cfg
    if has_short and has_long:
        raise RuleValidationError(
            f"Rule '{rule_id}': specify either '{short_key}' or '{long_key}', not both."
        )
    if has_short:
        return cfg[short_key]
    if has_long:
        return cfg[long_key]
    if required:
        raise RuleValidationError(
            f"Rule '{rule_id}': '{preset}' requires '{short_key}' (or '{long_key}')."
        )
    return None


def _normalize_preset_config(
    preset: str, cfg: dict[str, Any], rule_id: str
) -> dict[str, Any]:
    if preset == "forbid_import_path":
        raw_from = _pick_alias(
            cfg, "from", "from_modules", rule_id, required=True, preset=preset
        )
        raw_to = _pick_alias(cfg, "to", "to_modules", rule_id, required=True, preset=preset)
        return {
            "from_modules": _as_str_list(raw_from, "from", rule_id),
            "to_modules": _as_str_list(raw_to, "to", rule_id),
            "ignore_type_checking": _as_bool(
                cfg.get("ignore_type_checking", True), "ignore_type_checking", rule_id
            ),
            "ignore_lazy": _as_bool(cfg.get("ignore_lazy", False), "ignore_lazy", rule_id),
        }

    if preset == "restrict_import":
        if "targets" not in cfg or "allow_in" not in cfg:
            raise RuleValidationError(
                f"Rule '{rule_id}': 'restrict_import' requires 'targets' and 'allow_in'."
            )
        mode = cfg.get("mode", "direct")
        if mode not in VALID_RESTRICT_MODES:
            raise RuleValidationError(
                f"Rule '{rule_id}': invalid restrict_import mode '{mode}'. "
                f"Allowed: {sorted(VALID_RESTRICT_MODES)}."
            )
        return {
            "targets": _as_str_list(cfg["targets"], "targets", rule_id),
            "allow_in": _as_str_list(cfg["allow_in"], "allow_in", rule_id),
            "allow_symbols": _as_str_list(
                cfg.get("allow_symbols", []), "allow_symbols", rule_id
            ),
            "mode": mode,
            "ignore_type_checking": _as_bool(
                cfg.get("ignore_type_checking", True), "ignore_type_checking", rule_id
            ),
            "ignore_lazy": _as_bool(cfg.get("ignore_lazy", False), "ignore_lazy", rule_id),
        }

    if preset in {"forbid_usage", "forbid_call"}:
        raw_targets = _pick_alias(
            cfg, "targets", "target_symbols", rule_id, required=True, preset=preset
        )
        raw_allow = _pick_alias(cfg, "allow_in", "allow_in_modules", rule_id)
        raw_forbid = _pick_alias(cfg, "forbid_in", "forbid_in_modules", rule_id)
        if preset == "forbid_call":
            kinds = ["call"]
        else:
            kinds = _as_str_list(cfg.get("kinds", list(VALID_USAGE_KINDS)), "kinds", rule_id)
            invalid_kinds = set(kinds) - set(VALID_USAGE_KINDS)
            if invalid_kinds or not kinds:
                raise RuleValidationError(
                    f"Rule '{rule_id}': invalid kinds {sorted(invalid_kinds)}. "
                    f"Allowed: {list(VALID_USAGE_KINDS)}."
                )
        return {
            "target_symbols": _as_str_list(raw_targets, "targets", rule_id),
            "allow_in_modules": (
                _as_str_list(raw_allow, "allow_in", rule_id) if raw_allow is not None else []
            ),
            "forbid_in_modules": (
                _as_str_list(raw_forbid, "forbid_in", rule_id) if raw_forbid is not None else []
            ),
            "kinds": kinds,
        }

    if preset == "call_contract":
        raw_targets = _pick_alias(
            cfg, "targets", "target_symbols", rule_id, required=True, preset=preset
        )
        raw_allow = _pick_alias(cfg, "allow_in", "allow_in_modules", rule_id)
        raw_forbid = _pick_alias(cfg, "forbid_in", "forbid_in_modules", rule_id)

        constraint_keys = {
            "require_kwargs",
            "forbid_kwargs",
            "require_kwarg_values",
            "forbid_kwarg_values",
            "min_args",
            "max_args",
            "forbid_arg_kinds",
            "forbid_arg_regex",
            "forbid_in_async",
            "forbid_in_loop",
        }
        if not any(k in cfg for k in constraint_keys):
            raise RuleValidationError(
                f"Rule '{rule_id}': 'call_contract' requires at least one constraint "
                f"({sorted(constraint_keys)})."
            )

        forbid_arg_kinds = (
            _as_str_list(cfg["forbid_arg_kinds"], "forbid_arg_kinds", rule_id)
            if "forbid_arg_kinds" in cfg
            else []
        )
        bad_arg_kinds = set(forbid_arg_kinds) - VALID_ARG_KINDS
        if bad_arg_kinds:
            raise RuleValidationError(
                f"Rule '{rule_id}': invalid forbid_arg_kinds {sorted(bad_arg_kinds)}. "
                f"Allowed: {sorted(VALID_ARG_KINDS)}."
            )

        return {
            "target_symbols": _as_str_list(raw_targets, "targets", rule_id),
            "allow_in_modules": (
                _as_str_list(raw_allow, "allow_in", rule_id) if raw_allow is not None else []
            ),
            "forbid_in_modules": (
                _as_str_list(raw_forbid, "forbid_in", rule_id) if raw_forbid is not None else []
            ),
            "require_kwargs": (
                _as_str_list(cfg["require_kwargs"], "require_kwargs", rule_id)
                if "require_kwargs" in cfg
                else []
            ),
            "forbid_kwargs": (
                _as_str_list(cfg["forbid_kwargs"], "forbid_kwargs", rule_id)
                if "forbid_kwargs" in cfg
                else []
            ),
            "require_kwarg_values": (
                _as_scalar_dict(cfg["require_kwarg_values"], "require_kwarg_values", rule_id)
                if "require_kwarg_values" in cfg
                else {}
            ),
            "forbid_kwarg_values": (
                _as_scalar_dict(cfg["forbid_kwarg_values"], "forbid_kwarg_values", rule_id)
                if "forbid_kwarg_values" in cfg
                else {}
            ),
            "min_args": (
                _as_non_neg_int(cfg["min_args"], "min_args", rule_id)
                if "min_args" in cfg
                else None
            ),
            "max_args": (
                _as_non_neg_int(cfg["max_args"], "max_args", rule_id)
                if "max_args" in cfg
                else None
            ),
            "forbid_arg_kinds": forbid_arg_kinds,
            "forbid_arg_regex": (
                _as_regex_dict(cfg["forbid_arg_regex"], "forbid_arg_regex", rule_id)
                if "forbid_arg_regex" in cfg
                else {}
            ),
            "forbid_in_async": _as_bool(
                cfg.get("forbid_in_async", False), "forbid_in_async", rule_id
            ),
            "forbid_in_loop": _as_bool(
                cfg.get("forbid_in_loop", False), "forbid_in_loop", rule_id
            ),
        }

    if preset == "require_contract":
        raw_where = cfg.get("where")
        if not isinstance(raw_where, dict) or not raw_where:
            raise RuleValidationError(
                f"Rule '{rule_id}': 'require_contract' requires a non-empty 'where' mapping."
            )
        unknown_where = set(raw_where.keys()) - _CONTRACT_WHERE_KEYS
        if unknown_where:
            raise RuleValidationError(
                f"Rule '{rule_id}': unknown keys in 'where': {sorted(unknown_where)}. "
                f"Allowed: {sorted(_CONTRACT_WHERE_KEYS)}."
            )
        where_norm = {
            k: _as_str_list(v, f"where.{k}", rule_id) for k, v in raw_where.items()
        }

        if not any(k in cfg for k in ("require_any", "require_all", "forbid")):
            raise RuleValidationError(
                f"Rule '{rule_id}': 'require_contract' needs at least one of "
                "'require_any', 'require_all', or 'forbid'."
            )
        return {
            "where": where_norm,
            "require_any": (
                _validate_clause_dict(cfg["require_any"], "require_any", rule_id)
                if "require_any" in cfg
                else {}
            ),
            "require_all": (
                _validate_clause_dict(cfg["require_all"], "require_all", rule_id)
                if "require_all" in cfg
                else {}
            ),
            "forbid": (
                _validate_clause_dict(cfg["forbid"], "forbid", rule_id)
                if "forbid" in cfg
                else {}
            ),
            "ignore_type_checking": _as_bool(
                cfg.get("ignore_type_checking", True), "ignore_type_checking", rule_id
            ),
        }

    if preset == "dead_symbols":
        raw_ep = cfg.get("entrypoints", {})
        if not isinstance(raw_ep, dict):
            raise RuleValidationError(
                f"Rule '{rule_id}': 'dead_symbols.entrypoints' must be a mapping."
            )
        unknown_ep = set(raw_ep.keys()) - _DEAD_ENTRYPOINT_KEYS
        if unknown_ep:
            raise RuleValidationError(
                f"Rule '{rule_id}': unknown keys in 'entrypoints': {sorted(unknown_ep)}."
            )
        ep_norm = {
            k: _as_str_list(raw_ep.get(k, []), f"entrypoints.{k}", rule_id)
            for k in _DEAD_ENTRYPOINT_KEYS
        }
        min_conf = cfg.get("min_confidence", "high")
        if min_conf not in VALID_CONFIDENCES:
            raise RuleValidationError(
                f"Rule '{rule_id}': invalid min_confidence '{min_conf}'. "
                f"Allowed: {sorted(VALID_CONFIDENCES)}."
            )
        return {
            "entrypoints": ep_norm,
            "entrypoint_packs": _as_str_list(
                cfg.get("entrypoint_packs", []), "entrypoint_packs", rule_id
            ),
            "include_kinds": _as_str_list(
                cfg.get("include_kinds", ["function", "async_function", "class", "method"]),
                "include_kinds",
                rule_id,
            ),
            "ignore_dunder": _as_bool(cfg.get("ignore_dunder", True), "ignore_dunder", rule_id),
            "ignore_public_all_exports": _as_bool(
                cfg.get("ignore_public_all_exports", True), "ignore_public_all_exports", rule_id
            ),
            "downgrade_on_dynamic_escapes": _as_bool(
                cfg.get("downgrade_on_dynamic_escapes", True),
                "downgrade_on_dynamic_escapes",
                rule_id,
            ),
            "min_confidence": min_conf,
        }

    raise RuleValidationError(f"Rule '{rule_id}': unsupported preset '{preset}'.")


def _load_yaml_bundle(file_path: Path) -> tuple[list[RuleSpec], dict[str, RuleTests]]:
    """Load rules and/or companion ``rule_tests`` mappings from a single YAML file."""
    try:
        content = file_path.read_text(encoding="utf-8")
        parsed = yaml.safe_load(content)
    except (OSError, yaml.YAMLError) as exc:
        raise RuleValidationError(f"{file_path}: failed to load YAML: {exc}") from exc

    if parsed is None:
        return [], {}
    if not isinstance(parsed, dict):
        raise RuleValidationError(f"{file_path}: top-level YAML must be a mapping.")

    if "rule_tests" in parsed:
        extra_keys = set(parsed.keys()) - {"rule_tests"}
        if extra_keys:
            raise RuleValidationError(
                f"{file_path}: companion test file may only contain 'rule_tests', "
                f"found {sorted(extra_keys)}."
            )
        raw_map = parsed["rule_tests"]
        if not isinstance(raw_map, dict):
            raise RuleValidationError(f"{file_path}: 'rule_tests' must map rule IDs to tests.")
        test_map: dict[str, RuleTests] = {}
        for rid, raw_t in raw_map.items():
            test_map[str(rid)] = _parse_tests(raw_t, str(rid))
        return [], test_map

    if "rules" in parsed:
        extra_keys = set(parsed.keys()) - {"rules"}
        if extra_keys:
            raise RuleValidationError(
                f"{file_path}: multi-rule file may only contain 'rules', "
                f"found {sorted(extra_keys)}."
            )
        raw_list = parsed["rules"]
        if not isinstance(raw_list, list):
            raise RuleValidationError(f"{file_path}: 'rules' must be a list.")
        return [validate_rule_dict(item, source_path=str(file_path)) for item in raw_list], {}

    return [validate_rule_dict(parsed, source_path=str(file_path))], {}


def load_rules_from_file(file_path: Path) -> list[RuleSpec]:
    """Load and validate one or more rules from a single YAML file."""
    rules, test_map = _load_yaml_bundle(file_path)
    if test_map and not rules:
        raise RuleValidationError(
            f"{file_path}: contains 'rule_tests' without rule definitions; "
            "pass its directory or the rules YAML file."
        )
    return rules


def _merge_companion_tests(rules: list[RuleSpec], test_maps: list[dict[str, RuleTests]]) -> None:
    rules_by_id = {rule.id: rule for rule in rules}
    for test_map in test_maps:
        for rule_id, companion_tests in test_map.items():
            target_rule = rules_by_id.get(rule_id)
            if target_rule is None:
                raise RuleValidationError(
                    f"Companion 'rule_tests' references unknown rule id '{rule_id}'."
                )
            target_rule.tests.pass_cases.extend(companion_tests.pass_cases)
            target_rule.tests.fail_cases.extend(companion_tests.fail_cases)


def load_rules(path: Path, include_companion_tests: bool = True) -> list[RuleSpec]:
    """Load rules from a YAML file or recursively from a directory."""
    rules: list[RuleSpec] = []
    test_maps: list[dict[str, RuleTests]] = []

    if path.is_file():
        file_rules, file_tests = _load_yaml_bundle(path)
        if file_tests and not file_rules:
            raise RuleValidationError(
                f"{path}: contains 'rule_tests' without rule definitions; "
                "pass its directory or the rules YAML file."
            )
        rules.extend(file_rules)
        if include_companion_tests:
            for suffix in (".yaml", ".yml"):
                sibling = path.with_name(f"{path.stem}_test{suffix}")
                if sibling.is_file():
                    _, sib_tests = _load_yaml_bundle(sibling)
                    if sib_tests:
                        test_maps.append(sib_tests)
    elif path.is_dir():
        yaml_files = sorted([*path.rglob("*.yaml"), *path.rglob("*.yml")])
        for yf in yaml_files:
            file_rules, file_tests = _load_yaml_bundle(yf)
            rules.extend(file_rules)
            if include_companion_tests and file_tests:
                test_maps.append(file_tests)
    else:
        raise RuleValidationError(f"Rules path does not exist: {path}")

    seen_ids: set[str] = set()
    for rule in rules:
        if rule.id in seen_ids:
            raise RuleValidationError(f"Duplicate rule id '{rule.id}' found.")
        seen_ids.add(rule.id)

    _merge_companion_tests(rules, test_maps)
    return rules
