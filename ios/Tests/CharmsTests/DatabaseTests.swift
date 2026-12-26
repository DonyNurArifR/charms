import XCTest
@testable import Charms

// Runs on the iOS simulator, through the same generated bindings an app uses. The scenarios match the Android
// device suite (android/charms/src/androidTest/kotlin/dev/charms/DatabaseTest.kt).
final class DatabaseTests: XCTestCase {
    private var dir: URL!
    private let v: [Float] = [1, 0, 0]

    override func setUpWithError() throws {
        dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("charms-tests-\(UUID().uuidString)", isDirectory: true)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: dir)
    }

    private func text(_ key: String, _ value: String) -> MetaEntry {
        MetaEntry(key: key, value: .text(value: value))
    }

    func testAddSearchAndGet() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollection(name: "docs", dimension: 3, bitWidth: 4)
        try c.add(id: 1, vector: v, text: "hello", metadata: [text("tenant", "A")])
        try c.add(id: 2, vector: [0, 1, 0], text: "bye", metadata: [text("tenant", "B")])

        let hits = try c.search(vector: v, topK: 1, filter: nil)
        XCTAssertEqual(hits.first?.id, 1)
        XCTAssertEqual(hits.first?.text, "hello")
        XCTAssertEqual(try c.get(id: 2)?.text, "bye")
        XCTAssertNil(try c.get(id: 99))
        try db.closeDatabase()
    }

    func testFiltersNarrowTheSearch() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollection(name: "docs", dimension: 3, bitWidth: 4)
        try c.add(id: 1, vector: v, text: "a", metadata: [text("tenant", "A")])
        try c.add(id: 2, vector: v, text: "b", metadata: [text("tenant", "B")])
        let onlyA = Filter.eq(field: "tenant", value: .text(value: "A"))
        let ids = try c.search(vector: v, topK: 10, filter: onlyA).map(\.id).sorted()
        XCTAssertEqual(ids, [1])
        try db.closeDatabase()
    }

    func testMetadataTypesSurviveAReopen() throws {
        let micros: Int64 = 1_767_225_600_123_456
        let db = try openDatabase(path: dir.path, durable: true)
        try db.createCollection(name: "docs", dimension: 3, bitWidth: 4).add(
            id: 7, vector: v, text: "typed",
            metadata: [
                MetaEntry(key: "n", value: .integer(value: -5)),
                MetaEntry(key: "f", value: .float(value: 2.5)),
                MetaEntry(key: "b", value: .boolean(value: true)),
                MetaEntry(key: "t", value: .timestamp(micros: micros)),
            ])
        try db.closeDatabase()

        let reopened = try openDatabase(path: dir.path, durable: false)
        let doc = try XCTUnwrap(try reopened.getCollection(name: "docs").get(id: 7))
        let byKey = Dictionary(uniqueKeysWithValues: doc.metadata.map { ($0.key, $0.value) })
        XCTAssertEqual(byKey["n"], .integer(value: -5))
        XCTAssertEqual(byKey["f"], .float(value: 2.5))
        XCTAssertEqual(byKey["b"], .boolean(value: true))
        XCTAssertEqual(byKey["t"], .timestamp(micros: micros))
        try reopened.closeDatabase()
    }

    func testAddManyIsAllOrNothing() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollection(name: "docs", dimension: 3, bitWidth: 4)
        let good = Record(id: 1, vector: v, text: "a", metadata: [])
        let dup = Record(id: 1, vector: v, text: "dup", metadata: [])
        XCTAssertThrowsError(try c.addMany(records: [good, dup]))
        XCTAssertEqual(try c.count(), 0)
        XCTAssertEqual(try c.addMany(records: [good]), 1)
        try db.closeDatabase()
    }

    func testClosedDatabaseRefusesCalls() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollection(name: "docs", dimension: 3, bitWidth: 4)
        try db.closeDatabase()
        try db.closeDatabase() // closing twice is allowed
        XCTAssertThrowsError(try c.count())
    }

    func testAgentToolsReturnJson() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollection(name: "products", dimension: 3, bitWidth: 4)
        try c.add(id: 1, vector: v, text: "phone",
                  metadata: [text("tenant", "A"), text("category", "elec")])
        let scope = #"{"tenant": "A"}"#
        let r = try c.retrieve(vector: v, topK: 5, whereJson: #"{"category": "elec"}"#, scopeJson: scope)
        XCTAssertEqual(r.hits.count, 1)
        XCTAssertEqual(r.hits.first?.id, 1)
        XCTAssertFalse(try c.fieldsPrompt(scopeJson: nil).isEmpty)
        XCTAssertFalse(try c.describe(scopeJson: scope).isEmpty)
        try db.closeDatabase()
    }

    func testDurableOpenAndRecoveryReport() throws {
        let db = try openDatabase(path: dir.path, durable: true)
        let report = try db.recoveryReport()
        XCTAssertEqual(report.orphanedRowsRemoved, 0)
        try db.flush()
        try db.closeDatabase()
    }

    // Coverage for functions the device suite does not reach yet.

    func testGetManyStatsAndDelete() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollection(name: "docs", dimension: 3, bitWidth: 2)
        try c.add(id: 1, vector: v, text: "a", metadata: [])
        try c.add(id: 2, vector: [0, 1, 0], text: "b", metadata: [])
        XCTAssertEqual(try c.getMany(ids: [1, 2, 99]).map(\.id).sorted(), [1, 2])
        try c.delete(id: 1)
        let s = try c.stats()
        XCTAssertEqual(s.count, 1)
        XCTAssertEqual(s.dimension, 3)
        XCTAssertEqual(s.bitWidth, 2)
        try db.closeDatabase()
    }

    func testCalibrateBeforeFirstAddStillSearches() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollection(name: "docs", dimension: 3, bitWidth: 4)
        try c.calibrate(sample: [1, 0, 0, 0, 1, 0, 0, 0, 1])
        try c.add(id: 1, vector: v, text: "x", metadata: [])
        try c.add(id: 2, vector: [0, 1, 0], text: "y", metadata: [])
        XCTAssertEqual(try c.search(vector: v, topK: 1, filter: nil).first?.id, 1)
        try db.closeDatabase()
    }

    func testAgentToolsFindValuesAndToolSpec() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollection(name: "products", dimension: 3, bitWidth: 4)
        try c.add(id: 1, vector: v, text: "phone", metadata: [text("category", "electronics")])
        try c.add(id: 2, vector: [0, 1, 0], text: "shirt", metadata: [text("category", "clothing")])
        let values = try c.findValues(field: "category", text: "elec", limit: 10, scopeJson: nil)
        XCTAssertTrue(values.contains("electronics"))
        XCTAssertTrue(try c.toolSpec(toolName: "search_products", scopeJson: nil).contains("search_products"))
        XCTAssertTrue(try c.fieldsPrompt(scopeJson: nil).contains("category"))
        try db.closeDatabase()
    }

    func testCollectionManagementAndPath() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        XCTAssertFalse(try db.path().isEmpty)
        _ = try db.createCollection(name: "a", dimension: 3, bitWidth: 4)
        _ = try db.createCollection(name: "b", dimension: 3, bitWidth: 4)
        XCTAssertEqual(try db.listCollections().sorted(), ["a", "b"])
        XCTAssertEqual(try db.getCollection(name: "a").name(), "a")
        XCTAssertThrowsError(try db.getCollection(name: "missing"))
        try db.dropCollection(name: "a")
        XCTAssertEqual(try db.listCollections(), ["b"])
        try db.flush()
        try db.closeDatabase()
    }

    func testRebuildAndRepairOnHealthyCollection() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollection(name: "docs", dimension: 3, bitWidth: 4)
        try c.add(id: 1, vector: v, text: "a", metadata: [])
        let report = try db.rebuild(name: "docs")
        XCTAssertEqual(report.orphanedRowsRemoved, 0)
        XCTAssertEqual(try c.count(), 1)
        try db.closeDatabase()
        let repaired = try repairCollection(path: dir.path, name: "docs")
        XCTAssertTrue(repaired.documentsRemoved.isEmpty)
        XCTAssertTrue(repaired.vectorsRemoved.isEmpty)
    }

    func testReadQuarantineOfMissingFolderThrows() {
        XCTAssertThrowsError(try readQuarantine(dir: dir.path))
    }

    func testKeptVectorsScoreExactly() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        let c = try db.createCollectionKeepingVectors(name: "docs", dimension: 3, bitWidth: 4, keepVectors: true)
        try c.add(id: 1, vector: [0.6, 0.8, 0], text: "match", metadata: [])
        try c.add(id: 2, vector: [0, 1, 0], text: "other", metadata: [])
        let hits = try c.search(vector: [0.6, 0.8, 0], topK: 2, filter: nil)
        XCTAssertEqual(hits.first?.id, 1)
        XCTAssertLessThan(abs((hits.first?.score ?? 0) - 1), 1e-5)
        try db.closeDatabase()
    }

    func testEightBitStorageNeedsKeepVectorsAndSearches() throws {
        let db = try openDatabase(path: dir.path, durable: false)
        XCTAssertThrowsError(try db.createCollectionWithStorage(name: "a", dimension: 3, bitWidth: 4, keepVectors: false, vectorStorage: "quantized8"))
        XCTAssertThrowsError(try db.createCollectionWithStorage(name: "b", dimension: 3, bitWidth: 4, keepVectors: true, vectorStorage: "int4"))
        let c = try db.createCollectionWithStorage(name: "q", dimension: 3, bitWidth: 4, keepVectors: true, vectorStorage: "quantized8")
        try c.add(id: 1, vector: v, text: "hello", metadata: [])
        try c.add(id: 2, vector: [0, 1, 0], text: "bye", metadata: [])
        let hits = try c.search(vector: v, topK: 1, filter: nil)
        XCTAssertEqual(hits.first?.id, 1)
        try db.closeDatabase()
    }
}
