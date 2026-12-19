# AGENT.md (`dee-faststart`)

- Commands: `check <file|->`, `fix <input> [output]`, `verify <orig> <fixed>`, `bench <file...>`.
- Global flags: `-j/--json`, `-q/--quiet`, `-v/--verbose`, `-h/--help`, `-V/--version`.
- Safe defaults: `fix` refuses to overwrite existing targets without `--force` and never mutates `<input>` unless `--in-place` is explicitly set (atomic sibling `.tmp` + independent SHA-256 readback before rename).
- JSON contract: always `{"ok": true, "item": {...}}` or `{"ok": false, "code": "...", "error": "..."}` with zero `null`s and zero ANSI escapes.
- Exit codes: `0` success, `1` error, `2` strict check failure (`check --strict` on tail-`moov`) or `verify` mismatch.
