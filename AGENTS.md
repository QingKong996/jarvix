## PR 版本检查

提 PR 前先获取最新的目标分支，再从仓库根目录运行 `pwsh -File scripts/check-pr-version.ps1 -Base origin/master -Bump` 更新工作区版本和 `Cargo.lock`。目标分支不是 `master` 时，替换 `-Base` 的值。

开 PR 前还要用同一个 `-Base` 运行检查，例如 `pwsh -File scripts/check-pr-version.ps1 -Base origin/master`，通过后再创建 PR。目标分支有新版本时，更新分支后重新检查。
