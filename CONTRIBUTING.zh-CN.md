# Jarvix 贡献指南

[English](CONTRIBUTING.md) · **简体中文**

感谢你愿意花时间让 Jarvix 变得更好！我们欢迎任何形式的贡献。无论是报告一个 Bug、修正一个错字、补充测试，还是开发新功能，都能帮到项目。如果这是你第一次参与开源，欢迎从这里开始。

## 开始之前

**开发新功能前，请先在 Issue 中获得维护者认可。** 在 `feat` PR 正文中引用该 Issue，最好放在开头。其他改动可按需关联 Issue。

报告 Bug 时，请提供操作系统、Jarvix 版本或提交号、复现步骤、预期结果和实际结果。

## 开发

环境配置见 `README.md` 的 **Quick Start**。每个 PR 聚焦一项改动，目标分支为 `master`。

- 沿用周围代码的风格，并使用 rustfmt 格式化 Rust 代码。
- **Rust 单元测试必须与实现分文件存放。** 实现文件中只保留测试模块声明，例如 `#[cfg(test)] mod tests;`。单元测试放在 `src/` 下的 `tests.rs`、`*_tests.rs` 或 `tests/` 子目录中，集成测试放在 crate 根目录的 `tests/` 中。
- 每个 `.rs`、`.js`、`.mjs` 和 `.ts` 文件最多 800 行。Rust 测试文件最多 900 行。
- 用注释说明仅凭代码难以看出的决策理由。全仓库含注释的行数不得超过非空源码总行数的 0.5%，检查脚本识别出的版权、许可和来源声明除外。
- crate 之间、模块之间均不得循环依赖。CLI 和 GUI 通过 `jarvix-transport` 调用运行时。`jarvix-core` 和 `jarvix-session` 禁止直接访问文件、网络、进程和运行环境。

提交 PR 前，请在仓库根目录运行 `node scripts/check.mjs`。所有检查均须通过。Clippy 警告视为错误。

## Commit 与 PR 标题

Commit 和 PR 均使用英文。每条 Commit 和每个 PR 的标题都须遵循 Conventional Commits，且 **scope 必填**。自动生成的合并提交除外。Commit 正文可选，标题不限长度。破坏性变更须在 scope 后加 `!`。

```text
fix(cli): restore the cursor when a session ends
feat(cli)!: change the default output format
```

允许的类型有 `feat`、`fix`、`docs`、`style`、`refactor`、`perf`、`test`、`build`、`ci`、`chore`、`revert`。

## PR 正文

请使用 [PR 模板](.github/PULL_REQUEST_TEMPLATE.md) 中的标题，章节顺序和 Markdown 标题层级不限。除 **Screenshots** 外，其余章节必填。仅含空白或 HTML 注释的章节视为空。只有明确标注的章节可填 `None`。

| 标题 | 内容 |
| --- | --- |
| **Why** | 问题及受其影响的人。 |
| **What** | 具体改动。 |
| **Screenshots**（可选） | 展示改动的截图。 |
| **How** | 验证步骤和预期结果。 |
| **Tests** | 新增或更新的测试，或 `None`。 |
| **Breaking Changes** | PR 标题含 `!` 时，说明影响和迁移步骤。否则填 `None`。 |

Jarvix 使用 PR 标题作为 squash 合并提交的标题。破坏性变更会使主版本号加一，次版本号和补丁版本号归零。其他合并会使补丁版本号加一。
