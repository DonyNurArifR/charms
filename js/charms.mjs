// The typed Charms API, shared by the Node.js and the WebAssembly packages. The native module does the work: the
// N-API module (crates/charms-node) in Node.js, or the WebAssembly module (crates/charms-wasm) in the browser. The
// entry file for each package passes its native module in. Values cross the boundary as JSON here, so metadata is
// encoded and decoded in this file.

const MAX_SAFE_ID = Number.MAX_SAFE_INTEGER;

/** An error from Charms. `code` is one of the codes in index.d.ts, such as 'DIMENSION_MISMATCH'. */
export class CharmsError extends Error {
  constructor(code, message) {
    super(message);
    this.name = 'CharmsError';
    this.code = code;
  }
}

/** Turns a native `CODE|text` error into CharmsError. */
function toCharmsError(e) {
  if (e instanceof CharmsError) return e;
  const text = String(e && e.message ? e.message : e);
  const bar = text.indexOf('|');
  if (bar > 0 && /^[A-Z_]+$/.test(text.slice(0, bar))) {
    return new CharmsError(text.slice(0, bar), text.slice(bar + 1));
  }
  return new CharmsError('CHARMS_ERROR', text);
}

/**
 * Runs a native call. Some native methods hand back a failure as a returned Error rather than throwing it, so both
 * forms are converted here.
 */
export function callNative(fn) {
  let result;
  try {
    result = fn();
  } catch (e) {
    throw toCharmsError(e);
  }
  if (result instanceof Error) throw toCharmsError(result);
  return result;
}

function invalid(message) {
  return new CharmsError('INVALID_ARGUMENT', message);
}

function checkId(id) {
  if (!Number.isSafeInteger(id) || id < 0 || id > MAX_SAFE_ID) {
    throw invalid(`id must be a whole number from 0 to ${MAX_SAFE_ID}, got ${String(id)}`);
  }
  return id;
}

function checkVector(vector) {
  if (vector instanceof Float32Array) return vector;
  if (Array.isArray(vector)) return Float32Array.from(vector);
  throw invalid('vector must be an array of numbers or a Float32Array');
}

/** A JS value as the native side's typed value. Numbers are floats; BigInt is an integer; Date is a timestamp. */
function encodeValue(value, where) {
  if (typeof value === 'string') return { type: 'text', value };
  if (typeof value === 'boolean') return { type: 'boolean', value };
  if (typeof value === 'bigint') {
    if (value < -(2n ** 63n) || value >= 2n ** 63n) {
      throw new CharmsError('INVALID_METADATA', `${where}: integer is out of 64-bit range`);
    }
    return { type: 'integer', value: value.toString() };
  }
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) {
      throw new CharmsError('INVALID_METADATA', `${where}: number must be finite (no NaN or Infinity)`);
    }
    return { type: 'float', value };
  }
  if (value instanceof Date) {
    const ms = value.getTime();
    if (Number.isNaN(ms)) throw new CharmsError('INVALID_METADATA', `${where}: invalid Date`);
    return { type: 'timestamp', micros: (BigInt(ms) * 1000n).toString() };
  }
  throw new CharmsError('INVALID_METADATA', `${where}: unsupported value of type ${typeof value}`);
}

/** Metadata object to the entry list. null and undefined fields are not stored (NULL). */
function encodeMetadata(metadata) {
  if (metadata === undefined || metadata === null) return [];
  if (typeof metadata !== 'object' || Array.isArray(metadata)) {
    throw new CharmsError('INVALID_METADATA', 'metadata must be an object');
  }
  const entries = [];
  for (const [key, value] of Object.entries(metadata)) {
    if (value === undefined || value === null) continue;
    entries.push({ key, value: encodeValue(value, `field "${key}"`) });
  }
  return entries;
}

