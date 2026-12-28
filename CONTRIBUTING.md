# Contributing to Jarvix

**English** · [简体中文](CONTRIBUTING.zh-CN.md)

Thank you for taking the time to help improve Jarvix! We welcome contributions of all kinds, from reporting a bug or fixing a typo to improving tests or building a new feature. If this is your first contribution, we’re glad you’re here.

## Before you start

**For a new feature, get a maintainer’s approval in an issue before starting development.** Reference that issue in the `feat` PR description, preferably at the top. Issues are optional for other changes.

When reporting a bug, include your OS, Jarvix version or commit, reproduction steps, and expected and actual results.

## Development

See **Quick Start** in `README.md` for setup. Keep each PR focused on one change and target `master`.

- Follow the surrounding code style and format Rust code with rustfmt.
- **Rust unit tests must live in separate files.** Only the test module declaration (e.g. `#[cfg(test)] mod tests;`) belongs in the implementation file. Place unit tests under `src/` in `tests.rs`, `*_tests.rs`, or a `tests/` subdirectory. Place integration tests in the crate’s top-level `tests/` directory.
- Limit `.rs`, `.js`, `.mjs`, and `.ts` files to 800 lines each. Rust test files may contain up to 900 lines.
- Use comments to explain decisions the code alone cannot convey. Across the repository, at most 0.5% of nonblank source lines may contain comments. Recognized copyright, license, and attribution notices are exempt.
- Keep crate and module dependencies acyclic. Route CLI and GUI calls to the runtime through `jarvix-transport`. Keep direct access to files, networks, processes, and the environment out of `jarvix-core` and `jarvix-session`.

Before opening a PR, run `node scripts/check.mjs` from the repository root. All checks must pass. Clippy warnings count as errors.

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
| **Breaking Changes** | If the PR title includes `!`, describe the impact and how to migrate. Otherwise, write `None`. |

Jarvix uses the PR title for the squash commit. A breaking change increments the major version and resets minor and patch to zero. All other merges increment the patch version.
