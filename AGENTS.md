## PR 检查

提 PR 前必须在仓库根目录运行 `node scripts/check.mjs`。格式检查、Clippy 和工作区测试全部通过后，再创建 PR。

## 版本

将 PR squash 合并到 `master`，用 PR 标题作为合并提交的标题。每次合并默认增加一位 patch。破坏性变更在 Conventional Commit 标题中加 `!`，例如 `feat(cli)!: change output format`，会增加 major 并将 minor 和 patch 归零。GitHub Actions 在 PR 上预览下一版，合并后将计算出的版本写入 CLI 构建产物。
