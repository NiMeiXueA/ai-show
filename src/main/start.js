// Keep npm start aligned with start-pet.vbs. The legacy backend is also
// available explicitly via npm run start:node for development.
const { existsSync } = require('node:fs');
const { spawnSync } = require('node:child_process');
const path = require('node:path');

const root = path.resolve(__dirname, '../..');
const executable = path.join(root, 'cc-pet-rs', 'target', 'release', 'cc-pet.exe');
if (existsSync(executable)) {
  const result = spawnSync(executable, [], { cwd: root, stdio: 'inherit', windowsHide: true });
  if (result.error) throw result.error;
  process.exitCode = result.status ?? 1;
} else {
  require('./main.js');
}
