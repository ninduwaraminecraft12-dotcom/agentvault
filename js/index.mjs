import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const DEFAULT_WASM_PATH = path.resolve(__dirname, '..', 'wasm', 'agentvault.wasm');
export const DEFAULT_SYNC_TARGETS = ['AGENTS.md', 'CLAUDE.md', '.cursorrules', 'HANDOFF.md'];

const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8');

/**
 * Zero-import WebAssembly wrapper around `agentvault-core`.
 */
export class AgentVaultEngine {
  constructor(wasmModule, wasmInstance) {
    this.module = wasmModule;
    this.instance = wasmInstance;
    this.exports = wasmInstance.exports;
  }

  static loadSync(wasmPath = DEFAULT_WASM_PATH) {
    const bytes = fs.readFileSync(wasmPath);
    const mod = new WebAssembly.Module(bytes);
    const imports = WebAssembly.Module.imports(mod);
    if (imports.length !== 0) {
      throw new Error(`Expected zero-import WASM module, found ${imports.length} imports`);
    }
    const instance = new WebAssembly.Instance(mod, {});
    return new AgentVaultEngine(mod, instance);
  }

  get importsCount() {
    return WebAssembly.Module.imports(this.module).length;
  }

  _readResultString() {
    const ptr = this.exports.av_result_ptr() >>> 0;
    const len = this.exports.av_result_len() >>> 0;
    if (len === 0) return '';
    const slice = new Uint8Array(this.exports.memory.buffer, ptr, len);
    return decoder.decode(slice);
  }

  _callJson(exportName, payload) {
    const fn = this.exports[exportName];
    if (typeof fn !== 'function') {
      throw new Error(`Missing WASM export: ${exportName}`);
    }
    const encoded = encoder.encode(JSON.stringify(payload));
    const len = encoded.byteLength;
    const ptr = this.exports.av_alloc(len) >>> 0;
    try {
      if (len > 0) {
        new Uint8Array(this.exports.memory.buffer, ptr, len).set(encoded);
      }
      const code = fn(ptr, len);
      const raw = this._readResultString();
      const parsed = raw ? JSON.parse(raw) : {};
      if (code !== 0) {
        throw new Error(parsed.error || `WASM ${exportName} failed with code ${code}`);
      }
      return parsed;
    } finally {
      this.exports.av_free(ptr, len);
    }
  }

  sha256Hex(input) {
    const bytes = typeof input === 'string' ? encoder.encode(input) : Uint8Array.from(input);
    const len = bytes.byteLength;
    const ptr = this.exports.av_alloc(len) >>> 0;
    try {
      if (len > 0) {
        new Uint8Array(this.exports.memory.buffer, ptr, len).set(bytes);
      }
      const code = this.exports.av_sha256_hex(ptr, len);
      const out = this._readResultString();
      if (code !== 0) {
        throw new Error(`av_sha256_hex failed: ${out}`);
      }
      return out;
    } finally {
      this.exports.av_free(ptr, len);
    }
  }

  createVault({ project_name = 'workspace', description = '', now_iso = new Date().toISOString() } = {}) {
    return this._callJson('av_create_vault', { project_name, description, now_iso });
  }

  remember(params) {
    return this._callJson('av_remember', {
      now_iso: new Date().toISOString(),
      ...params,
    });
  }

  handoff(params) {
    return this._callJson('av_handoff', {
      now_iso: new Date().toISOString(),
      ...params,
    });
  }

  updateStatus(params) {
    return this._callJson('av_update_status', {
      now_iso: new Date().toISOString(),
      ...params,
    });
  }

  recall(params) {
    return this._callJson('av_recall', params);
  }

  sync(params) {
    return this._callJson('av_sync', params);
  }

  status(params) {
    return this._callJson('av_status', params);
  }

  mcpDispatch(params) {
    return this._callJson('av_mcp_dispatch', {
      now_iso: new Date().toISOString(),
      ...params,
    });
  }
}

/**
 * Filesystem-backed AgentVault workspace helper managing `.agentvault/vault.json`
 * and synchronized instruction files (`AGENTS.md`, `CLAUDE.md`, `.cursorrules`, `HANDOFF.md`).
 */
export class VaultWorkspace {
  constructor(rootDir = process.cwd(), engine = AgentVaultEngine.loadSync()) {
    this.rootDir = path.resolve(rootDir);
    this.engine = engine;
  }

  get vaultDir() {
    return path.join(this.rootDir, '.agentvault');
  }

  get vaultPath() {
    return path.join(this.vaultDir, 'vault.json');
  }

  inferProjectName() {
    return path.basename(this.rootDir) || 'workspace';
  }

