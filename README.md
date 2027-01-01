# AgentVault

[![CI](https://github.com/ninduwaraminecraft12-dotcom/agentvault/actions/workflows/ci.yml/badge.svg)](https://github.com/ninduwaraminecraft12-dotcom/agentvault/actions/workflows/ci.yml) [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE) ![Zero Dependencies](https://img.shields.io/badge/dependencies-zero%20(std%20only)-brightgreen.svg)

> **Git-friendly Cross-Agent Shared Memory, Token-Budgeted BM25 Recall, Universal Instruction Sync (`AGENTS.md` / `CLAUDE.md` / `.cursorrules`), and Model Context Protocol (MCP) Handoff Server.**
>
> Built in **100% pure Rust (`std` only — zero external crates)** and compiled to both a native CLI binary and a **zero-import WebAssembly core** (`wasm/agentvault.wasm`, **0 npm dependencies**).

---

## Why AgentVault?

Modern engineering teams don't use just one coding agent anymore — a single feature often spans **Claude Code**, **Google Antigravity (AGY)**, **Cursor**, **OpenAI Codex**, and **Gemini CLI**. Today, switching agents causes immediate **context amnesia**:

1. **Repeated Dead Ends**: Agent B wastes 20 minutes hitting the exact environment trap or API quirk Agent A already diagnosed.
2. **Fragmented Instruction Files**: `AGENTS.md`, `CLAUDE.md`, and `.cursorrules` drift out of sync or bloat past context limits.
3. **Dropped Session Batons**: Uncommitted assumptions, touched files, active blockers, and next steps vanish when one session ends and another begins.

**AgentVault** solves this with a deterministic, git-trackable memory ledger (`.agentvault/vault.json`) that every agent can query within a strict token budget via **MCP (`stdio`)** or **CLI**, while automatically compiling drop-in instruction files for agents without MCP configured.

---

## Architecture

```mermaid
flowchart LR
    subgraph Agents["AI Coding Agents"]
        CC["Claude Code"]
        AGY["Antigravity (AGY)"]
        CUR["Cursor"]
        CDX["Codex / Gemini CLI"]
    end

    subgraph Engine["AgentVault Pure-Rust Core (0 External Crates)"]
        MCP["JSON-RPC 2.0 MCP Server\n(stdio: newline & Content-Length)"]
        CLI["CLI & HTTP Dashboard\n(init / remember / handoff / recall / sync / serve)"]
        BM25["BM25 + Tag + File-Path Scorer\n& Strict Token-Budget Knapsack"]
        SHA["FIPS 180-4 SHA-256\nContent-Addressed Ledger"]
    end

    subgraph Repo["Git-Tracked Repository Files"]
        VJ[".agentvault/vault.json"]
        AMD["AGENTS.md"]
        CMD["CLAUDE.md"]
        CR[".cursorrules"]
        HMD["HANDOFF.md"]
    end

    CC & AGY & CUR & CDX <-->|"MCP Tools / CLI"| MCP & CLI
    MCP & CLI --> BM25 & SHA
    SHA <--> VJ
    VJ -->|"Non-destructive Fenced Sync"| AMD & CMD & CR & HMD
```

### Highlights

- **Zero External Dependencies (Rust & JS)**:
  - Custom RFC 8259 JSON parser & deterministic pretty-printer (`crates/agentvault-core/src/json.rs`)
  - Pure-Rust FIPS 180-4 SHA-256 content addressing (`crates/agentvault-core/src/sha256.rs`)
  - Identifier-aware (`snake_case`, `camelCase`, file path) **Okapi BM25** relevance engine with strict token-budget packing (`crates/agentvault-core/src/bm25.rs`)
  - Built-in JSON-RPC 2.0 **Model Context Protocol (MCP)** server supporting both newline-delimited stdio and `Content-Length` framing (`crates/agentvault-core/src/mcp.rs`)
- **Zero-Import WebAssembly Portability**: `wasm/agentvault.wasm` (~95 KB) requires **zero WASI or host imports**, running identically on Windows (even under strict Smart App Control policies), macOS, Linux, and browsers via Node.js >= 18.
- **Human-Safe Instruction Sync**: `agentvault sync` updates content inside `<!-- AGENTVAULT:START --> ... <!-- AGENTVAULT:END -->` HTML comment fences in `AGENTS.md`, `CLAUDE.md`, and `HANDOFF.md`, **preserving custom human documentation** above and below the fence.
- **Built-in Dark-Mode Dashboard**: Run `agentvault serve` to inspect active handoffs, filter memories by kind/agent, and test BM25 token-budgeted recall live in your browser.

---

## Quick Start

### 1. Run Immediately via Node.js + Zero-Import WASM (Cross-Platform)

```bash
# Initialize a vault in your repository
node bin/agentvault.mjs init --name my-service --description "Core billing API"

# Record a non-negotiable rule or pitfall discovered during debugging
node bin/agentvault.mjs remember \
  --kind pitfall \
  --agent claude-code \
  --title "SQLite SQLITE_BUSY under concurrent WAL writers" \
  --body "Always set busy_timeout = 5000ms and BEGIN IMMEDIATE on write transactions." \
  --files "src/db/sqlite.rs" \
  --tags "sqlite,concurrency"

# Record a cross-agent session handoff (automatically syncs AGENTS.md, CLAUDE.md, .cursorrules, HANDOFF.md)
node bin/agentvault.mjs handoff \
  --from claude-code \
  --to antigravity \
  --summary "Implemented WAL connection pool; migration runner tests remaining." \
  --files "src/db/sqlite.rs,src/db/pool.rs" \
  --blocker "Fixture DB schema v2 needs seed data" \
  --next "Add v2 migration test in tests/migrations.rs"

# Recall relevant context for a task within a strict 600-token budget
node bin/agentvault.mjs recall "SQLite WAL transaction timeout" --budget 600

# Launch the interactive dark-mode web dashboard on http://127.0.0.1:4747
node bin/agentvault.mjs serve --port 4747
```

### 2. Or Use the Native Rust Binary

```bash
cargo build --release
./target/release/agentvault status
```

---

## Connect Any Coding Agent via MCP

Add **AgentVault** to your MCP configuration (`claude_desktop_config.json`, `.mcp.json`, Cursor MCP settings, or Antigravity MCP config):

```json
{
  "mcpServers": {
    "agentvault": {
      "command": "node",
      "args": [
        "/absolute/path/to/agentvault/bin/agentvault-mcp.mjs",
        "--dir",
        "/absolute/path/to/your/project"
      ]
    }
  }
}
```

*(On Linux/macOS or signed environments, you can equivalently point `"command"` to the native `agentvault` binary with `"args": ["mcp", "--dir", "/path/to/project"]`.)*

### Exposed MCP Tools

| MCP Tool | Purpose |
| :--- | :--- |
| `vault_recall` | Query shared memory with Okapi BM25 + tag + active-file boosting within a strict `budget_tokens` ceiling. |
| `vault_remember` | Record or deduplicate a content-addressed `decision`, `pitfall`, `rule`, or `task` with `sha256` integrity. |
| `vault_handoff` | Checkpoint session progress (`author_agent` -> `target_agent`, `touched_files`, `blockers`, `next_actions`) & auto-sync docs. |
| `vault_sync` | Compile `AGENTS.md`, `CLAUDE.md`, `.cursorrules`, and `HANDOFF.md` while preserving user notes outside HTML fences. |
| `vault_status` | Inspect active entry counts by kind & agent, token footprint, active blockers, and latest session handoff. |

---

## Workspace Layout

```text
agentvault/
├── Cargo.toml                     # Rust workspace (release + size-optimized wasm-release profiles)
├── crates/
│   ├── agentvault-core/           # Pure-Rust engine (JSON, SHA-256, Vault model, BM25, Sync, MCP)
│   ├── agentvault-cli/            # Native CLI, embedded HTTP dashboard server & stdio MCP server
│   └── agentvault-wasm/           # Zero-import C-ABI WebAssembly bindings
├── wasm/
│   └── agentvault.wasm            # Precompiled zero-import WebAssembly binary
├── js/
│   ├── index.mjs                  # Zero-dependency Node.js WASM SDK & VaultWorkspace manager
│   └── e2e_verify.mjs             # Comprehensive E2E test suite (NIST SHA-256, BM25, Sync, CLI, HTTP, MCP)
├── bin/
│   ├── agentvault.mjs             # Cross-platform CLI powered by wasm/agentvault.wasm
│   └── agentvault-mcp.mjs         # Cross-platform stdio JSON-RPC 2.0 MCP server
└── web/
    └── index.html                 # Standalone dark-mode AgentVault dashboard UI
```

---

## Building & Running Tests

```bash
# Lint all workspace crates with zero warnings allowed
cargo clippy --workspace --all-targets -- -D warnings

# Build native CLI & zero-import WASM binary
cargo build --release
cargo build --target wasm32-unknown-unknown --profile wasm-release -p agentvault-wasm

# Run the full end-to-end verification suite (WASM, BM25 budgets, Sync fences, CLI, HTTP, stdio MCP)
npm test
```

## License

MIT — see [LICENSE](./LICENSE).
