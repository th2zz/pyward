# Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in `pyward`, please report it responsibly via GitHub Security Advisories or by opening a private contact with the maintainer (`@th2zz`) rather than filing a public issue with exploit details.

## Security Design Notes

- **Static-only analysis:** `pyward` parses Python files into an AST using `ruff_python_parser` in Rust and never imports or executes analyzed target code.
- **Read-only Tier 2 SQL:** User-provided `query:` rules execute under SQLite `PRAGMA query_only = ON`.
- **Safe snapshot extraction (`--diff`):** Base git snapshots exported via `git archive` are unpacked using Rust `tar::Archive::unpack` into an isolated temporary directory without executing repository hooks or target code.
- **Anti-cheating suppression control:** Inline `# pyward: ignore[...]` comments are disabled by default (`allow_inline_ignore: false`) so coding agents cannot silently bypass security or architectural guardrails.
