## Keep generated output out of Git

- Do not commit raw logs, samples, request/reply dumps, generated receipts, or build artifacts.
- The CI summary and artifacts are the validation record. Link the run in the PR.
- Keep secrets out of all output.
- The required `generated-evidence` check enforces this
  ([policy](https://github.com/EdgeVector/.github/tree/main/generated-evidence)).

# Agent instructions

## No tests

This repository has no test suite. Do not write, add, or restore tests or test
coverage requirements. Use format, syntax, type, lint, and product build checks.
