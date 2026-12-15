const fs = require('fs');
const os = require('os');
const path = require('path');

function main() {
  const chunks = [];
  process.stdin.setEncoding('utf8');
  process.stdin.on('data', (chunk) => chunks.push(chunk));
  process.stdin.on('end', () => {
    const raw = chunks.join('').trim();
    if (!raw) return;
    try {
      const payload = JSON.parse(raw);
      const dir = path.join(os.homedir(), '.gemini', 'antigravity-cli');
      fs.mkdirSync(dir, { recursive: true });
      const target = path.join(dir, 'cc-pet-quota.json');
      const tmp = path.join(dir, `cc-pet-quota.${process.pid}.tmp`);
      fs.writeFileSync(tmp, JSON.stringify({ updatedAt: Date.now(), payload }, null, 2), 'utf8');
      try {
        fs.renameSync(tmp, target);
      } catch {
        fs.writeFileSync(target, JSON.stringify({ updatedAt: Date.now(), payload }, null, 2), 'utf8');
        try { fs.unlinkSync(tmp); } catch {}
      }
    } catch {
      // Ignore malformed stdin payloads to avoid disrupting agy TUI
    }
  });
}

main();
