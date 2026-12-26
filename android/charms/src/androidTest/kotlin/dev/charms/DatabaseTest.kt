package dev.charms

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.charms_mobile.Filter
import uniffi.charms_mobile.MetaEntry
import uniffi.charms_mobile.MetaValue
import uniffi.charms_mobile.Record
import uniffi.charms_mobile.openDatabase
import java.io.File

// Runs on a device or emulator, through the same generated bindings an app uses.
@RunWith(AndroidJUnit4::class)
class DatabaseTest {
    private lateinit var dir: File
    private val v = floatArrayOf(1f, 0f, 0f).toList()

    @Before
    fun setUp() {
        dir = File(InstrumentationRegistry.getInstrumentation().targetContext.filesDir, "charms-test-${System.nanoTime()}")
    }

    @After
    fun tearDown() {
        dir.deleteRecursively()
    }

    private fun text(key: String, value: String) = MetaEntry(key, MetaValue.Text(value))

    @Test
    fun addSearchAndGet() {
        val db = openDatabase(dir.absolutePath, false)
        val c = db.createCollection("docs", 3uL, 4uL)
        c.add(1uL, v, "hello", listOf(text("tenant", "A")))
        c.add(2uL, listOf(0f, 1f, 0f), "bye", listOf(text("tenant", "B")))

        val hits = c.search(v, 1uL, null)
        assertEquals(1uL, hits[0].id)
        assertEquals("hello", hits[0].text)
        assertEquals("hello", c.get(1uL)!!.text)
        assertNull(c.get(99uL))
        db.closeDatabase()
    }

    @Test
    fun filtersNarrowTheSearch() {
        val db = openDatabase(dir.absolutePath, false)
        val c = db.createCollection("docs", 3uL, 4uL)
        c.add(1uL, v, "a", listOf(text("tenant", "A")))
        c.add(2uL, v, "b", listOf(text("tenant", "B")))
        val onlyA = Filter.Eq("tenant", MetaValue.Text("A"))
        val ids = c.search(v, 10uL, onlyA).map { it.id }.sorted()
        assertEquals(listOf(1uL), ids)
        db.closeDatabase()
    }

    @Test
    fun metadataTypesSurviveAReopen() {
        val micros = 1_767_225_600_123_456L
        val db = openDatabase(dir.absolutePath, true)
        db.createCollection("docs", 3uL, 4uL).add(
            7uL, v, "typed",
            listOf(
                MetaEntry("n", MetaValue.Integer(-5)),
                MetaEntry("f", MetaValue.Float(2.5)),
                MetaEntry("b", MetaValue.Boolean(true)),
                MetaEntry("t", MetaValue.Timestamp(micros)),
            ),
        )
        db.closeDatabase()

        val reopened = openDatabase(dir.absolutePath, false)
        val doc = reopened.getCollection("docs").get(7uL)!!
        val byKey = doc.metadata.associateBy { it.key }
        assertEquals(MetaValue.Integer(-5), byKey["n"]!!.value)
        assertEquals(MetaValue.Float(2.5), byKey["f"]!!.value)
        assertEquals(MetaValue.Boolean(true), byKey["b"]!!.value)
        assertEquals(MetaValue.Timestamp(micros), byKey["t"]!!.value)
        reopened.closeDatabase()
    }

    @Test
    fun addManyIsAllOrNothing() {
        val db = openDatabase(dir.absolutePath, false)
        val c = db.createCollection("docs", 3uL, 4uL)
        val good = Record(1uL, v, "a", emptyList())
        val dup = Record(1uL, v, "dup", emptyList())
        var failed = false
        try {
            c.addMany(listOf(good, dup))
        } catch (e: Exception) {
            failed = true
        }
        assertTrue(failed)
        assertEquals(0uL, c.count())
        assertEquals(1uL, c.addMany(listOf(good)))
        db.closeDatabase()
    }

    @Test
    fun closedDatabaseRefusesCalls() {
        val db = openDatabase(dir.absolutePath, false)
        val c = db.createCollection("docs", 3uL, 4uL)
        db.closeDatabase()
        db.closeDatabase()
        var refused = false
        try {
            c.count()
        } catch (e: Exception) {
            refused = true
        }
        assertTrue(refused)
    }

    @Test
    fun agentToolsReturnJson() {
        val db = openDatabase(dir.absolutePath, false)
        val c = db.createCollection("products", 3uL, 4uL)
        c.add(1uL, v, "phone", listOf(text("tenant", "A"), text("category", "elec")))
        val scope = """{"tenant": "A"}"""
        val r = c.retrieve(v, 5uL, """{"category": "elec"}""", scope)
        assertEquals(1, r.hits.size)
        assertEquals(1uL, r.hits[0].id)
        assertNotNull(c.describe(scope))
        assertFalse(c.fieldsPrompt(null).isEmpty())
        db.closeDatabase()
    }

    @Test
    fun durableOpenAndRecoveryReport() {
        val db = openDatabase(dir.absolutePath, true)
        val report = db.recoveryReport()
        assertEquals(0uL, report.orphanedRowsRemoved)
        db.flush()
        db.closeDatabase()
    }

    @Test
    fun keptVectorsScoreExactly() {
        val db = openDatabase(dir.path, false)
        val c = db.createCollectionKeepingVectors("docs", 3uL, 4uL, true)
        c.add(1uL, listOf(0.6f, 0.8f, 0f), "match", emptyList())
        c.add(2uL, listOf(0f, 1f, 0f), "other", emptyList())
        val hits = c.search(listOf(0.6f, 0.8f, 0f), 2uL, null)
        assertEquals(1uL, hits[0].id)
        assertTrue(kotlin.math.abs(hits[0].score - 1f) < 1e-5f)
        db.closeDatabase()
    }

    @Test
    fun eightBitStorageNeedsKeepVectorsAndSearches() {
        val db = openDatabase(dir.absolutePath, false)
        try {
            db.createCollectionWithStorage("a", 3uL, 4uL, false, "quantized8")
            assertTrue("8-bit storage without keepVectors must be refused", false)
        } catch (e: Exception) {
            assertTrue(e.message.orEmpty().isNotEmpty())
        }
        try {
            db.createCollectionWithStorage("b", 3uL, 4uL, true, "int4")
            assertTrue("an unknown storage name must be refused", false)
        } catch (e: Exception) {
            assertTrue(e.message.orEmpty().isNotEmpty())
        }
        val c = db.createCollectionWithStorage("q", 3uL, 4uL, true, "quantized8")
        c.add(1uL, v, "hello", emptyList())
        c.add(2uL, listOf(0f, 1f, 0f), "bye", emptyList())
        val hits = c.search(v, 1uL, null)
        assertEquals(1uL, hits.first().id)
        db.closeDatabase()
    }
}
