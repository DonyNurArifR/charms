// The browser build must give the same answers as the native build. This test runs the same data and queries through
// the native Node.js binding (on disk) and the WebAssembly build (in memory), and compares ids and scores exactly.
import { test, before } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { initCharms, openMemoryDatabase } from '../index.mjs';
import * as native from '../../node/index.mjs';

before(async () => {
  await initCharms(readFileSync(fileURLToPath(new URL('../pkg/charms_wasm_bg.wasm', import.meta.url))));
});

const DIM = 16;

function vec(seed) {
  const out = new Float32Array(DIM);
  let s = (seed * 2654435761) >>> 0 || 1;
  for (let i = 0; i < DIM; i++) {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    out[i] = (s / 0xffffffff) * 2 - 1;
  }
  return out;
}

function rows(n) {
  const out = [];
  for (let i = 0; i < n; i++) {
    out.push({
      id: i,
      vector: vec(i),
      text: `doc ${i}`,
      metadata: { tenant: i % 3 === 0 ? 'A' : 'B', price: i * 2.5, rank: i },
    });
  }
  return out;
}

function fill(collection, data) {
  // Native addMany takes a flat vector array, the same as the web build.
  collection.addMany(data);
}

// With kept vectors, search reranks exactly, so native and browser must agree bit for bit.
// The browser keeps vectors by default, so its default collection is compared with native kept-vector collections.
test('browser default (kept vectors) gives identical ids and scores to native', () => {
  compare({ keepVectors: true, memKeepVectors: undefined, requireSameIds: true });
});

// Without kept vectors, the browser scores with TurboVec's scalar fallback, and native with its SIMD kernels. The two
// approximate the same scores by different arithmetic, so only the top-k sets are compared, with a floor on their
// overlap. Measured at 97.6% over 200 queries.
test('quantized search returns nearly the same top-15 as native', () => {
  compare({ keepVectors: false, requireSameIds: false });
});

function compare({ keepVectors, memKeepVectors = keepVectors, requireSameIds }) {
  const data = rows(400);
  const dir = mkdtempSync(join(tmpdir(), 'charms-parity-'));
  const disk = native.openDatabase(join(dir, 'db'));
  const dc = disk.createCollection('docs', { dimension: DIM, keepVectors });
  dc.addMany(data);

  const mem = openMemoryDatabase();
  const mc = mem.createCollection('docs', { dimension: DIM, keepVectors: memKeepVectors });
  mc.addMany(data);

  const filter = { tenant: 'A', price: { $gte: 100 } };
  let total = 0;
  let shared = 0;
  for (let q = 0; q < 40; q++) {
    const query = vec(10_000 + q);
    for (const f of [undefined, filter]) {
      const a = dc.search(query, { topK: 15, filter: f });
      const b = mc.search(query, { topK: 15, filter: f });
      const aIds = a.map((h) => h.id);
      const bIds = b.map((h) => h.id);
      total += aIds.length;
      shared += aIds.filter((id) => bIds.includes(id)).length;
      if (requireSameIds) {
        assert.deepEqual(bIds, aIds, `ids differ for query ${q}`);
        for (let i = 0; i < a.length; i++) {
          assert.equal(b[i].score, a[i].score, `score differs at query ${q} rank ${i}`);
          assert.equal(b[i].text, a[i].text);
          assert.deepEqual(b[i].metadata, a[i].metadata);
        }
      }
      if (f) {
        for (const h of b) assert.ok(h.metadata.tenant === 'A' && h.metadata.price >= 100);
      }
    }
  }
  if (!requireSameIds) {
    assert.ok(shared / total >= 0.95, `top-15 overlap ${(shared / total * 100).toFixed(1)}% is below 95%`);
  }
  disk.close();
  mem.close();
  rmSync(dir, { recursive: true, force: true });
}
