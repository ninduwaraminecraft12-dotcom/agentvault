#!/usr/bin/env node
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { AgentVaultEngine, DEFAULT_SYNC_TARGETS, VaultWorkspace } from '../js/index.mjs';
import { startMcpStdioServer } from './agentvault-mcp.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WEB_HTML_PATH = path.resolve(__dirname, '..', 'web', 'index.html');

function printHelp() {
  console.log(`AgentVault v0.1.0 — Cross-Agent Shared Memory, BM25 Recall & Session Handoff Hub

USAGE:
  agentvault <COMMAND> [OPTIONS]

COMMANDS:
  init        Initialize .agentvault/vault.json in a project directory
  remember    Record a content-addressed decision, pitfall, rule, or task
  handoff     Record a cross-agent session handoff checkpoint & sync docs
  recall      Query shared memory with BM25 + file boosting under a token budget
  sync        Compile AGENTS.md, CLAUDE.md, .cursorrules, and HANDOFF.md
  status      Show vault statistics, active blockers, or update entry status
  serve       Launch the local dark-mode AgentVault web dashboard
  mcp         Run the stdio JSON-RPC 2.0 Model Context Protocol (MCP) server

GLOBAL OPTIONS:
  --dir <PATH>   Workspace root directory (defaults to current working directory)
  --json         Emit machine-readable JSON output
  -h, --help     Print help information
  -V, --version  Print version`);
}

function splitCsv(val) {
  return String(val || '')
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
}

function extractRootDir(args) {
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--dir' || args[i] === '-C') {
      if (!args[i + 1]) throw new Error('--dir requires a directory path');
      return args[i + 1];
    }
  }
  return process.cwd();
}

function getWorkspace(args) {
  const root = extractRootDir(args);
  return new VaultWorkspace(root, AgentVaultEngine.loadSync());
}

function runInit(args) {
  const ws = getWorkspace(args);
  let name;
  let description = '';
  let force = false;
  let sync = false;
  let jsonOut = false;

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--dir' || a === '-C') i++;
    else if (a === '--name' || a === '-n') name = args[++i];
    else if (a === '--description' || a === '-d') description = args[++i] || '';
    else if (a === '--force') force = true;
    else if (a === '--sync') sync = true;
    else if (a === '--json') jsonOut = true;
    else throw new Error(`unknown option '${a}' for init`);
  }

  const res = ws.init({ name, description, force, sync });
  if (jsonOut) {
    console.log(
      JSON.stringify(
        {
          project_name: res.vault.project_name,
          vault_path: res.vault_path,
          synced_files: res.synced_files,
        },
        null,
        2
      )
    );
  } else {
    console.log(`Initialized AgentVault \`${res.vault.project_name}\` at ${res.vault_path}`);
    if (res.synced_files.length) {
      console.log(`Synced instruction files: ${res.synced_files.join(', ')}`);
    }
  }
}

function runRemember(args) {
  const ws = getWorkspace(args);
  let kind = 'decision';
  let title = '';
  let body = '';
  let rationale = null;
  let author_agent = 'cli';
  const tags = [];
  const files = [];
  let pinned;
  let auto_sync = false;
  let jsonOut = false;

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--dir' || a === '-C') i++;
    else if (a === '--kind' || a === '-k') kind = args[++i];
    else if (a === '--title' || a === '-t') title = args[++i];
    else if (a === '--body' || a === '-b') body = args[++i];
    else if (a === '--rationale' || a === '-r') rationale = args[++i];
    else if (a === '--agent' || a === '--author' || a === '-a') author_agent = args[++i];
    else if (a === '--tags' || a === '--tag') tags.push(...splitCsv(args[++i]));
    else if (a === '--files' || a === '--file' || a === '-f') files.push(...splitCsv(args[++i]));
    else if (a === '--pin' || a === '--pinned') pinned = true;
    else if (a === '--sync') auto_sync = true;
    else if (a === '--json') jsonOut = true;
    else if (!a.startsWith('-') && !title) title = a;
    else throw new Error(`unknown option '${a}' for remember`);
  }

  const out = ws.remember({
    kind,
    title,
    body,
    rationale,
    author_agent,
    tags,
    files,
    pinned,
    auto_sync,
  });

  if (jsonOut) {
    console.log(
      JSON.stringify(
        {
          created: out.created,
          entry: out.entry,
          synced_files: out.synced_files,
        },
        null,
        2
      )
    );
  } else {
    const verb = out.created ? 'Recorded' : 'Updated';
    console.log(
      `${verb} ${out.entry.kind} \`${out.entry.id}\` (sha256: ${out.entry.sha256.slice(0, 12)}) — ${out.entry.title}`
    );
    if (out.synced_files.length) {
      console.log(`Synced: ${out.synced_files.join(', ')}`);
    }
  }
}

