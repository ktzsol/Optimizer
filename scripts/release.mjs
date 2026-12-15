// Runs `tauri build` so the release exe carries no local build paths (cargo registry under the
// user profile, the checkout folder): it adds --remap-path-prefix flags for them. Setting the env
// rustflags overrides any `build.rustflags` from cargo config files. No machine-specific path is
// hard-coded; everything is derived from the script location and the environment.
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const home = os.homedir();
const cargoHome = process.env.CARGO_HOME ? path.resolve(process.env.CARGO_HOME) : path.join(home, '.cargo');
const rustupHome = process.env.RUSTUP_HOME ? path.resolve(process.env.RUSTUP_HOME) : path.join(home, '.rustup');

// rustc applies the last matching prefix: general first, specific last.
const remaps = [
  [home, '~'],
  [rustupHome, '/rustup'],
  [cargoHome, '/cargo'],
  [root, '/optimizer'],
];

const existing = process.env.CARGO_ENCODED_RUSTFLAGS
  ? process.env.CARGO_ENCODED_RUSTFLAGS.split('\x1f')
  : process.env.RUSTFLAGS
    ? process.env.RUSTFLAGS.split(/\s+/).filter(Boolean)
    : [];
const flags = [...existing, ...remaps.map(([from, to]) => `--remap-path-prefix=${from}=${to}`)];

const env = { ...process.env, CARGO_ENCODED_RUSTFLAGS: flags.join('\x1f') };
delete env.RUSTFLAGS;

const require = createRequire(import.meta.url);
const cliPackage = require.resolve('@tauri-apps/cli/package.json');
const cliDir = path.dirname(cliPackage);
const bin = JSON.parse(readFileSync(cliPackage, 'utf8')).bin;
const tauriJs = path.join(cliDir, typeof bin === 'string' ? bin : bin.tauri);

const result = spawnSync(process.execPath, [tauriJs, 'build', ...process.argv.slice(2)], {
  stdio: 'inherit',
  cwd: root,
  env,
});
if (result.error) {
  console.error(result.error);
}
process.exit(result.status ?? 1);
