# charms-db-web

Charms for browsers and other JavaScript runtimes without a file system. It is an in-memory vector database built
from the same Rust core as the Node.js and Python packages, compiled to WebAssembly. The API matches `charms-db`
(Node.js), except that a database lives in memory only: nothing is written anywhere, and the data is gone when the page
or worker that holds it ends.

```js
import { initCharms, openMemoryDatabase } from 'charms-db-web';

await initCharms(); // loads the WebAssembly module once; await it before opening a database

const db = openMemoryDatabase();
const docs = db.createCollection('docs', { dimension: 3 });
docs.add(1, [1, 0, 0], 'hello world', { tenant: 'A', price: 150 });

const hits = docs.search([0.9, 0.1, 0], { topK: 5, filter: { tenant: 'A' } });
console.log(hits[0].text);
```

Collections keep their vectors by default (four bytes per dimension per document), and search reranks them exactly. In
that mode the browser returns the same ids and scores as the native package with kept vectors. Pass
`{ keepVectors: false }` to `createCollection` to store only the quantized index. That is smaller, but the browser then
scores with a different approximation, so its top results agree with the native package about 98% of the time. See
`test/parity.test.mjs`.

## Building

```sh
npm run build   # cargo build for wasm32-unknown-unknown, then wasm-bindgen into ./pkg
npm test
```

Building needs the `wasm32-unknown-unknown` Rust target and the `wasm-bindgen` CLI version 0.2.127 (the version the
crate pins).
