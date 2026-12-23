# The spells

Charms is named for the spells in the Harry Potter books. Each feature below is a charm whose meaning matches what it does.
Each charm is also a function in `charms.spells`, a thin wrapper that does the same thing as the call it names.

| Feature | Charm | Function | Why it fits |
|---|---|---|---|
| Vector search | **Accio** | `accio(collection, vector, top_k=10, filter=None)` | Summons the closest matches to you |
| Metadata filter | **Legilimens** | `legilimens` (the filter builder, same as `field`) | Reads what is inside each record before it returns it |
| Delete | **Obliviate** | `obliviate(collection, id)` | Makes a record forgotten |
| Durable mode | **Protego** | `protego(path)` (opens with `durable=True`) | Shields each write from loss |
| Flush | **Aguamenti** | `aguamenti(db)` | Washes the pending writes down to disk |
| Compaction | **Reducio** | none yet (compaction runs on its own) | Shrinks the files back down |
| Repair | **Reparo** | `reparo(path, name)` | Mends what is broken, and keeps a quarantine copy first |
| Crash recovery on open | **Episkey** | `episkey(path)` (returns the recovery report) | Heals the database after an interruption |

Some charms in this table are from the books, and some are spells that fit the feature. Charms is not affiliated with
Warner Bros. or the Harry Potter books.
