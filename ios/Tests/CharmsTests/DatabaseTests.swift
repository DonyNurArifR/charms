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
}
