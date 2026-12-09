"""Rule schema validation, YAML loading, and capability metadata."""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import yaml

VALID_SEVERITIES: frozenset[str] = frozenset({"error", "warning", "info"})
VALID_CONFIDENCES: frozenset[str] = frozenset({"high", "medium", "low"})

PRESET_CAPABILITIES: dict[str, dict[str, Any]] = {
    "forbid_import_path": {
        "summary": "Forbid direct or transitive module import paths and report witness hops.",
        "required": ["from_modules", "to_modules"],
        "optional": ["ignore_type_checking", "ignore_lazy", "suggest"],
    },
    "forbid_call": {
        "summary": (
            "Forbid calls to resolved symbols (catching aliases and __init__.py re-exports)."
        ),
        "required": ["target_symbols"],
        "optional": ["allow_in_modules", "forbid_in_modules", "suggest"],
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
        "Resolved symbol calls across local aliases and __init__.py re-exports",
        "Class inheritance hierarchies (transitive inherits_from and self/cls dispatch)",
        "Decorator & callable parameter contracts (annotations, Depends defaults)",
        "Entry-point reachability & dead symbols with dynamic_escapes confidence",
        "Custom multi-table joins over the 9 fact tables via read-only Tier 2 SQL (query:)",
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
    "preset",
    "config",
    "query",
    "suggest",
    "tests",
}

_PRESET_ALLOWED_KEYS: dict[str, set[str]] = {
    "forbid_import_path": {
        "from_modules",
        "to_modules",
        "ignore_type_checking",
        "ignore_lazy",
        "suggest",
    },
    "forbid_call": {
        "target_symbols",
        "allow_in_modules",
        "forbid_in_modules",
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


def _validate_clause_dict(
    raw: Any, section: str, rule_id: str
) -> dict[str, list[str]]:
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
    return {k: _as_str_list(v, f"{section}.{k}", rule_id) for k, v in raw.items()}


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

    preset = raw.get("preset")
    query = raw.get("query")
    if preset is not None and query is not None:
        raise RuleValidationError(
            f"Rule '{rule_id}': 'preset' and 'query' are mutually exclusive."
        )
    if preset is None and query is None:
        raise RuleValidationError(
            f"Rule '{rule_id}': must specify either 'preset' (Tier 1) or 'query' (Tier 2 SQL)."
        )

    tests = _parse_tests(raw.get("tests"), rule_id)
    top_suggest = raw.get("suggest")
    if top_suggest is not None and not isinstance(top_suggest, str):
        raise RuleValidationError(f"Rule '{rule_id}': 'suggest' must be a string.")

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
        tests=tests,
        source_path=source_path,
    )


def _normalize_preset_config(
    preset: str, cfg: dict[str, Any], rule_id: str
) -> dict[str, Any]:
    if preset == "forbid_import_path":
        if "from_modules" not in cfg or "to_modules" not in cfg:
            raise RuleValidationError(
                f"Rule '{rule_id}': 'forbid_import_path' requires 'from_modules' and 'to_modules'."
            )
        return {
            "from_modules": _as_str_list(cfg["from_modules"], "from_modules", rule_id),
            "to_modules": _as_str_list(cfg["to_modules"], "to_modules", rule_id),
            "ignore_type_checking": _as_bool(
                cfg.get("ignore_type_checking", True), "ignore_type_checking", rule_id
            ),
            "ignore_lazy": _as_bool(cfg.get("ignore_lazy", False), "ignore_lazy", rule_id),
        }

    if preset == "forbid_call":
        if "target_symbols" not in cfg:
            raise RuleValidationError(
                f"Rule '{rule_id}': 'forbid_call' requires 'target_symbols'."
            )
        return {
            "target_symbols": _as_str_list(cfg["target_symbols"], "target_symbols", rule_id),
            "allow_in_modules": _as_str_list(
                cfg.get("allow_in_modules", []), "allow_in_modules", rule_id
            ),
            "forbid_in_modules": _as_str_list(
                cfg.get("forbid_in_modules", []), "forbid_in_modules", rule_id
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


def load_rules_from_file(file_path: Path) -> list[RuleSpec]:
    """Load and validate one or more rules from a YAML file."""
    try:
        content = file_path.read_text(encoding="utf-8")
        parsed = yaml.safe_load(content)
    except (OSError, yaml.YAMLError) as exc:
        raise RuleValidationError(f"{file_path}: failed to load YAML: {exc}") from exc

    if parsed is None:
        return []
    if not isinstance(parsed, dict):
        raise RuleValidationError(f"{file_path}: top-level YAML must be a mapping.")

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
        return [validate_rule_dict(item, source_path=str(file_path)) for item in raw_list]

    return [validate_rule_dict(parsed, source_path=str(file_path))]


def load_rules(path: Path) -> list[RuleSpec]:
    """Load rules from a YAML file or recursively from a directory."""
    if path.is_file():
        rules = load_rules_from_file(path)
    elif path.is_dir():
        yaml_files = sorted([*path.rglob("*.yaml"), *path.rglob("*.yml")])
        rules = []
        for yf in yaml_files:
            rules.extend(load_rules_from_file(yf))
    else:
        raise RuleValidationError(f"Rules path does not exist: {path}")

    seen_ids: set[str] = set()
    for rule in rules:
        if rule.id in seen_ids:
            raise RuleValidationError(f"Duplicate rule id '{rule.id}' found.")
        seen_ids.add(rule.id)
    return rules
