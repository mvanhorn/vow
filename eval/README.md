# Agent eval

Measures how well a coding agent writes correct programs in Vow, Go and Rust, given the same task specs.

- `tasks/<name>/task.md`: the spec the agent sees.
- `tasks/<name>/ref.py`: reference solution (never shown to agents); `gen.py` regenerates hidden tests from it.
- `tasks/<name>/tests/`: hidden stdin/stdout cases.
- `bin/compile`: the only way agents may build; it logs every attempt.
- `score.py <dir> <lang>`: hidden-test results plus build counts and line counts.

Each round runs one agent per language with the same model and the same instructions. The Vow agent learns the language from `vow guide`, `vow api` and `vow explain` only. Results are in `results/`.
