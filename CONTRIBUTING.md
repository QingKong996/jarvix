# Contributing to Jarvix

**English** · [简体中文](CONTRIBUTING.zh-CN.md)

Thank you for taking the time to help improve Jarvix! We welcome contributions of all kinds, from reporting a bug or fixing a typo to improving tests or building a new feature. If this is your first contribution, we’re glad you’re here.

## Before you start

**For a new feature, get a maintainer’s approval in an issue before starting development.** Reference that issue in the `feat` PR description, preferably at the top. Issues are optional for other changes.

When reporting a bug, include your OS, Jarvix version or commit, reproduction steps, and expected and actual results.

## Development

See **Quick Start** in `README.md` for setup. Target `master` for all PRs.

**Each PR must have a single goal.** You can include the implementation, tests, and documentation for that goal in the same PR. Submit independent features, fixes, or refactors in separate PRs.

- Follow the surrounding code style and format Rust code with rustfmt.
- **Rust unit tests must live in separate files.** Only the test module declaration (e.g. `#[cfg(test)] mod tests;`) belongs in the implementation file. Place unit tests under `src/` in `tests.rs`, `*_tests.rs`, or a `tests/` subdirectory. Place integration tests in the crate’s top-level `tests/` directory.
- Limit `.rs`, `.js`, `.mjs`, and `.ts` files to 800 lines each. Rust test files may contain up to 900 lines.
- Use comments to explain decisions the code alone cannot convey. Across the repository, at most 0.5% of nonblank source lines may contain comments. Recognized copyright, license, and attribution notices are exempt.
- Keep crate and module dependencies acyclic. Route CLI and GUI calls to the runtime through `jarvix-transport`. Keep direct access to files, networks, processes, and the environment out of `jarvix-core` and `jarvix-session`.

Before opening a PR, run `node scripts/check.mjs` from the repository root and fix any violations. To run the full suite locally, use `node scripts/check.mjs --group full`.

All required [GitHub Actions checks](.github/workflows/ci.yml) must pass before merging. Clippy warnings count as errors.

## Benchmarks

Run the Criterion group that covers your change. The full suite has 20 cases across four Cargo targets.

| Crate | Target | Groups and inputs |
| --- | --- | --- |
| `jarvix-core` | `conversation` | `context_tokens` (10, 1,000 or 10,000 messages), `single_turn` (10 or 10,000 messages with a fixed model reply) |
| `jarvix-session` | `history` | `history_read` (10, 1,000 or 10,000 messages of 256 bytes each), `history_append` (first append after loading 10 or 10,000 messages, including any vector growth) |
| `jarvix-runtime` | `session_store` | `session_restore` (1, 10 or 100 MB JSONL files with a warm file cache), `session_list` (100 or 1,000 indexed sessions) |
| `jarvix-cli` | `transcript` | `markdown_render` (plain text, code block, long text), `stream_update` (append one delta and redraw after 1 or 256 paragraphs). Both use a 100 × 30 in-memory terminal. |

From the repository root, run all groups with the following command. Append `-- --test` to run each case once as a smoke check.

```sh
cargo bench --workspace --locked --bench conversation --bench history --bench session_store --bench transcript
```

To compare one group, run the first command on the base revision and the second on the proposed change. Use the same benchmark code, machine, Rust toolchain and Cargo target directory for both runs.

```sh
cargo bench --locked -p jarvix-session --bench history -- history_read --save-baseline before
cargo bench --locked -p jarvix-session --bench history -- history_read --baseline before
```

Reuse an existing case when possible. Add a case under the crate's `benches/` directory for a new performance-sensitive path or a reproducible regression that lacks coverage. Use fixed inputs, verify the result outside the timing loop and reset mutable state before each iteration.

## Commit and PR titles

Write commits and PRs in English. Use Conventional Commits with a **required scope** for every commit and PR title. Automatically generated merge commits are exempt. Commit bodies are optional. Titles have no length limit. Mark breaking changes with `!` after the scope.

```text
fix(cli): restore the cursor when a session ends
feat(cli)!: change the default output format
```

Allowed types are `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, and `revert`.

## PR description

Use the headings in the [PR template](.github/PULL_REQUEST_TEMPLATE.md) in any order and at any Markdown level. All sections except **Screenshots** are required. Whitespace and HTML comments alone count as empty. Use `None` only where indicated.

| Heading | Content |
| --- | --- |
| **Why** | The problem and who it affects. |
| **What** | What changed. |
| **Screenshots** (optional) | Images showing the change. |
| **How** | Verification steps and expected results. |
| **Tests** | Tests added or updated, or `None`. |
| **Performance** | Use `None` only for changes outside performance-sensitive paths. All `perf` PRs require measurements. |
| **Breaking Changes** | If the PR title includes `!`, describe the impact and how to migrate. Otherwise, write `None`. |

In **Performance**, include the workload, command or manual steps, and before/after results under the same conditions. Include units such as ms for latency or MiB for peak memory. For a new path, report an initial baseline. A reproducible manual measurement is sufficient when the benchmarks do not cover the change.

Squash and merge each PR using the PR title as the commit subject.
