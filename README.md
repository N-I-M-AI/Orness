<h1 align="center">
  <img src="docs/orness.svg" width="100%" alt="ORNESS — A local-first coding agent for your terminal">
</h1>

<p align="center">
  <a href="https://github.com/N-I-M-AI/Orness/actions/workflows/ci.yml"><img src="https://github.com/N-I-M-AI/Orness/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-1.85%2B-ffb68a?style=flat-square" alt="Rust 1.85 or later"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache_2.0-b5a2ff?style=flat-square" alt="Apache 2.0 license"></a>
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#from-failing-test-to-reviewed-patch">Walkthrough</a> ·
  <a href="#models-and-providers">Models</a> ·
  <a href="#local-benchmark">Benchmark</a> ·
  <a href="CONTRIBUTING.md">Contribute</a>
</p>

**Give a local model a failing test, then inspect the patch in your terminal.** ORNESS can trace code across files, propose a plan, make edits with your approval, and rerun the test. With a local inference server, you can do all of this without a cloud API key.

Built in Rust for [NIM AI](https://huggingface.co/NIM-AI) coding models, ORNESS works within a **4,096-token context window** by default. It uses Tree-sitter to find relevant definitions, prioritizes implementation files, and compacts older turns as the conversation grows.

## Quickstart

Install [Rust 1.85 or later](https://rustup.rs/) and Git, then run the following from your terminal on macOS, Linux, or Windows.

```sh
git clone https://github.com/N-I-M-AI/Orness.git
cd Orness
cargo install --locked --path crates/orness-cli
orness --provider mock --no-mcp --no-memory
```

This opens the terminal UI with **simulated responses**. Try `/help`, `/tools`, and `/context`, then type `/exit`. No inference server or model download is required for this demo.

For a real session, start [Ollama](https://ollama.com/) with a model installed. Run these commands from the repository you want to explore.

```sh
orness doctor
orness models
orness --model nim-2-coder --plan "Trace the CLI entry point and identify where flags are validated."
```

Replace `nim-2-coder` with a tag from `orness models` if you use another model. Run `orness` for the interactive UI or `orness --no-tui` for a line-based session.

<details>
<summary>Install a model or use a prebuilt binary</summary>

ORNESS never downloads weights automatically. To install NIM-2 Coder 7B yourself with Ollama, allow about 4.7 GB for this quantized model.

```sh
ollama pull hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M
```

Check [GitHub Releases](https://github.com/N-I-M-AI/Orness/releases) for published binaries. If no release is listed, use the source install above. The [macOS and Linux installer](scripts/install.sh) and [Windows installer](scripts/install.ps1) verify downloaded archives against the release checksums. Preview the target and install location from a cloned repository with `bash scripts/install.sh --dry-run` or `.\scripts\install.ps1 -DryRun`.

</details>

## From failing test to reviewed patch

Suppose a Rust project fails a test for an empty shopping cart. Start with a read-only investigation, then let ORNESS try a fix in a trusted checkout.

```sh
# 1. Find the relevant code without changing files.
orness --plan "Trace how an empty cart reaches checkout. Which tests cover it?"

# 2. Run the failing test, attempt a patch, and rerun it within a bounded loop.
orness --permission-mode review --repair "cargo test empty_cart"

# 3. Review the working changes and check the full suite yourself.
orness --review working
git diff
cargo test
```

Substitute your own test command in step 2. Both `--plan` and `--review` are read-only. For a task without a failing test, try `orness --agent "Add a regression test for an empty cart"`.

| In an interactive session | What you can do |
| --- | --- |
| `/diff` · `/undo` | Inspect changes and undo an edit from this session. |
| `/context` · `/compact` | Check token usage and condense older messages. |
| `/resume latest` · `/memory status` | Pick up a local session and inspect project memory. |
| `/permissions read-only` · `/mcp tools` | Restrict actions and inspect tools from configured MCP servers. |

## Models and providers

The default provider is Ollama at `http://127.0.0.1:11434`. Built-in profiles cover **NIM-2 Coder 7B** and **NIM-3 Coder 30B MoE**. Use `orness profiles` to inspect them.

| Server | Provider flag | Default base URL |
| --- | --- | --- |
| Ollama | `--provider ollama` | `http://127.0.0.1:11434` |
| llama.cpp | `--provider llamacpp` | `http://127.0.0.1:8080/v1` |
| LM Studio | `--provider lmstudio` | `http://127.0.0.1:1234/v1` |
| vLLM | `--provider vllm` | `http://127.0.0.1:8000/v1` |

For another OpenAI-compatible server, use `--provider openai-compatible --openai-url <base-url>` and set `ORNESS_API_KEY` if required. See the [example configuration](orness.example.toml) for model routing, permissions, context budgets, and MCP servers. Put project-specific instructions in `ORNESS.md` at the repository root.

> [!IMPORTANT]
> **Your provider receives the prompts and code context you send it.** Choose a local endpoint to keep inference on your machine. ORNESS enforces application-level permissions. Commands and MCP servers run with your operating system privileges. Start with `--readonly --no-mcp --no-memory` when exploring unfamiliar code, and read the [security guide](SECURITY.md) before enabling tools.

## Local benchmark

How much can tools help a 7B model? In one run on an **Apple M2 with 16 GB of memory**, NIM-2 Coder 7B (`Q4_K_M`) passed **4 of 10 tasks with ORNESS** and **2 of 10 in a single prompt**. The two additional passes were a JavaScript shopping-cart fix and a Java interval-merging fix.

| Same model, 4,096-token window | Tasks passed | Mean time per task | Total tokens across all turns |
| --- | ---: | ---: | ---: |
| Single prompt | 2/10 | 34.7 s | 8,289 |
| ORNESS agent | 4/10 | 60.9 s | 91,426 |

The agent spent more time and tokens on repeated calls. Six tasks still failed or timed out. This small run used local Ollama inference with seed 42 and temperature 0.2. It measures this setup only.

Try the suite on your hardware. It covers Python, Java, JavaScript, TypeScript, and Rust. Missing toolchains are reported as skipped. The verifiers execute generated code in temporary directories, so use an environment you trust for running it.

```sh
orness eval list
orness --model nim-2-coder eval run --mode compare --seed 42 --task-timeout 180 --output results.json
```

## Contributing

Start with the [contributor guide](CONTRIBUTING.md) and [architecture overview](ARCHITECTURE.md). The deterministic test suite uses mock providers, temporary repositories, and local test servers. It requires no model weights.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

[Changelog](CHANGELOG.md) · [Roadmap](ROADMAP.md) · [Report a security issue](SECURITY.md) · [Apache 2.0 license](LICENSE)
