import { test, before } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { initCharms, openMemoryDatabase, CharmsError } from '../index.mjs';

const wasmBytes = readFileSync(fileURLToPath(new URL('../pkg/charms_wasm_bg.wasm', import.meta.url)));

before(async () => {
  await initCharms(wasmBytes);
});

function vec(seed, dim = 8) {
  const out = [];
  for (let i = 0; i < dim; i++) out.push(Math.sin((seed + 1) * (i * 0.7 + 0.3)));
  return out;
}

function expectCode(fn, code) {
  try {
    fn();
  } catch (e) {
    assert.ok(e instanceof CharmsError, `expected CharmsError, got ${e}`);
    assert.equal(e.code, code);
    return;
  }
  assert.fail(`expected ${code}`);
}

test('add, get and search round-trip with every metadata type', () => {
  const db = openMemoryDatabase();
  const c = db.createCollection('docs', { dimension: 3 });
  const when = new Date('2026-12-26T10:00:00.123Z');
  c.add(1, [1, 0, 0], 'hello', { tenant: 'A', price: 150.5, count: 7n, active: true, when });
  const doc = c.get(1);
  assert.equal(doc.text, 'hello');
  assert.equal(doc.metadata.tenant, 'A');
  assert.equal(doc.metadata.price, 150.5);
  assert.equal(doc.metadata.count, 7);
  assert.equal(doc.metadata.active, true);
  assert.equal(doc.metadata.when.getTime(), when.getTime());
  const hits = c.search([1, 0, 0], { topK: 1 });
  assert.equal(hits[0].id, 1);
  assert.ok(hits[0].score > 0.99);
  db.close();
});

test('a BigInt past 2^53 is stored and returned exactly', () => {
  const db = openMemoryDatabase();
  const c = db.createCollection('docs', { dimension: 2 });
  const big = 9007199254740993n; // 2^53 + 1
  c.add(1, [1, 0], 'big', { n: big });
  assert.equal(c.get(1).metadata.n, big);
  db.close();
});

test('filters: equality, ranges, sets, $or and $not', () => {
  const db = openMemoryDatabase();
  const c = db.createCollection('docs', { dimension: 8 });
  const rows = [];
  for (let i = 0; i < 60; i++) {
    rows.push({ id: i, vector: vec(i), text: `doc ${i}`, metadata: { tenant: i % 3 === 0 ? 'A' : 'B', price: i * 10, kind: i % 2 ? 'faq' : 'product' } });
  }
  assert.equal(c.addMany(rows), 60);
  const q = vec(5);
  const tenantA = c.search(q, { topK: 60, filter: { tenant: 'A' } });
  assert.ok(tenantA.length > 0 && tenantA.every((h) => h.metadata.tenant === 'A'));
  const priced = c.search(q, { topK: 60, filter: { price: { $gte: 100, $lt: 200 } } });
  assert.ok(priced.length > 0 && priced.every((h) => h.metadata.price >= 100 && h.metadata.price < 200));
  const inSet = c.search(q, { topK: 60, filter: { kind: { $in: ['faq'] } } });
  assert.ok(inSet.length > 0 && inSet.every((h) => h.metadata.kind === 'faq'));
  const either = c.search(q, { topK: 60, filter: { $or: [{ tenant: 'A' }, { kind: 'faq' }] } });
  assert.ok(either.every((h) => h.metadata.tenant === 'A' || h.metadata.kind === 'faq'));
  const notA = c.search(q, { topK: 60, filter: { $not: { tenant: 'A' } } });
  assert.ok(notA.length > 0 && notA.every((h) => h.metadata.tenant !== 'A'));
  const both = c.search(q, { topK: 60, filter: { tenant: 'B', kind: 'product' } });
  assert.ok(both.every((h) => h.metadata.tenant === 'B' && h.metadata.kind === 'product'));
  db.close();
});

test('addMany is atomic, and getMany, deleteMany and count work', () => {
  const db = openMemoryDatabase();
  const c = db.createCollection('docs', { dimension: 4 });
  c.addMany([
    { id: 1, vector: [1, 0, 0, 0], text: 'a' },
    { id: 2, vector: [0, 1, 0, 0], text: 'b' },
  ]);
  assert.equal(c.count(), 2);
  assert.equal(c.getMany([1, 2, 3]).length, 2);
  // A duplicate id in the batch refuses the whole batch.
  assert.throws(() => c.addMany([{ id: 3, vector: [0, 0, 1, 0], text: 'c' }, { id: 1, vector: [0, 0, 0, 1], text: 'dup' }]));
  assert.equal(c.count(), 2);
  assert.equal(c.deleteMany([1, 2]), 2);
  assert.equal(c.count(), 0);
  db.close();
});

