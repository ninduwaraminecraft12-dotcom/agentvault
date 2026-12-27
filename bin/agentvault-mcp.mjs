#!/usr/bin/env node
import process from 'node:process';
import { AgentVaultEngine, VaultWorkspace } from '../js/index.mjs';

function resolveRootDir(argv) {
  for (let i = 0; i < argv.length; i++) {
    if ((argv[i] === '--dir' || argv[i] === '-C') && argv[i + 1]) {
      return argv[i + 1];
    }
  }
  return process.env.AGENTVAULT_DIR || process.cwd();
}

export function startMcpStdioServer(argv = process.argv.slice(2)) {
  const rootDir = resolveRootDir(argv);
  const engine = AgentVaultEngine.loadSync();
  const workspace = new VaultWorkspace(rootDir, engine);

  let buffer = Buffer.alloc(0);

  function dispatchLineOrFrame(rawJson, useContentLength) {
    const trimmed = rawJson.trim();
    if (!trimmed) return;
    let responseJson = null;
    try {
      responseJson = workspace.mcpDispatch(trimmed);
    } catch (err) {
      responseJson = JSON.stringify({
        jsonrpc: '2.0',
        id: null,
        error: { code: -32603, message: `Internal error: ${err.message}` },
      });
    }
    if (responseJson !== null && responseJson !== undefined) {
      if (useContentLength) {
        const byteLen = Buffer.byteLength(responseJson, 'utf8');
        process.stdout.write(`Content-Length: ${byteLen}\r\n\r\n${responseJson}`);
      } else {
        process.stdout.write(`${responseJson}\n`);
      }
    }
  }

  function pumpBuffer() {
    while (buffer.length > 0) {
      // Skip leading whitespace / blank lines between frames
      let start = 0;
      while (
        start < buffer.length &&
        (buffer[start] === 0x0a || buffer[start] === 0x0d || buffer[start] === 0x20 || buffer[start] === 0x09)
      ) {
        start++;
      }
      if (start > 0) {
        buffer = buffer.subarray(start);
      }
      if (buffer.length === 0) break;

      const preview = buffer.subarray(0, Math.min(buffer.length, 32)).toString('ascii');
      if (/^Content-Length:/i.test(preview)) {
        const sepIdx = buffer.indexOf('\r\n\r\n');
        if (sepIdx === -1) break; // wait for complete header
        const headerStr = buffer.subarray(0, sepIdx).toString('ascii');
        const match = /Content-Length:\s*(\d+)/i.exec(headerStr);
        if (!match) {
          buffer = buffer.subarray(sepIdx + 4);
          continue;
        }
        const contentLen = Number(match[1]);
        const bodyStart = sepIdx + 4;
        if (buffer.length < bodyStart + contentLen) break; // wait for complete body
        const rawBody = buffer.subarray(bodyStart, bodyStart + contentLen).toString('utf8');
        buffer = buffer.subarray(bodyStart + contentLen);
        dispatchLineOrFrame(rawBody, true);
      } else {
        const nlIdx = buffer.indexOf(0x0a);
        if (nlIdx === -1) break; // wait for newline
        const line = buffer.subarray(0, nlIdx).toString('utf8');
        buffer = buffer.subarray(nlIdx + 1);
        dispatchLineOrFrame(line, false);
      }
    }
  }

  process.stdin.on('data', (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    pumpBuffer();
  });

  process.stdin.on('end', () => {
    if (buffer.length > 0) {
      const leftover = buffer.toString('utf8').trim();
      buffer = Buffer.alloc(0);
      if (leftover) {
        dispatchLineOrFrame(leftover, false);
      }
    }
  });
}

const isDirectMain =
  process.argv[1] &&
  (process.argv[1].endsWith('agentvault-mcp.mjs') || process.argv[1].endsWith('agentvault-mcp'));

if (isDirectMain) {
  startMcpStdioServer(process.argv.slice(2));
}