/** A typed value from the native side back to JS. Integers come back as numbers when they are safe, else BigInt. */
function decodeValue(v) {
  switch (v.type) {
    case 'text':
    case 'float':
    case 'boolean':
      return v.value;
    case 'integer': {
      const n = BigInt(v.value);
      return n >= BigInt(-MAX_SAFE_ID) && n <= BigInt(MAX_SAFE_ID) ? Number(n) : n;
    }
    case 'timestamp':
      return new Date(Number(BigInt(v.micros) / 1000n));
    default:
      throw new CharmsError('CHARMS_ERROR', `unknown value type ${v.type}`);
  }
}

function decodeMetadata(entries) {
  const out = {};
  for (const { key, value } of entries) out[key] = decodeValue(value);
  return out;
}

const OPERATORS = {
  $eq: 'eq',
  $ne: 'ne',
  $gt: 'gt',
  $gte: 'gte',
  $lt: 'lt',
  $lte: 'lte',
  $in: 'in',
  $nin: 'nin',
};

/** A filter object to the native filter tree. See index.d.ts for the forms. */
function encodeFilter(filter) {
  if (typeof filter !== 'object' || filter === null || Array.isArray(filter)) {
    throw new CharmsError('INVALID_FILTER', 'filter must be an object');
  }
  const parts = [];
  for (const [key, condition] of Object.entries(filter)) {
    if (key === '$and' || key === '$or') {
      if (!Array.isArray(condition)) throw new CharmsError('INVALID_FILTER', `${key} takes an array of filters`);
      parts.push({ op: key === '$and' ? 'and' : 'or', filters: condition.map(encodeFilter) });
    } else if (key === '$not') {
      parts.push({ op: 'not', filter: encodeFilter(condition) });
    } else if (isOperatorObject(condition) || hasDollarKey(condition)) {
      for (const [opName, operand] of Object.entries(condition)) {
        const op = OPERATORS[opName];
        if (!op) throw new CharmsError('INVALID_FILTER', `unknown operator ${opName} on field "${key}"`);
        if (op === 'in' || op === 'nin') {
          if (!Array.isArray(operand)) throw new CharmsError('INVALID_FILTER', `${opName} on "${key}" takes an array`);
          parts.push({ op, field: key, values: operand.map((x) => encodeValue(x, `field "${key}"`)) });
        } else {
          parts.push({ op, field: key, value: encodeValue(operand, `field "${key}"`) });
        }
      }
    } else {
      parts.push({ op: 'eq', field: key, value: encodeValue(condition, `field "${key}"`) });
    }
  }
  if (parts.length === 0) throw new CharmsError('INVALID_FILTER', 'filter is empty');
  return parts.length === 1 ? parts[0] : { op: 'and', filters: parts };
}

function hasDollarKey(value) {
  return typeof value === 'object' && value !== null && !(value instanceof Date) && !Array.isArray(value)
    && Object.keys(value).some((k) => k.startsWith('$'));
}

function isOperatorObject(value) {
  if (typeof value !== 'object' || value === null || value instanceof Date || Array.isArray(value)) return false;
  const keys = Object.keys(value);
  return keys.length > 0 && keys.every((k) => k in OPERATORS);
}

function encodeRecord(record) {
  return {
    id: checkId(record.id),
    text: String(record.text),
    metadata: encodeMetadata(record.metadata),
  };
}

function decodeDocument(json) {
  const d = JSON.parse(json);
  return { id: d.id, text: d.text, metadata: decodeMetadata(d.metadata) };
}

/** One collection. Created by `Database.createCollection` or `Database.getCollection`. */
export class Collection {
  constructor(native) {
    this._native = native;
  }

  get name() {
    return this._native.name;
  }

  /** The vector dimension, or undefined until the first add when it was not set. */
  get dimension() {
    return this._native.dimension ?? undefined;
  }

  get bitWidth() {
    return this._native.bitWidth;
  }

  /** Adds one document. */
  add(id, vector, text, metadata) {
    const meta = encodeMetadata(metadata);
    callNative(() => this._native.add(checkId(id), checkVector(vector), String(text), JSON.stringify(meta)));
  }