test('errors carry a code', () => {
  const db = openMemoryDatabase();
  const c = db.createCollection('docs', { dimension: 3 });
  expectCode(() => c.add(1, [1, 0], 'wrong dimension'), 'DIMENSION_MISMATCH');
  expectCode(() => c.add(-1, [1, 0, 0], 'negative id'), 'INVALID_ARGUMENT');
  expectCode(() => c.add(1, [1, 0, 0], 'bad', { x: NaN }), 'INVALID_METADATA');
  expectCode(() => c.search([1, 0, 0], { filter: { price: { $between: [1, 2] } } }), 'INVALID_FILTER');
  expectCode(() => db.getCollection('missing'), 'COLLECTION_NOT_FOUND');
  db.close();
  expectCode(() => db.listCollections(), 'DATABASE_CLOSED');
});

test('each memory database is separate, and nothing is kept after close', () => {
  const a = openMemoryDatabase();
  a.createCollection('docs', { dimension: 2 }).add(1, [1, 0], 'x');
  a.close();
  const b = openMemoryDatabase();
  assert.deepEqual(b.listCollections(), []);
  b.close();
});

test('a collection with kept vectors gives exact scores', () => {
  const db = openMemoryDatabase();
  const c = db.createCollection('docs', { dimension: 8, keepVectors: true });
  const rows = [];
  for (let i = 0; i < 200; i++) rows.push({ id: i, vector: vec(i), text: `${i}` });
  c.addMany(rows);
  const q = vec(42);
  const hits = c.search(q, { topK: 3 });
  const dot = (a, b) => a.reduce((s, x, i) => s + x * b[i], 0);
  const exact = rows.map((r) => ({ id: r.id, score: dot(q, r.vector) })).sort((a, b) => b.score - a.score).slice(0, 3);
  assert.deepEqual(hits.map((h) => h.id), exact.map((e) => e.id));
  for (let i = 0; i < 3; i++) assert.ok(Math.abs(hits[i].score - exact[i].score) < 1e-4);
  db.close();
});

test('collections keep their vectors by default, so scores are exact', () => {
  const db = openMemoryDatabase();
  const c = db.createCollection('docs', { dimension: 8 });
  const rows = [];
  for (let i = 0; i < 100; i++) rows.push({ id: i, vector: vec(i), text: `${i}` });
  c.addMany(rows);
  const q = vec(7);
  const dot = (a, b) => a.reduce((s, x, i) => s + x * b[i], 0);
  const exact = rows.map((r) => ({ id: r.id, score: dot(q, r.vector) })).sort((a, b) => b.score - a.score).slice(0, 3);
  const hits = c.search(q, { topK: 3 });
  assert.deepEqual(hits.map((h) => h.id), exact.map((e) => e.id));
  db.close();
});

test('opening before initCharms is refused with a code', async () => {
  // A fresh module instance has not been initialised, so its open call must refuse.
  const fresh = await import(`../index.mjs?fresh=${Date.now()}`);
  expectCode(() => fresh.openMemoryDatabase(), 'NOT_INITIALIZED');
});

test('8-bit kept vectors need keepVectors, reject unknown storage, and rerank within a rounding step', () => {
  const db = openMemoryDatabase();
  // The in-memory database keeps vectors by default, so the refusal needs keepVectors: false.
  assert.throws(() => db.createCollection('a', { dimension: 8, keepVectors: false, vectorStorage: 'quantized8' }), CharmsError);
  assert.throws(() => db.createCollection('b', { dimension: 8, keepVectors: true, vectorStorage: 'int4' }), CharmsError);
  const c = db.createCollection('q', { dimension: 8, keepVectors: true, vectorStorage: 'quantized8' });
  const vec = (seed) => Array.from({ length: 8 }, (_, i) => Math.sin(seed * 12.9898 + i * 78.233));
  const rows = [];
  for (let i = 0; i < 200; i++) rows.push({ id: i, vector: vec(i), text: `${i}` });
  c.addMany(rows);
  const q = vec(42);
  const hits = c.search(q, { topK: 3 });
  const dot = (a, b) => a.reduce((s, x, i) => s + x * b[i], 0);
  // Values lie in [-1, 1], so each stored value is within 1/255 of the original, and a score within sum(|q|)/255.
  const bound = q.reduce((s, x) => s + Math.abs(x), 0) / 255 + 1e-6;
  for (const h of hits) assert.ok(Math.abs(h.score - dot(q, rows[h.id].vector)) <= bound, `score ${h.score} is off by more than ${bound}`);
  db.close();
});