  loadOrCreateVaultObj(nowIso = new Date().toISOString()) {
    if (fs.existsSync(this.vaultPath)) {
      const raw = fs.readFileSync(this.vaultPath, 'utf8');
      return JSON.parse(raw);
    }
    return this.engine.createVault({
      project_name: this.inferProjectName(),
      description: '',
      now_iso: nowIso,
    }).vault;
  }

  saveVaultJsonAtomic(prettyJson) {
    fs.mkdirSync(this.vaultDir, { recursive: true });
    const tmpPath = path.join(this.vaultDir, `vault.json.${process.pid}.tmp`);
    fs.writeFileSync(tmpPath, prettyJson, 'utf8');
    fs.renameSync(tmpPath, this.vaultPath);
    return this.vaultPath;
  }

  readExistingSyncFiles(targets = DEFAULT_SYNC_TARGETS) {
    const existing = {};
    for (const rel of targets) {
      const full = path.join(this.rootDir, rel);
      if (fs.existsSync(full)) {
        existing[rel] = fs.readFileSync(full, 'utf8');
      }
    }
    return existing;
  }

  writeSyncedFiles(filesMap) {
    const written = [];
    for (const [rel, content] of Object.entries(filesMap || {})) {
      const full = path.join(this.rootDir, rel);
      fs.writeFileSync(full, content, 'utf8');
      written.push(rel);
    }
    return written;
  }

  init({ name, description = '', force = false, sync = false, now_iso = new Date().toISOString() } = {}) {
    fs.mkdirSync(this.rootDir, { recursive: true });
    let vault;
    if (fs.existsSync(this.vaultPath) && !force) {
      vault = this.loadOrCreateVaultObj(now_iso);
    } else {
      const created = this.engine.createVault({
        project_name: name || this.inferProjectName(),
        description,
        now_iso,
      });
      this.saveVaultJsonAtomic(created.vault_json);
      vault = created.vault;
    }

    let synced_files = [];
    if (sync) {
      const syncOut = this.sync();
      synced_files = syncOut.written;
    }
    return { vault, vault_path: this.vaultPath, synced_files };
  }

  remember({ auto_sync = false, ...opts }) {
    const vault = this.loadOrCreateVaultObj();
    const res = this.engine.remember({ vault, ...opts });
    this.saveVaultJsonAtomic(res.vault_json);
    let synced_files = [];
    if (auto_sync) {
      synced_files = this.sync().written;
    }
    return { created: res.created, entry: res.entry, vault: res.vault, synced_files };
  }

  handoff({ auto_sync = true, ...opts }) {
    const vault = this.loadOrCreateVaultObj();
    const res = this.engine.handoff({ vault, ...opts });
    this.saveVaultJsonAtomic(res.vault_json);
    let synced_files = [];
    if (auto_sync) {
      synced_files = this.sync().written;
    }
    return { created: res.created, entry: res.entry, vault: res.vault, synced_files };
  }

  updateStatus(id, status = 'completed') {
    const vault = this.loadOrCreateVaultObj();
    const res = this.engine.updateStatus({ vault, id, status });
    this.saveVaultJsonAtomic(res.vault_json);
    return res;
  }

  recall(opts = {}) {
    const vault = this.loadOrCreateVaultObj();
    return this.engine.recall({ vault, ...opts });
  }

  sync(targets = DEFAULT_SYNC_TARGETS) {
    const actualTargets = targets && targets.length ? targets : DEFAULT_SYNC_TARGETS;
    const vault = this.loadOrCreateVaultObj();
    const existing_files = this.readExistingSyncFiles(actualTargets);
    const out = this.engine.sync({ vault, targets: actualTargets, existing_files });
    const written = this.writeSyncedFiles(out.files);
    return { written, files: out.files, vault_digest: out.vault_digest };
  }

  status() {
    const vault = this.loadOrCreateVaultObj();
    return this.engine.status({ vault });
  }

  mcpDispatch(rawRequestString, nowIso = new Date().toISOString()) {
    const vault = this.loadOrCreateVaultObj(nowIso);
    const existing_sync_files = this.readExistingSyncFiles(DEFAULT_SYNC_TARGETS);
    const out = this.engine.mcpDispatch({
      vault,
      raw_request: rawRequestString,
      now_iso: nowIso,
      existing_sync_files,
    });
    if (out.vault_mutated && out.vault_json) {
      this.saveVaultJsonAtomic(out.vault_json);
    }
    if (out.synced_files && Object.keys(out.synced_files).length > 0) {
      this.writeSyncedFiles(out.synced_files);
    }
    return out.response_json;
  }
}
