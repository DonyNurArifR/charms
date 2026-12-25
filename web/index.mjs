// The typed Charms API for browsers and other JavaScript runtimes. The shared wrapper is charms.mjs (copied from js/
// by scripts/sync-js.mjs); this file supplies the WebAssembly module, built into ./pkg.
import init, * as wasm from './pkg/charms_wasm.js';
import { callNative, wrapDatabase, CharmsError } from './charms.mjs';

export { CharmsError, Collection, Database } from './charms.mjs';

let ready = null;

/**
 * Loads the WebAssembly module. Await it once before opening a database. `source` is optional: a URL, a Response,
 * or the module's bytes. Without it, the module is fetched from next to this file.
 */
export function initCharms(source) {
  if (!ready) {
    ready = init(source === undefined ? undefined : { module_or_path: source }).then(() => undefined);
  }
  return ready;
}

/**
 * Opens a database that lives only in memory. Nothing is written anywhere, so the data is gone when the page or
 * worker that holds it ends. Collections keep their vectors unless told otherwise. Requires `initCharms()` to have
 * completed.
 */
export function openMemoryDatabase() {
  if (!ready) {
    throw new CharmsError('NOT_INITIALIZED', 'call and await initCharms() before opening a database');
  }
  // Collections keep their vectors by default. The browser build then reranks exactly, so its results match the native
  // build's kept-vector results bit for bit. Without kept vectors, the browser's scalar scoring can differ slightly
  // from native SIMD scoring. Pass `keepVectors: false` to opt out.
  return wrapDatabase(callNative(() => wasm.openMemory()), { keepVectors: true });
}
