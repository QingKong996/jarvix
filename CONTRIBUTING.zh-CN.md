# Jarvix 贡献指南

[English](CONTRIBUTING.md) · **简体中文**

感谢你愿意花时间让 Jarvix 变得更好！我们欢迎任何形式的贡献。无论是报告一个 Bug、修正一个错字、补充测试，还是开发新功能，都能帮到项目。如果这是你第一次参与开源，欢迎从这里开始。

## 开始之前

**开发新功能前，请先在 Issue 中获得维护者认可。** 在 `feat` PR 正文中引用该 Issue，最好放在开头。其他改动可按需关联 Issue。

报告 Bug 时，请提供操作系统、Jarvix 版本或提交号、复现步骤、预期结果和实际结果。

## 开发

环境配置见 `README.md` 的 **Quick Start**。PR 的目标分支为 `master`。

**一个 PR 只做一件事。** 同一目标所需的实现、测试和文档可以放在同一个 PR 中。相互独立的功能、修复或重构必须拆分为不同的 PR。

- 沿用周围代码的风格，并使用 rustfmt 格式化 Rust 代码。
- **Rust 单元测试必须与实现分文件存放。** 实现文件中只保留测试模块声明，例如 `#[cfg(test)] mod tests;`。单元测试放在 `src/` 下的 `tests.rs`、`*_tests.rs` 或 `tests/` 子目录中，集成测试放在 crate 根目录的 `tests/` 中。
- 每个 `.rs`、`.js`、`.mjs` 和 `.ts` 文件最多 800 行。Rust 测试文件最多 900 行。
- 用注释说明仅凭代码难以看出的决策理由。全仓库含注释的行数不得超过非空源码总行数的 0.5%，检查脚本识别出的版权、许可和来源声明除外。
- crate 之间、模块之间均不得循环依赖。CLI 和 GUI 通过 `jarvix-transport` 调用运行时。`jarvix-core` 和 `jarvix-session` 禁止直接访问文件、网络、进程和运行环境。

提交 PR 前，请在仓库根目录运行 `node scripts/check.mjs`，确保本地规范检查通过。需要在本地运行完整检查时，执行 `node scripts/check.mjs --group full`。

待 [GitHub Actions](.github/workflows/ci.yml) 的必需检查全部通过后再合并。Clippy 警告视为错误。

## 基准测试

按改动范围运行对应的 Criterion 基准测试组。完整套件包含 4 个 Cargo 目标、20 个场景。

| Crate | 目标 | 测试组与输入 |
| --- | --- | --- |
| `jarvix-core` | `conversation` | `context_tokens`（10、1,000、10,000 条消息），`single_turn`（10、10,000 条历史消息，使用固定的模型回复） |
| `jarvix-session` | `history` | `history_read`（10、1,000、10,000 条消息，每条文本 256 字节），`history_append`（加载 10 或 10,000 条历史消息后首次追加一条，计入可能的扩容开销） |
| `jarvix-runtime` | `session_store` | `session_restore`（预热文件缓存后恢复 1、10、100 MB 的 JSONL 文件），`session_list`（100、1,000 个已建立索引的会话） |
| `jarvix-cli` | `transcript` | `markdown_render`（普通文本、代码块、长文本），`stream_update`（在 1 或 256 个段落后追加一个文本片段并重绘）。两组均使用 100 × 30 的内存终端。 |

在仓库根目录运行以下命令可测量全部场景。追加 `-- --test` 可将每个场景执行一次，快速验证能否正常运行。

```sh
cargo bench --workspace --locked --bench conversation --bench history --bench session_store --bench transcript
```

对比单组性能时，在基准版本上执行第一条命令，改动后执行第二条。两次测量使用相同的基准测试代码、机器、Rust 工具链和 Cargo 构建目录。

```sh
cargo bench --locked -p jarvix-session --bench history -- history_read --save-baseline before
cargo bench --locked -p jarvix-session --bench history -- history_read --baseline before
```

优先复用已有场景。新增性能敏感路径或发现可复现的性能回退时，若现有场景未覆盖，请在对应 crate 的 `benches/` 目录下补充用例。使用固定输入，在计时循环外验证结果，每次迭代前重置可变状态。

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
| **Performance** | 仅当改动不涉及性能敏感路径时，才可填 `None`。所有 `perf` 类型的 PR 都须提供实测数据。 |
| **Breaking Changes** | PR 标题含 `!` 时，说明影响和迁移步骤。否则填 `None`。 |

请在 **Performance** 中写明测试负载、执行命令或手动测量步骤，以及相同条件下改动前后的结果。注明单位（如延迟用 ms，峰值内存用 MiB）。新增路径可提供初始基线。基准测试未覆盖的场景可提供可复现的手动测量结果。

使用 squash 方式合并 PR，并将 PR 标题用作合并提交的标题。