function runHandoff(args) {
  const ws = getWorkspace(args);
  let author_agent = 'cli';
  let target_agent = null;
  let summary = '';
  let title = null;
  const touched_files = [];
  const blockers = [];
  const next_actions = [];
  const tags = [];
  let auto_sync = true;
  let jsonOut = false;

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--dir' || a === '-C') i++;
    else if (a === '--from' || a === '--agent' || a === '--author') author_agent = args[++i];
    else if (a === '--to' || a === '--target') target_agent = args[++i];
    else if (a === '--summary' || a === '-s') summary = args[++i];
    else if (a === '--title' || a === '-t') title = args[++i];
    else if (a === '--files' || a === '--file' || a === '-f') touched_files.push(...splitCsv(args[++i]));
    else if (a === '--blocker' || a === '--blockers') blockers.push(args[++i]);
    else if (a === '--next' || a === '--next-action' || a === '--next-actions') next_actions.push(args[++i]);
    else if (a === '--tags' || a === '--tag') tags.push(...splitCsv(args[++i]));
    else if (a === '--no-sync') auto_sync = false;
    else if (a === '--sync') auto_sync = true;
    else if (a === '--json') jsonOut = true;
    else if (!a.startsWith('-') && !summary) summary = a;
    else throw new Error(`unknown option '${a}' for handoff`);
  }

  const out = ws.handoff({
    author_agent,
    target_agent,
    summary,
    title,
    touched_files,
    blockers,
    next_actions,
    tags,
    auto_sync,
  });

  if (jsonOut) {
    console.log(
      JSON.stringify(
        {
          created: out.created,
          entry: out.entry,
          synced_files: out.synced_files,
        },
        null,
        2
      )
    );
  } else {
    console.log(`Recorded session handoff \`${out.entry.id}\` by \`${out.entry.author_agent}\``);
    if (out.synced_files.length) {
      console.log(`Synced: ${out.synced_files.join(', ')}`);
    }
  }
}

function runRecall(args) {
  const ws = getWorkspace(args);
  const queryParts = [];
  let budget_tokens = 1200;
  const kinds = [];
  const files = [];
  let agent = null;
  let include_completed = false;
  let jsonOut = false;

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--dir' || a === '-C') i++;
    else if (a === '--query' || a === '-q') queryParts.push(args[++i]);
    else if (a === '--budget' || a === '-b') budget_tokens = Number(args[++i]);
    else if (a === '--kind' || a === '--kinds' || a === '-k') kinds.push(...splitCsv(args[++i]));
    else if (a === '--files' || a === '--file' || a === '-f') files.push(...splitCsv(args[++i]));
    else if (a === '--agent' || a === '-a') agent = args[++i];
    else if (a === '--include-completed') include_completed = true;
    else if (a === '--json') jsonOut = true;
    else if (!a.startsWith('-')) queryParts.push(a);
    else throw new Error(`unknown option '${a}' for recall`);
  }

  const res = ws.recall({
    query: queryParts.join(' '),
    budget_tokens,
    kinds,
    files,
    agent,
    include_completed,
  });

  if (jsonOut) {
    console.log(JSON.stringify(res, null, 2));
  } else if (!res.hits.length) {
    const vault = ws.loadOrCreateVaultObj();
    console.log(`No matching memories in \`${vault.project_name}\` within budget ${res.budget_tokens} tokens.`);
  } else {
    process.stdout.write(res.rendered_context);
    console.log(
      `_Budget: ${res.used_tokens}/${res.budget_tokens} tokens (${res.hits.length} packed, ${res.omitted_due_to_budget} omitted)_`
    );
  }
}

function runSync(args) {
  const ws = getWorkspace(args);
  const targets = [];
  let jsonOut = false;

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--dir' || a === '-C') i++;
    else if (a === '--targets' || a === '--target' || a === '-t') targets.push(...splitCsv(args[++i]));
    else if (a === '--json') jsonOut = true;
    else throw new Error(`unknown option '${a}' for sync`);
  }

  const out = ws.sync(targets.length ? targets : DEFAULT_SYNC_TARGETS);
  if (jsonOut) {
    console.log(JSON.stringify({ files: out.written, vault_digest: out.vault_digest }, null, 2));
  } else {
    console.log(`Synced ${out.written.length} cross-agent instruction files: ${out.written.join(', ')}`);
  }
}

