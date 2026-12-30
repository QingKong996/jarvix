<h1 align="center">Jarvix</h1>

<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a></p>

<p align="center"><strong>An attempt to build a real-life JARVIS.</strong></p>

<p align="center">
  Jarvix is an experimental, always-on AI agent exploring new paradigms of human–AI interaction.
  It aims to minimize complexity and friction while striking a balance between alignment with human intent and the freedom to explore.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/QingKong996/jarvix" alt="MIT license"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/core-Rust-b7410e?logo=rust&amp;logoColor=white" alt="Rust core"></a>
  <a href="sdk/"><img src="https://img.shields.io/badge/SDK-TypeScript-3178c6?logo=typescript&amp;logoColor=white" alt="TypeScript SDK"></a>
  <a href="#quick-start"><img src="https://img.shields.io/badge/clients-GUI%20%2B%20CLI-6652c6" alt="GUI and CLI"></a>
</p>

<p align="center">
  <a href="https://github.com/QingKong996/jarvix/actions/workflows/ci.yml"><img src="https://github.com/QingKong996/jarvix/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI"></a>
  <a href="https://github.com/QingKong996/jarvix/commits/master/"><img src="https://img.shields.io/github/commit-activity/t/QingKong996/jarvix?label=commits" alt="Total commits"></a>
  <a href="https://github.com/QingKong996/jarvix/commits/master/"><img src="https://img.shields.io/github/last-commit/QingKong996/jarvix" alt="Last commit"></a>
  <a href="https://github.com/QingKong996/jarvix/graphs/contributors"><img src="https://img.shields.io/github/contributors/QingKong996/jarvix" alt="Contributors"></a>
</p>

## Vision

We want Jarvix to be a general-purpose assistant you can turn to at any hour. Working with it should feel simple, wherever it runs and whichever agent harness it uses. Your intent should guide Jarvix while leaving it room to explore. The details should stay out of sight unless you want to check what Jarvix is doing.

Today, Jarvix runs locally through a desktop app or CLI. We plan to build our own harness into Jarvix and let you manage and control third-party harnesses. We also want to make it quick to deploy Jarvix to the cloud so you can run it remotely and interact with it from your local terminal.

## Quick Start

For local development, install Rust 1.97 or later with `rustfmt` and `clippy`, plus Node.js 22 and npm. On Ubuntu, desktop builds and workspace checks also require `libgtk-4-dev`, `clang`, and `pkg-config`.

Clone the repository and install the TypeScript SDK dependencies.

```sh
git clone https://github.com/QingKong996/jarvix.git
cd jarvix
npm ci --prefix sdk --ignore-scripts
```

Run either client from the repository root.

### Desktop

```sh
cargo run --locked -p jarvix-gui
```

### CLI

```sh
cargo run --locked -p jarvix-cli
```

### Checks

Before opening a pull request, run the local checks from the repository root.

```sh
node scripts/check.mjs
```

By default, the [check script](scripts/check.mjs) validates commit titles, comment limits, architecture rules, and Rust formatting. To run the full suite locally, use `node scripts/check.mjs --group full`. All required [GitHub Actions checks](.github/workflows/ci.yml) must pass before merging.

## TypeScript SDK

The [TypeScript SDK](sdk/) lets Node.js applications manage local sessions, send messages, and stream replies. [`launch({ cwd })`](sdk/node.ts) starts `jarvix app-server` in the specified directory and returns a session with a typed [client](sdk/generated.ts).

By default, `launch` looks for `jarvix` on your `PATH`. To use a local build, pass the absolute path to the CLI binary as `executable`.

After changing the Rust RPC protocol, run `node scripts/generate-protocol.mjs` to regenerate the client and [JSON schema](sdk/protocol.schema.json). Run `node scripts/test-sdk.mjs` to build the CLI and run the [SDK tests](sdk/tests/).

## Acknowledgments

When designing Jarvix, we drew on some of the principles behind OpenAI Codex, DeepSeek Harness, Magpie, OpenCode, Pi, and Alma.

## License

Jarvix is licensed under the [MIT License](LICENSE). See the [third-party notices](THIRD_PARTY_LICENSES) for code adapted from OpenAI Codex.
