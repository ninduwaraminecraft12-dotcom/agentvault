import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { AgentVaultEngine, DEFAULT_WASM_PATH, VaultWorkspace } from './index.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..');
const CLI_BIN = path.join(REPO_ROOT, 'bin', 'agentvault.mjs');
const MCP_BIN = path.join(REPO_ROOT, 'bin', 'agentvault-mcp.mjs');

const results = [];

async function test(name, fn) {
  const t0 = performance.now();
  try {
    await fn();
    const ms = (performance.now() - t0).toFixed(1);
    results.push({ name, passed: true, ms });
    console.log(`  [PASS] ${name} (${ms} ms)`);
  } catch (err) {
    const ms = (performance.now() - t0).toFixed(1);
    results.push({ name, passed: false, ms, err });
    console.error(`  [FAIL] ${name} (${ms} ms): ${err.stack || err.message}`);
  }
}

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), `agentvault-${prefix}-`));
}

console.log('=== AgentVault End-to-End Verification Suite (WASM + CLI + Sync + MCP) ===\n');

const engine = AgentVaultEngine.loadSync(DEFAULT_WASM_PATH);

await test('1. Zero-import WASM binary & FIPS 180-4 SHA-256 NIST vectors', () => {
  assert.equal(engine.importsCount, 0, 'WASM module must have zero host/WASI imports');
  const wasmStat = fs.statSync(DEFAULT_WASM_PATH);
  assert.ok(wasmStat.size > 10_000 && wasmStat.size < 250_000, `Unexpected WASM size: ${wasmStat.size}`);

  assert.equal(
    engine.sha256Hex(''),
    'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'
  );
  assert.equal(
    engine.sha256Hex('abc'),
    'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
  );
  assert.equal(
    engine.sha256Hex('abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq'),
    '248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1'
  );
});

await test('2. Content-addressed deduplication & multi-agent handoff model', () => {
  let { vault } = engine.createVault({
    project_name: 'nebula-api',
    description: 'Zero-trust edge gateway',
    now_iso: '2026-04-01T10:00:00Z',
  });

  // Claude Code records a rule and a pitfall
  const r1 = engine.remember({
    vault,
    kind: 'rule',
    title: 'Never use unwrap() on incoming JWT headers',
    body: 'Return AuthError::MalformedHeader from parse_bearer_token instead of panicking.',
    author_agent: 'Claude Code',
    files: ['src\\auth\\jwt.rs'],
    tags: ['#Security', 'JWT'],
    now_iso: '2026-04-01T10:05:00Z',
  });
  assert.equal(r1.created, true);
  assert.equal(r1.entry.author_agent, 'claude-code');
  assert.deepEqual(r1.entry.files, ['src/auth/jwt.rs']);
  assert.ok(r1.entry.id.startsWith('rul-'));
  vault = r1.vault;

  // Re-recording identical memory deduplicates via SHA-256
  const r1Dup = engine.remember({
    vault,
    kind: 'rule',
    title: 'Never use unwrap() on incoming JWT headers',
    body: 'Return AuthError::MalformedHeader from parse_bearer_token instead of panicking.',
    author_agent: 'antigravity',
    files: ['./src/auth/jwt.rs'],
    tags: ['jwt', 'security'],
    now_iso: '2026-04-01T10:06:00Z',
  });
  assert.equal(r1Dup.created, false, 'Identical content should deduplicate by SHA-256');
  assert.equal(r1Dup.entry.id, r1.entry.id);
  assert.equal(r1Dup.vault.entries.length, 1);
  vault = r1Dup.vault;

  // Pitfall discovery
  const pit = engine.remember({
    vault,
    kind: 'pitfall',
    title: 'Windows Smart App Control blocks unsigned local .exe test binaries',
    body: 'Do not run cargo test on SAC-enforced Windows hosts (os error 4551); test via wasm32 + Node.js.',
    rationale: 'Windows policy blocks unsigned binaries outside signed installers.',
    author_agent: 'antigravity',
    files: ['Cargo.toml', 'js/e2e_verify.mjs'],
    tags: ['windows', 'wasm', 'testing'],
    now_iso: '2026-04-01T10:10:00Z',
  });
  assert.equal(pit.created, true);
  vault = pit.vault;

  // Cross-agent handoff from claude-code -> antigravity
  const ho = engine.handoff({
    vault,
    author_agent: 'claude-code',
    target_agent: 'antigravity',
    summary: 'Implemented Ed25519 token verification in src/auth/jwt.rs; rate-limiter middleware next.',
    touched_files: ['src/auth/jwt.rs', 'src/middleware/mod.rs'],
    blockers: ['Redis test container port 6379 unavailable in offline sandbox'],
    next_actions: ['Implement in-memory token bucket fallback in src/middleware/ratelimit.rs'],
    now_iso: '2026-04-01T10:20:00Z',
  });
  assert.equal(ho.created, true);
  assert.equal(ho.entry.kind, 'handoff');
  assert.equal(ho.entry.target_agent, 'antigravity');
  vault = ho.vault;

  const stats = engine.status({ vault });
  assert.equal(stats.total_entries, 3);
  assert.equal(stats.active_entries, 3);
  assert.equal(stats.latest_handoff.id, ho.entry.id);
  assert.deepEqual(stats.active_blockers, ['Redis test container port 6379 unavailable in offline sandbox']);
});

