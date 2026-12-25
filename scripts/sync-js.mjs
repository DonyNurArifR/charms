// Copies the shared JavaScript wrapper (js/charms.mjs) into each package, so that each npm package is self-contained.
// `--check` fails if a copy differs from the source, which CI runs.
import { copyFileSync, readFileSync, existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const source = join(root, 'js', 'charms.mjs');
const targets = [join(root, 'node', 'charms.mjs'), join(root, 'web', 'charms.mjs')];
const check = process.argv.includes('--check');

let stale = false;
for (const target of targets) {
  if (check) {
    const same = existsSync(target) && readFileSync(target, 'utf8') === readFileSync(source, 'utf8');
    if (!same) {
      console.error(`${target} is not the same as js/charms.mjs. Run: node scripts/sync-js.mjs`);
      stale = true;
    }
  } else {
    copyFileSync(source, target);
    console.log(`copied js/charms.mjs -> ${target}`);
  }
}
if (stale) process.exit(1);