  /** Adds many documents atomically: all of them, or none. Returns how many were added. */
  addMany(records) {
    const encoded = records.map((r) => encodeRecord(r));
    const vectors = records.map((r) => checkVector(r.vector));
    let total = 0;
    for (const v of vectors) total += v.length;
    const flat = new Float32Array(total);
    let offset = 0;
    for (const v of vectors) {
      flat.set(v, offset);
      offset += v.length;
    }
    return callNative(() => this._native.addMany(JSON.stringify(encoded), flat));
  }

  /** One document, or undefined if it does not exist. */
  get(id) {
    const json = callNative(() => this._native.get(checkId(id)));
    return json === null || json === undefined ? undefined : decodeDocument(json);
  }

  /** The documents that exist, in the order of the request's ids where present. */
  getMany(ids) {
    const json = callNative(() => this._native.getMany(JSON.stringify(ids.map(checkId))));
    return JSON.parse(json).map((d) => ({ id: d.id, text: d.text, metadata: decodeMetadata(d.metadata) }));
  }

  delete(id) {
    callNative(() => this._native.delete(checkId(id)));
  }

  /** Returns how many were deleted. */
  deleteMany(ids) {
    return callNative(() => this._native.deleteMany(JSON.stringify(ids.map(checkId))));
  }

  count() {
    return callNative(() => this._native.count());
  }

  /** The name, count, dimension and bit width. */
  stats() {
    const s = JSON.parse(callNative(() => this._native.stats()));
    return { name: s.name, count: s.count, dimension: s.dimension ?? undefined, bitWidth: s.bitWidth };
  }

  /** Sets the quantizer from a flat sample of `n * dimension` values. */
  calibrate(sample) {
    callNative(() => this._native.calibrate(checkVector(sample)));
  }

  /** The nearest documents, best first. Options: `topK` (default 10) and `filter`. */
  search(vector, options = {}) {
    const topK = options.topK ?? 10;
    if (!Number.isSafeInteger(topK) || topK <= 0) throw invalid('topK must be a whole number above zero');
    const filterJson = options.filter === undefined ? undefined : JSON.stringify(encodeFilter(options.filter));
    const json = callNative(() => this._native.search(checkVector(vector), topK, filterJson));
    return JSON.parse(json).map((h) => ({
      id: h.id,
      score: h.score,
      text: h.text,
      metadata: decodeMetadata(h.metadata),
    }));
  }
}

/** An open database. Close it with `close()` when done. */
export class Database {
  /** `defaults.keepVectors` is used when a collection does not say. */
  constructor(native, defaults = {}) {
    this._native = native;
    this._keepVectors = defaults.keepVectors ?? false;
  }

  get path() {
    return callNative(() => this._native.path);
  }

  /**
   * Creates a collection. `bitWidth` is 2, 3 or 4 (default 4). `keepVectors` stores originals for exact reranking.
   * `vectorStorage` is `"float32"` (default, exact) or `"quantized8"` (about a quarter of the size, needs `keepVectors`).
   */
  createCollection(name, options = {}) {
    const native = callNative(() =>
      this._native.createCollection(
        name,
        options.dimension ?? undefined,
        options.bitWidth ?? 4,
        options.keepVectors ?? this._keepVectors,
        options.vectorStorage ?? undefined,
      ),
    );
    return new Collection(native);
  }

  getCollection(name) {
    return new Collection(callNative(() => this._native.getCollection(name)));
  }

  listCollections() {
    return callNative(() => this._native.listCollections());
  }

  dropCollection(name) {
    callNative(() => this._native.dropCollection(name));
  }

  /** Repairs made when the database was opened. */
  recoveryReport() {
    return JSON.parse(callNative(() => this._native.recoveryReport()));
  }

  /** Re-runs crash reconciliation for one collection. */
  rebuild(name) {
    return JSON.parse(callNative(() => this._native.rebuild(name)));
  }

  flush() {
    callNative(() => this._native.flush());
  }

  /** Flushes and releases the database. Later calls throw DATABASE_CLOSED. Closing twice is allowed. */
  close() {
    callNative(() => this._native.close());
  }
}

/** Wraps a native database handle in the typed Database. */
export function wrapDatabase(nativeDatabase, defaults = {}) {
  return new Database(nativeDatabase, defaults);
}
