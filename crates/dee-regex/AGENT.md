# AGENT.md — `dee-regex`

Machine contract for agents invoking `dee-regex`.

## Commands

| Command | Purpose | JSON Contract |
|---|---|---|
| `dee-regex check <pattern> [--flags f] --json` | Static ReDoS audit | `{ok, pattern, flags, nfa_states, redos: {severity, complexity, findings[], witness_*, safe_rewrite, rewrite_pattern}}` |
| `dee-regex match <pattern> <text> [--flags f] --json` | Linear-time `O(N*M)` PikeVM match | `{ok, count, nfa_states, nfa_steps, max_active_threads, matches[{start, end, text, groups[]}]}` |
| `dee-regex match <pattern> --stress <pump> <n> <suffix> --json` | Linear-time stress check | `{ok, matched, input_bytes, input_chars, nfa_states, nfa_steps, linear_bound}` |
| `dee-regex graph <pattern> [--flags f] --json` | Full audit + Railroad SVG + NFA graph (WASM parity) | `{ok, pattern, redos, railroad, nfa}` |
| `dee-regex scan <path>... [--threads N] [--min-severity lvl] --json` | Multi-threaded read-only repo sweep | `{ok, threads, elapsed_ms, total_files, total_patterns, count, repos[], items[]}` |
| `dee-regex bench [path...] [--iters N] [--threads N] --json` | 50k PikeVM stress + optional corpus scan bench | `{ok, stress_50k, corpus_bench}` |

## Rules

- Always pass `--json` (`-j`) for structured parsing.
- Check `.ok === true` before reading payload fields; on error `.ok === false`, `.code`, `.error`.
- Zero network calls, zero files modified, zero interactive prompts.
- Exit code `0` on success, `1` on error.