await test('3. BM25 + tag + file-path recall & strict token-budget enforcement', () => {
  let { vault } = engine.createVault({ project_name: 'search-bench' });

  const seeds = [
    {
      kind: 'pitfall',
      title: 'SQLite SQLITE_BUSY under concurrent WAL writers',
      body: 'Set busy_timeout = 5000ms and BEGIN IMMEDIATE on write transactions in storage/sqlite.rs.',
      files: ['src/storage/sqlite.rs'],
      tags: ['sqlite', 'concurrency', 'database'],
    },
    {
      kind: 'decision',
      title: 'Use pure-Rust BM25 with token-budget knapsack packing',
      body: 'Avoid external vector DB servers; score identifiers, snake_case, camelCase, and file paths locally.',
      files: ['crates/agentvault-core/src/bm25.rs'],
      tags: ['bm25', 'search', 'tokens'],
    },
    {
      kind: 'rule',
      title: 'Preserve user markdown outside AGENTVAULT HTML comment fences',
      body: 'compile_sync_files must never overwrite human notes above or below AGENTVAULT markers.',
      files: ['crates/agentvault-core/src/sync.rs'],
      tags: ['sync', 'agents.md', 'claude.md'],
    },
    {
      kind: 'task',
      title: 'Add stdio Content-Length framing support to MCP server',
      body: 'Support both newline-delimited JSON-RPC and Content-Length headers for broad IDE compatibility.',
      files: ['crates/agentvault-cli/src/main.rs', 'bin/agentvault-mcp.mjs'],
      tags: ['mcp', 'jsonrpc'],
    },
  ];

  for (const s of seeds) {
    vault = engine.remember({ vault, author_agent: 'codex', ...s }).vault;
  }

  // Targeted query for SQLite WAL should rank the SQLite pitfall #1
  const sqliteRecall = engine.recall({
    vault,
    query: 'SQLITE_BUSY concurrent WAL transactions',
    budget_tokens: 1000,
  });
  assert.ok(sqliteRecall.hits.length >= 1);
  assert.ok(sqliteRecall.hits[0].entry.title.includes('SQLite'));
  assert.ok(sqliteRecall.used_tokens <= sqliteRecall.budget_tokens);

  // File-path context boost even with generic query
  const fileBoosted = engine.recall({
    vault,
    query: 'markers',
    files: ['crates/agentvault-core/src/sync.rs'],
    budget_tokens: 1000,
  });
  assert.equal(fileBoosted.hits[0].entry.files[0], 'crates/agentvault-core/src/sync.rs');
  assert.ok(fileBoosted.hits[0].matched_files.includes('crates/agentvault-core/src/sync.rs'));

  // Strict token-budget enforcement across tight budgets
  for (const tightBudget of [60, 110, 180, 350]) {
    const res = engine.recall({
      vault,
      query: '',
      budget_tokens: tightBudget,
    });
    assert.ok(
      res.used_tokens <= tightBudget,
      `used_tokens (${res.used_tokens}) exceeded budget (${tightBudget})`
    );
    if (tightBudget === 110) {
      assert.ok(res.omitted_due_to_budget >= 1, 'Tight budget must omit overflow memories cleanly');
    }
  }
});

