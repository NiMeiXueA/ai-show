#!/usr/bin/env node
'use strict';

// Claude Code `PermissionRequest` hook bridge for CC Pet.
// Reads the hook payload JSON from stdin, forwards it to the local CC Pet server,
// and translates Allow / Deny back into Claude Code's hookSpecificOutput protocol.
// If CC Pet is not running, times out, or the user chooses "defer", exits 0 with no stdout
// so Claude Code seamlessly falls back to its native terminal permission prompt.

const fs = require('fs');
const http = require('http');
const os = require('os');
const path = require('path');

function resolvePort() {
  const envPort = parseInt(process.env.CC_PET_PORT || '', 10);
  if (envPort > 0 && envPort < 65536) return envPort;

  const appData = process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming');
  const portFile = path.join(appData, 'cc-pet', 'server-port.txt');
  try {
    const raw = fs.readFileSync(portFile, 'utf8').trim();
    const parsed = parseInt(raw, 10);
    if (parsed > 0 && parsed < 65536) return parsed;
  } catch {
    // fallback to default
  }
  return 19847;
}

function readStdin() {
  return new Promise((resolve) => {
    let data = '';
    process.stdin.setEncoding('utf8');
    process.stdin.on('data', (chunk) => {
      data += chunk;
    });
    process.stdin.on('end', () => resolve(data));
    process.stdin.on('error', () => resolve(''));
  });
}

function postApproval(port, payload) {
  return new Promise((resolve) => {
    const body = Buffer.from(JSON.stringify(payload), 'utf8');
    const req = http.request(
      {
        hostname: '127.0.0.1',
        port,
        path: '/api/approval/request',
        method: 'POST',
        headers: {
          Host: `127.0.0.1:${port}`,
          'Content-Type': 'application/json',
          'Content-Length': body.length,
        },
        timeout: 290_000,
      },
      (res) => {
        let out = '';
        res.setEncoding('utf8');
        res.on('data', (chunk) => {
          out += chunk;
        });
        res.on('end', () => {
          if (res.statusCode !== 200) return resolve(null);
          try {
            resolve(JSON.parse(out));
          } catch {
            resolve(null);
          }
        });
      }
    );

    req.on('timeout', () => {
      req.destroy();
      resolve(null);
    });
    req.on('error', () => resolve(null));
    req.write(body);
    req.end();
  });
}

(async () => {
  const raw = (await readStdin()).trim();
  if (!raw) process.exit(0);

  let input;
  try {
    input = JSON.parse(raw);
  } catch {
    process.exit(0);
  }

  const port = resolvePort();
  const resp = await postApproval(port, {
    appId: 'claude',
    appLabel: 'Claude',
    tool_name: input.tool_name || input.toolName || 'Tool',
    tool_input: input.tool_input || input.toolInput || {},
    cwd: input.cwd || '',
    session_id: input.session_id || '',
    timeoutSec: 270,
  });

  if (!resp || !resp.ok) {
    process.exit(0);
  }

  if (resp.decision === 'allow') {
    process.stdout.write(
      JSON.stringify({
        hookSpecificOutput: {
          hookEventName: 'PermissionRequest',
          decision: { behavior: 'allow' },
        },
      })
    );
  } else if (resp.decision === 'deny') {
    process.stdout.write(
      JSON.stringify({
        hookSpecificOutput: {
          hookEventName: 'PermissionRequest',
          decision: {
            behavior: 'deny',
            message: resp.reason || '用户在 CC Pet 桌面宠物中拒绝了该操作',
          },
        },
      })
    );
  }
  process.exit(0);
})();
