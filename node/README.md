# charms-db for Node.js

An embedded vector database for Node.js. There is no server: you open a folder, add documents, and search. The core
is the same Rust library as the Python package, so search and filtering behave the same.

```sh
npm install charms-db
```

```js
import { openDatabase } from 'charms-db';

const db = openDatabase('./my_vectors');
const docs = db.createCollection('documents', { dimension: 3 });

docs.add(1, [1, 0, 0], 'Hello world', { tenant: 'A', category: 'faq', price: 150 });

const hits = docs.search([1, 0, 0], {
  topK: 5,
  filter: { tenant: 'A', price: { $gte: 100 } },
});
// hits: [{ id, score, text, metadata }]

db.close();
```

## Metadata

- A string is text. A number is a float. A BigInt is an integer, kept exact to 64 bits. A boolean is a boolean.
  A Date is a timestamp, stored to the microsecond and returned as a Date (millisecond precision).
- `null` and `undefined` fields are not stored.
- Integers come back as numbers when they are safe, and as BigInt otherwise.

## Filters

Keys are fields. Several keys are combined with AND.

```js
{ tenant: 'A' }                                 // equality
{ price: { $gte: 100, $lt: 200 } }              // ranges: $gt $gte $lt $lte $ne
{ kind: { $in: ['faq', 'product'] } }           // $in and $nin
{ $or: [{ tenant: 'A' }, { tenant: 'B' }] }     // $and, $or
{ $not: { tenant: 'A' } }
```

A filter must match the field's type. Integers and floats compare as numbers.

## Errors

Every error is a `CharmsError` with a `code`, such as `DIMENSION_MISMATCH`, `INVALID_FILTER`, `DATABASE_CLOSED` or
`COLLECTION_NOT_FOUND`.

```js
import { CharmsError } from 'charms-db';
try {
  docs.add(2, [1, 0], 'wrong size');
} catch (e) {
  if (e instanceof CharmsError && e.code === 'DIMENSION_MISMATCH') { /* ... */ }
}
```

## Ids

Ids are whole numbers from 0 to 2^53 - 1 (JavaScript's exact integer range). The Python and Rust bindings allow up to
2^63 - 1.

## Platforms

Requires Node.js 22.12 or later. The package is ES modules: use `import`, not `require`.

Prebuilt binaries are planned for macOS (Apple Silicon and Intel), Linux (x86_64 and aarch64) and Windows (x86_64).
Until they are published, installing from a checkout needs a Rust toolchain: run `npm install && npm run build` in
`node/`.
