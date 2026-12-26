/** A metadata value: text, a number (stored as a float), a BigInt (stored as an integer), a boolean or a Date. */
export type MetadataValue = string | number | bigint | boolean | Date;

/** Metadata for one document. `null` and `undefined` fields are not stored. */
export type Metadata = Record<string, MetadataValue | null | undefined>;

export type BitWidth = 2 | 3 | 4;

export interface OpenOptions {
  /** Syncs every write before it returns. Safer across power loss, slower per write. Default false. */
  durable?: boolean;
}

export interface CollectionOptions {
  /** The vector dimension. Omit it to set it from the first add. */
  dimension?: number;
  /** Bits per dimension in the index: 2, 3 or 4. Default 4. */
  bitWidth?: BitWidth;
  /** Store each original vector so searches rerank exactly. About 8 times the index's memory. Default false. */
  keepVectors?: boolean;
  /** How kept vectors are stored: `"float32"` (default, exact reranking) or `"quantized8"` (8-bit, about a quarter of the size; needs `keepVectors`). */
  vectorStorage?: "float32" | "quantized8";
}

export interface Record {
  /** A whole number from 0 to 2^53 - 1. */
  id: number;
  vector: number[] | Float32Array;
  text: string;
  metadata?: Metadata;
}

export interface Document {
  id: number;
  text: string;
  metadata: Record<string, MetadataValue>;
}

export interface Hit extends Document {
  /** Higher is closer. Quantized scores are approximate unless the collection keeps vectors. */
  score: number;
}

/** A condition on one field: a value (equality), or operators. */
export type FieldCondition =
  | MetadataValue
  | {
      $eq?: MetadataValue;
      $ne?: MetadataValue;
      $gt?: MetadataValue;
      $gte?: MetadataValue;
      $lt?: MetadataValue;
      $lte?: MetadataValue;
      $in?: MetadataValue[];
      $nin?: MetadataValue[];
    };

/**
 * A filter. Keys are field names, with a value or operators on the field. Several keys are combined with AND.
 * `$and`, `$or` and `$not` combine filters.
 *
 * @example
 * { tenant: 'A' }
 * { price: { $gte: 100, $lt: 200 }, category: { $in: ['faq', 'product'] } }
 * { $or: [{ tenant: 'A' }, { tenant: 'B' }] }
 */
export type Filter = {
  [field: string]: FieldCondition | Filter[] | Filter | undefined;
  $and?: Filter[];
  $or?: Filter[];
  $not?: Filter;
};

export interface SearchOptions {
  /** How many results to return. Default 10. */
  topK?: number;
  filter?: Filter;
}

export interface CollectionStats {
  name: string;
  count: number;
  dimension?: number;
  bitWidth: number;
}

export interface RecoveryReport {
  orphanedRowsRemoved: number;
  orphanedVectorsRemoved: number;
}

/**
 * The error codes: DIMENSION_MISMATCH, INVALID_VECTOR, INVALID_METADATA, INVALID_FILTER, INVALID_ARGUMENT,
 * COLLECTION_NOT_FOUND, COLLECTION_ALREADY_EXISTS, COLLECTION_CLOSED, INVALID_COLLECTION_NAME, INVALID_DIMENSION,
 * DUPLICATE_ID, VECTOR_NOT_FOUND, DATABASE_CLOSED, DATABASE_LOCKED, RECOVERY_ERROR, PERSISTENCE_ERROR, and others.
 */
export class CharmsError extends Error {
  readonly code: string;
  constructor(code: string, message: string);
}

export class Collection {
  readonly name: string;
  /** The vector dimension, or undefined until the first add when it was not set. */
  readonly dimension: number | undefined;
  readonly bitWidth: number;

  add(id: number, vector: number[] | Float32Array, text: string, metadata?: Metadata): void;
  /** Adds many documents atomically: all, or none. Returns how many were added. */
  addMany(records: Record[]): number;
  get(id: number): Document | undefined;
  getMany(ids: number[]): Document[];
  delete(id: number): void;
  /** Returns how many were deleted. */
  deleteMany(ids: number[]): number;
  count(): number;
  stats(): CollectionStats;
  /** Sets the quantizer from a flat sample of `n * dimension` values. */
  calibrate(sample: number[] | Float32Array): void;
  search(vector: number[] | Float32Array, options?: SearchOptions): Hit[];
}

export class Database {
  readonly path: string;
  createCollection(name: string, options?: CollectionOptions): Collection;
  getCollection(name: string): Collection;
  listCollections(): string[];
  dropCollection(name: string): void;
  recoveryReport(): RecoveryReport;
  rebuild(name: string): RecoveryReport;
  flush(): void;
  /** Flushes and releases the database. Closing twice is allowed. */
  close(): void;
}

/** Opens or creates a database. With no path, it lives in ./charms. */
export function openDatabase(path?: string, options?: OpenOptions): Database;
