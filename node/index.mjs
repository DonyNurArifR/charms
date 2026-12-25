// The typed Charms API for Node.js. The shared wrapper is charms.mjs (copied from js/ by scripts/sync-js.mjs); this file supplies the N-API module.
import native from './native.cjs';
import { callNative, wrapDatabase } from './charms.mjs';

export { CharmsError, Collection, Database } from './charms.mjs';

/**
 * Opens or creates a database. With no path, it lives in ./charms. `durable` syncs every write before it returns.
 */
export function openDatabase(path = './charms', options = {}) {
  return wrapDatabase(callNative(() => native.openDatabase(path, options.durable ?? false)));
}