function runStatus(args) {
  const ws = getWorkspace(args);
  let jsonOut = false;
  let completeId = null;

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--dir' || a === '-C') i++;
    else if (a === '--json') jsonOut = true;
    else if (a === '--complete') completeId = args[++i];
    else throw new Error(`unknown option '${a}' for status`);
  }

  if (completeId) {
    const updated = ws.updateStatus(completeId, 'completed');
    if (!jsonOut) {
      console.log(`Marked \`${updated.entry.id}\` as completed.`);
    }
  }

  const stats = ws.status();
  if (jsonOut) {
    console.log(JSON.stringify(stats, null, 2));
  } else {
    console.log(`AgentVault \`${stats.project_name}\` (digest: ${stats.vault_digest.slice(0, 12)})`);
    console.log(
      `Entries: ${stats.active_entries} active / ${stats.total_entries} total (~${stats.total_active_tokens} tokens)`
    );
    const byKind = Object.entries(stats.counts_by_kind)
      .map(([k, v]) => `${k}: ${v}`)
      .join(' | ');
    console.log(`By Kind:  ${byKind}`);
    const agentEntries = Object.entries(stats.counts_by_agent);
    if (agentEntries.length) {
      console.log(`By Agent: ${agentEntries.map(([k, v]) => `${k}: ${v}`).join(' | ')}`);
    }
    if (stats.latest_handoff) {
      const h = stats.latest_handoff;
      const route = h.target_agent ? `${h.author_agent} -> ${h.target_agent}` : h.author_agent;
      console.log(`Latest Handoff: \`${h.id}\` (${route}) — ${h.body}`);
    }
  }
}

function readRequestBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
    req.on('error', reject);
  });
}

function runServe(args) {
  const ws = getWorkspace(args);
  let host = '127.0.0.1';
  let port = 4747;

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--dir' || a === '-C') i++;
    else if (a === '--host') host = args[++i];
    else if (a === '--port' || a === '-p') port = Number(args[++i]);
    else throw new Error(`unknown option '${a}' for serve`);
  }

  const dashboardHtml = fs.readFileSync(WEB_HTML_PATH, 'utf8');

  const server = http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url || '/', `http://${host}`);
      res.setHeader('Access-Control-Allow-Origin', '*');

      if (req.method === 'GET' && (url.pathname === '/' || url.pathname === '/index.html')) {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end(dashboardHtml);
        return;
      }
      if (req.method === 'GET' && url.pathname === '/api/vault') {
        const vault = ws.loadOrCreateVaultObj();
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify(vault));
        return;
      }
      if (req.method === 'GET' && url.pathname === '/api/status') {
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify(ws.status()));
        return;
      }
      if (req.method === 'GET' && url.pathname === '/api/recall') {
        const q = url.searchParams.get('q') || '';
        const budget = Number(url.searchParams.get('budget') || '1200');
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify(ws.recall({ query: q, budget_tokens: budget })));
        return;
      }
      if (req.method === 'POST' && url.pathname === '/api/remember') {
        const body = JSON.parse((await readRequestBody(req)) || '{}');
        const out = ws.remember({
          author_agent: 'dashboard',
          ...body,
        });
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ created: out.created, entry: out.entry }));
        return;
      }
      if (req.method === 'POST' && url.pathname === '/api/handoff') {
        const body = JSON.parse((await readRequestBody(req)) || '{}');
        const out = ws.handoff({
          author_agent: 'dashboard',
          auto_sync: true,
          ...body,
        });
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ created: out.created, entry: out.entry, synced_files: out.synced_files }));
        return;
      }
      if (req.method === 'POST' && url.pathname === '/api/sync') {
        const out = ws.sync();
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ files: out.written, vault_digest: out.vault_digest }));
        return;
      }

      res.writeHead(404, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: 'not found' }));
    } catch (err) {
      res.writeHead(400, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: err.message }));
    }
  });

  server.listen(port, host, () => {
    const addr = server.address();
    const actualPort = typeof addr === 'object' && addr ? addr.port : port;
    console.log(`AgentVault Dashboard listening on http://${host}:${actualPort}`);
  });
}

function main() {
  const argv = process.argv.slice(2);
  if (!argv.length || argv[0] === '-h' || argv[0] === '--help' || argv[0] === 'help') {
    printHelp();
    return;
  }
  if (argv[0] === '-V' || argv[0] === '--version') {
    console.log('agentvault 0.1.0');
    return;
  }

  const cmd = argv[0];
  const rest = argv.slice(1);

  try {
    switch (cmd) {
      case 'init':
        runInit(rest);
        break;
      case 'remember':
        runRemember(rest);
        break;
      case 'handoff':
        runHandoff(rest);
        break;
      case 'recall':
        runRecall(rest);
        break;
      case 'sync':
        runSync(rest);
        break;
      case 'status':
        runStatus(rest);
        break;
      case 'serve':
        runServe(rest);
        break;
      case 'mcp':
        startMcpStdioServer(rest);
        break;
      default:
        throw new Error(`unknown command '${cmd}'. Run \`agentvault --help\`.`);
    }
  } catch (err) {
    console.error(`error: ${err.message}`);
    process.exit(1);
  }
}

main();
