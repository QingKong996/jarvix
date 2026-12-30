<h1 align="center">Jarvix</h1>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong></p>

<p align="center"><strong>尝试打造一个现实世界中的贾维斯(JARVIS)。</strong></p>

<p align="center">
  Jarvix 是一个实验性的全天候 AI Agent，旨在探索人与 AI 交互的新范式。我们希望尽可能简化交互、减少摩擦，让 Agent 在遵循人类意图的同时，也有自由探索的空间。
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/QingKong996/jarvix" alt="MIT 许可证"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/core-Rust-b7410e?logo=rust&amp;logoColor=white" alt="Rust 核心"></a>
  <a href="sdk/"><img src="https://img.shields.io/badge/SDK-TypeScript-3178c6?logo=typescript&amp;logoColor=white" alt="TypeScript SDK"></a>
  <a href="#快速开始"><img src="https://img.shields.io/badge/clients-GUI%20%2B%20CLI-6652c6" alt="图形界面和命令行"></a>
</p>

<p align="center">
  <a href="https://github.com/QingKong996/jarvix/actions/workflows/ci.yml"><img src="https://github.com/QingKong996/jarvix/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI"></a>
  <a href="https://github.com/QingKong996/jarvix/commits/master/"><img src="https://img.shields.io/github/commit-activity/t/QingKong996/jarvix?label=commits" alt="提交总数"></a>
  <a href="https://github.com/QingKong996/jarvix/commits/master/"><img src="https://img.shields.io/github/last-commit/QingKong996/jarvix" alt="最近提交"></a>
  <a href="https://github.com/QingKong996/jarvix/graphs/contributors"><img src="https://img.shields.io/github/contributors/QingKong996/jarvix" alt="贡献者"></a>
</p>

## 愿景

我们希望 Jarvix 成为一位随时待命的通用助手。无论它在哪里运行、使用哪种 Agent Harness，你都能以同样简单的方式与它交互。你为 Jarvix 指明方向，它可以自行探索实现目标的途径。Jarvix 应当尽可能隐藏内部实现和运行细节，同时让你在需要时能查看它正在做什么。

目前，Jarvix 在本地运行，提供桌面应用（GUI）和命令行界面（CLI）。我们计划在 Jarvix 中内置一套自主开发的 Agent Harness，并支持管理和控制第三方 Harness。未来，我们希望你能将 Jarvix 快速部署到云端，通过本地终端与远程运行的 Agent 交互。

## 快速开始

本地开发需要安装 Rust 1.97 或更高版本（含 `rustfmt` 和 `clippy`）、Node.js 22 和 npm。在 Ubuntu 上，构建桌面应用和运行工作区检查还需要安装 `libgtk-4-dev`、`clang` 和 `pkg-config`。

克隆仓库并安装 TypeScript SDK 的依赖。

```sh
git clone https://github.com/QingKong996/jarvix.git
cd jarvix
npm ci --prefix sdk --ignore-scripts
```

在仓库根目录下，选择以下任一方式启动客户端。

### 桌面端

```sh
cargo run --locked -p jarvix-gui
```

### 命令行

```sh
cargo run --locked -p jarvix-cli
```

### 检查

提交 PR 前，请在仓库根目录运行本地检查。

```sh
node scripts/check.mjs
```

[检查脚本](scripts/check.mjs) 默认检查提交标题、注释比例、架构规范和 Rust 格式。需要在本地运行完整检查时，执行 `node scripts/check.mjs --group full`。待 [GitHub Actions](.github/workflows/ci.yml) 的必需检查全部通过后再合并。

## TypeScript SDK

通过 [TypeScript SDK](sdk/)，Node.js 应用可以管理本地会话、发送消息并流式接收回复。[`launch({ cwd })`](sdk/node.ts) 会在指定目录启动 `jarvix app-server`，返回的会话中包含一个带有类型定义的[客户端](sdk/generated.ts)。

默认情况下，`launch` 会在 `PATH` 中查找 `jarvix`。要使用本地构建的版本，请将 CLI 可执行文件的绝对路径传给 `executable` 参数。

修改 Rust RPC 协议后，运行 `node scripts/generate-protocol.mjs` 重新生成客户端和 [JSON Schema](sdk/protocol.schema.json)。运行 `node scripts/test-sdk.mjs` 可构建 CLI 并执行 [SDK 测试](sdk/tests/)。

## 致谢

在设计 Jarvix 时，我们参考了 OpenAI Codex、DeepSeek Harness、Magpie、OpenCode、Pi 和 Alma 的部分设计理念。

## 许可证

Jarvix 采用 [MIT 许可证](LICENSE)。有关改编自 OpenAI Codex 的代码，请参阅[第三方声明](THIRD_PARTY_LICENSES)。