await test('4. Universal instruction sync & fence preservation (AGENTS.md, CLAUDE.md, .cursorrules, HANDOFF.md)', () => {
  const tmp = makeTempDir('sync');
  try {
    const ws = new VaultWorkspace(tmp, engine);
    ws.init({ name: 'acme-payments', description: 'Stripe + Ledger reconciliation service' });

    // Pre-populate custom human notes in AGENTS.md outside the fence
    const customHeader = '# Team Human Notes\nKeep deployment scripts in `infra/`.\n\n';
    const customFooter = '\n## Local Dev Contacts\nAsk @platform-team for staging keys.\n';
    fs.writeFileSync(
      path.join(tmp, 'AGENTS.md'),
      `${customHeader}<!-- AGENTVAULT:START -->\nold stale content\n<!-- AGENTVAULT:END -->${customFooter}`,
      'utf8'
    );

    ws.remember({
      kind: 'rule',
      title: 'Idempotency keys required on all POST /charges mutations',
      body: 'Every outbound payment call must attach deterministic SHA-256 idempotency key.',
      author_agent: 'cursor',
      files: ['src/payments/charge.ts'],
      tags: ['payments', 'idempotency'],
    });
    ws.remember({
      kind: 'pitfall',
      title: 'Floating-point currency rounding drift',
      body: 'Never store USD amounts in IEEE-754 number; always use integer minor units (cents).',
      author_agent: 'claude-code',
      files: ['src/payments/money.ts'],
    });
    ws.handoff({
      author_agent: 'claude-code',
      target_agent: 'antigravity',
      summary: 'Completed integer cents migration in money.ts; webhook signature verifier remains.',
      touched_files: ['src/payments/money.ts'],
      blockers: ['Webhook replay fixture uses deprecated v1 header'],
      next_actions: ['Update test fixture signature in tests/webhooks.test.ts'],
      auto_sync: true,
    });

    for (const fname of ['AGENTS.md', 'CLAUDE.md', '.cursorrules', 'HANDOFF.md']) {
      assert.ok(fs.existsSync(path.join(tmp, fname)), `Expected ${fname} to be generated`);
    }

    const agentsMd = fs.readFileSync(path.join(tmp, 'AGENTS.md'), 'utf8');
    assert.ok(agentsMd.includes('# Team Human Notes'), 'Human header before fence must be preserved');
    assert.ok(agentsMd.includes('Ask @platform-team for staging keys.'), 'Human footer after fence must be preserved');
    assert.ok(!agentsMd.includes('old stale content'), 'Stale fenced block must be replaced');
    assert.ok(agentsMd.includes('Floating-point currency rounding drift'));
    assert.ok(agentsMd.includes('`claude-code` -> `antigravity`'));

    const cursorrules = fs.readFileSync(path.join(tmp, '.cursorrules'), 'utf8');
    assert.ok(cursorrules.includes('[RULES — ALWAYS ENFORCE]'));
    assert.ok(cursorrules.includes('[PITFALLS — NEVER REPEAT]'));
    assert.ok(cursorrules.includes('Idempotency keys required'));
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

await test('5. CLI commands E2E (init, remember, handoff, recall, sync, status)', () => {
  const tmp = makeTempDir('cli');
  try {
    const runCli = (args) =>
      execFileSync(process.execPath, [CLI_BIN, ...args, '--dir', tmp], {
        encoding: 'utf8',
      });

    const initJson = JSON.parse(runCli(['init', '--name', 'cli-e2e-repo', '--json']));
    assert.equal(initJson.project_name, 'cli-e2e-repo');

    const remJson = JSON.parse(
      runCli([
        'remember',
        '--kind',
        'decision',
        '--agent',
        'codex',
        '--title',
        'Zero external crates architecture',
        '--body',
        'Implement JSON, SHA-256, BM25, and MCP directly on Rust std.',
        '--files',
        'crates/agentvault-core/src/lib.rs',
        '--tags',
        'rust,wasm',
        '--json',
      ])
    );
    assert.equal(remJson.created, true);

    const taskJson = JSON.parse(
      runCli([
        'remember',
        '--kind',
        'task',
        '--agent',
        'codex',
        '--title',
        'Verify MCP stdio transport',
        '--body',
        'Spawn child process and run tools/call.',
        '--json',
      ])
    );

    const hoJson = JSON.parse(
      runCli([
        'handoff',
        '--from',
        'codex',
        '--to',
        'claude-code',
        '--summary',
        'Core crate verified; ready for final docs.',
        '--files',
        'README.md',
        '--next',
        'Publish release tag',
        '--json',
      ])
    );
    assert.equal(hoJson.created, true);
    assert.equal(hoJson.synced_files.length, 4);

    const recallJson = JSON.parse(runCli(['recall', 'SHA-256 BM25 std', '--budget', '500', '--json']));
    assert.ok(recallJson.hits.length >= 1);
    assert.ok(recallJson.used_tokens <= 500);

    // Complete task and verify status counts
    const statusJson = JSON.parse(runCli(['status', '--complete', taskJson.entry.id, '--json']));
    assert.equal(statusJson.completed_entries, 1);
    assert.equal(statusJson.active_entries, 2);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

await test('6. HTTP Web Dashboard Server E2E (/ + /api/status + /api/recall)', async () => {
  const tmp = makeTempDir('http');
  const child = spawn(process.execPath, [CLI_BIN, 'serve', '--port', '0', '--dir', tmp], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  try {
    const baseUrl = await new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error('Timed out waiting for dashboard server')), 5000);
      let out = '';
      child.stdout.on('data', (chunk) => {
        out += chunk.toString('utf8');
        const m = /listening on (http:\/\/127\.0\.0\.1:\d+)/.exec(out);
        if (m) {
          clearTimeout(timeout);
          resolve(m[1]);
        }
      });
      child.on('exit', (code) => {
        clearTimeout(timeout);
        reject(new Error(`Server exited early with code ${code}`));
      });
    });

    const htmlRes = await fetch(`${baseUrl}/`);
    assert.equal(htmlRes.status, 200);
    const html = await htmlRes.text();
    assert.ok(html.includes('AgentVault'));

    const postRem = await fetch(`${baseUrl}/api/remember`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        kind: 'pitfall',
        author_agent: 'antigravity',
        title: 'CORS preflight header missing on custom port',
        body: 'Always include Access-Control-Allow-Origin on local API endpoints.',
      }),
    });
    assert.equal(postRem.status, 200);

    const recallRes = await fetch(`${baseUrl}/api/recall?q=CORS&budget=600`);
    const recallData = await recallRes.json();
    assert.equal(recallData.hits.length, 1);
    assert.ok(recallData.used_tokens <= 600);
  } finally {
    child.kill();
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

await test('7. Child-process stdio MCP JSON-RPC 2.0 Server handshake & cross-agent tool calls', async () => {
  const tmp = makeTempDir('mcp');
  const child = spawn(process.execPath, [MCP_BIN, '--dir', tmp], {
    stdio: ['pipe', 'pipe', 'pipe'],
  });

  try {
    let stdoutBuf = '';
    const pending = new Map();

    child.stdout.on('data', (chunk) => {
      stdoutBuf += chunk.toString('utf8');
      let nl;
      while ((nl = stdoutBuf.indexOf('\n')) !== -1) {
        const line = stdoutBuf.slice(0, nl).trim();
        stdoutBuf = stdoutBuf.slice(nl + 1);
        if (!line) continue;
        const msg = JSON.parse(line);
        if (msg.id !== undefined && pending.has(msg.id)) {
          const { resolve } = pending.get(msg.id);
          pending.delete(msg.id);
          resolve(msg);
        }
      }
    });

    const sendRpc = (id, method, params = {}) =>
      new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          pending.delete(id);
          reject(new Error(`MCP request ${method} (id=${id}) timed out`));
        }, 5000);
        pending.set(id, {
          resolve: (val) => {
            clearTimeout(timer);
            resolve(val);
          },
        });
        child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
      });

    // 1) initialize handshake
    const initResp = await sendRpc(1, 'initialize', {
      protocolVersion: '2024-11-05',
      capabilities: {},
      clientInfo: { name: 'claude-code-test', version: '1.0.0' },
    });
    assert.equal(initResp.result.protocolVersion, '2024-11-05');
    assert.equal(initResp.result.serverInfo.name, 'agentvault');

    // Send initialized notification (no response expected)
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' })}\n`);

    // 2) tools/list
    const listResp = await sendRpc(2, 'tools/list');
    const toolNames = listResp.result.tools.map((t) => t.name).sort();
    assert.deepEqual(toolNames, [
      'vault_handoff',
      'vault_recall',
      'vault_remember',
      'vault_status',
      'vault_sync',
    ]);

    // 3) vault_remember from Agent 1 (claude-code)
    const remResp = await sendRpc(3, 'tools/call', {
      name: 'vault_remember',
      arguments: {
        kind: 'pitfall',
        author_agent: 'claude-code',
        title: 'PowerShell 5.1 rejects && token chaining',
        body: 'Use semicolon statement separators and check $LASTEXITCODE explicitly in Windows PowerShell 5.1.',
        rationale: '&& was only added in PowerShell 7+.',
        files: ['scripts/build.ps1'],
        tags: ['powershell', 'windows'],
      },
    });
    assert.equal(remResp.result.isError, false);
    assert.equal(remResp.result.structuredContent.created, true);

    // 4) vault_handoff from claude-code -> antigravity (auto_sync: true)
    const hoResp = await sendRpc(4, 'tools/call', {
      name: 'vault_handoff',
      arguments: {
        author_agent: 'claude-code',
        target_agent: 'antigravity',
        summary: 'Finished core MCP tools; ready for antigravity E2E verification.',
        touched_files: ['crates/agentvault-core/src/mcp.rs'],
        blockers: [],
        next_actions: ['Run npm test and commit clean workspace'],
      },
    });
    assert.equal(hoResp.result.isError, false);
    assert.equal(hoResp.result.structuredContent.synced_files.length, 4);

    // 5) vault_recall from Agent 2 (antigravity)
    const recallResp = await sendRpc(5, 'tools/call', {
      name: 'vault_recall',
      arguments: {
        query: 'PowerShell && chaining Windows',
        budget_tokens: 400,
        agent: 'antigravity',
      },
    });
    assert.equal(recallResp.result.isError, false);
    assert.ok(recallResp.result.structuredContent.hits.length >= 1);
    assert.ok(recallResp.result.structuredContent.used_tokens <= 400);
    assert.ok(recallResp.result.content[0].text.includes('PowerShell 5.1 rejects && token chaining'));

    // 6) vault_status
    const statusResp = await sendRpc(6, 'tools/call', {
      name: 'vault_status',
      arguments: {},
    });
    assert.equal(statusResp.result.isError, false);
    assert.equal(statusResp.result.structuredContent.active_entries, 2);

    // Verify files persisted on disk by the MCP server
    assert.ok(fs.existsSync(path.join(tmp, '.agentvault', 'vault.json')));
    assert.ok(fs.existsSync(path.join(tmp, 'AGENTS.md')));
    assert.ok(fs.existsSync(path.join(tmp, 'CLAUDE.md')));
    assert.ok(fs.existsSync(path.join(tmp, '.cursorrules')));
    assert.ok(fs.existsSync(path.join(tmp, 'HANDOFF.md')));
  } finally {
    child.stdin.end();
    child.kill();
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

const failed = results.filter((r) => !r.passed);
console.log(`\n=== Summary: ${results.length - failed.length}/${results.length} test suites passed ===`);
if (failed.length > 0) {
  process.exit(1);
}
