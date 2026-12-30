## PR 检查

开发、提交和提 PR 时遵循 [贡献指南](CONTRIBUTING.md)（[简体中文](CONTRIBUTING.zh-CN.md)）。

提 PR 前必须在仓库根目录运行 `node scripts/check.mjs`，本地规范检查通过后再创建 PR。可按需运行 `node scripts/check.mjs --group full` 进行完整的本地检查。

待 [GitHub Actions](.github/workflows/ci.yml) 的必需检查全部通过后再合并。

将 PR squash 合并到 `master`，用 PR 标题作为合并提交的标题。破坏性变更在 Conventional Commit 标题中加 `!`，例如 `feat(cli)!: change output format`。
