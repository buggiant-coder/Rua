package com.rua.mobile

import android.content.Context
import android.os.SystemClock
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import java.io.Closeable
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Device acceptance for the signed-APT install path: schema 2 rejection, mirror
 * probing over loopback HTTP, and the APT source contract published to the guest.
 */
@RunWith(AndroidJUnit4::class)
class RuntimeAptInstallDeviceTest {
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext

    private fun shippedManifest(): String =
        context.assets.open("runtime-manifest.json").bufferedReader().use { it.readText() }

    private fun mutated(transform: (JSONObject) -> Unit): String {
        val json = JSONObject(shippedManifest())
        transform(json)
        return json.toString()
    }

    private fun rejection(case: String, text: String): Exception {
        try {
            val manifest = LinuxRuntimeInstaller.parseManifest(text)
            fail("$case must be rejected, but parsed ${manifest.id}")
        } catch (failure: Exception) {
            return failure
        }
        error("unreachable")
    }

    @Test fun rejectsUnsupportedSchema() {
        val failure = rejection("schema 1", mutated { it.put("schema", 1) })
        assertTrue("Schema failure must come from the version check: ${failure.message}",
            failure is IllegalArgumentException && failure.message.orEmpty().contains("清单版本"))
    }

    @Test fun rejectsMissingCaBundle() {
        val failure = rejection("missing caBundle", mutated { it.remove("caBundle") })
        assertTrue("Missing CA bundle must name the missing member: ${failure.message}",
            failure.message.orEmpty().contains("caBundle"))
    }

    @Test fun rejectsPlainHttpPackageSource() {
        val failure = rejection("http source", mutated {
            it.getJSONObject("packageSources").getJSONArray("debian").put(0, "http://deb.debian.org/debian/")
        })
        assertTrue("Plain HTTP sources must be refused: ${failure.message}",
            failure is IllegalArgumentException && failure.message.orEmpty().contains("HTTPS"))
    }

    @Test fun rejectsIllegalSeedName() {
        val failure = rejection("illegal seed", mutated { it.getJSONArray("packageSeeds").put(0, "../bin/sh") })
        assertTrue("Illegal package seeds must be refused: ${failure.message}",
            failure is IllegalArgumentException && failure.message.orEmpty().contains("种子"))
    }

    @Test fun rejectsIllegalVersionFloor() {
        val failure = rejection("illegal floor", mutated { it.getJSONObject("versionFloor").put("openssl", "latest") })
        assertTrue("Illegal version floors must be refused: ${failure.message}",
            failure is IllegalArgumentException && failure.message.orEmpty().contains("版本下限"))
    }

    @Test fun acceptsShippedSchemaTwoManifest() {
        val manifest = LinuxRuntimeInstaller.parseManifest(shippedManifest())
        assertEquals("trixie", manifest.suite)
        assertEquals(listOf("debian", "security"), manifest.packageSources.keys.sorted())
        assertNotNull(manifest.packageSeeds.firstOrNull { it == "openssl" })
        assertNotNull(manifest.versionFloor["python3"])
        assertTrue("Every shipped archive base is HTTPS", manifest.packageSources.values.flatten().all {
            it.startsWith("https://") && it.endsWith("/")
        })
    }

    @Test fun probeKeepsOnlyServingMirrorsFastestFirst() {
        FixtureServer().use { fixture ->
            val archive = RuntimeMirrorDownloader.Archive("debian", "dists/trixie/InRelease", listOf(
                RuntimeMirrorDownloader.Mirror("slow", fixture.base + "/slow"),
                RuntimeMirrorDownloader.Mirror("missing", fixture.base + "/missing"),
                RuntimeMirrorDownloader.Mirror("fast", fixture.base + "/fast"),
            ))
            val ranked = RuntimeMirrorDownloader({ false }, {}, allowLoopbackHttp = true).use { it.probe(listOf(archive)) }
            assertEquals(1, ranked.size)
            assertEquals("debian", ranked[0].name)
            assertEquals("Only HTTP 200 mirrors survive, ordered by measured latency",
                listOf("fast", "slow"), ranked[0].mirrors.map { it.name })
        }
    }

    @Test fun probeFailureMessageNamesTheMirror() {
        FixtureServer().use { fixture ->
            val archive = RuntimeMirrorDownloader.Archive("security", "dists/trixie-security/InRelease", listOf(
                RuntimeMirrorDownloader.Mirror("broken-mirror", fixture.base + "/missing"),
            ))
            try {
                RuntimeMirrorDownloader({ false }, {}, allowLoopbackHttp = true).use { it.probe(listOf(archive)) }
                fail("A mirror without InRelease must not be selected")
            } catch (failure: IllegalStateException) {
                assertTrue("Failure must name the mirror: ${failure.message}",
                    failure.message.orEmpty().contains("broken-mirror"))
                assertTrue("Failure must carry the HTTP status: ${failure.message}",
                    failure.message.orEmpty().contains("404"))
            }
        }
    }

    @Test fun publishedAptSourcesUseHttpsAndTrixieSecurity() {
        val manifest = LinuxRuntimeInstaller.manifest(context)
        assertEquals("trixie", manifest.suite)
        val keyring = "/usr/share/keyrings/debian-archive-keyring.gpg"
        // Same shape RuntimePreparation.download() hands to the installer for each ranked mirror pair.
        val candidate = LinuxRuntimeInstaller.PackageSourceCandidate("debian=fixture security=fixture", listOf(
            "deb [signed-by=$keyring] ${manifest.packageSources.getValue("debian").first()} ${manifest.suite} main",
            "deb [signed-by=$keyring] ${manifest.packageSources.getValue("security").first()} ${manifest.suite}-security main",
        ))
        val destination = File(context.filesDir, "runtime-test/apt-sources")
        destination.deleteRecursively()
        try {
            LinuxRuntimeInstaller.stageInstallerInputs(context, manifest, destination, listOf(candidate))
            val lines = File(destination, "sources-1.list").readLines()
            assertEquals("The first line is the diagnostic label", "# debian=fixture security=fixture", lines.first())
            val pattern = Regex("^deb \\[signed-by=/usr/share/keyrings/debian-archive-keyring\\.gpg\\] https://\\S+ (\\S+) main$")
            val entries = lines.drop(1).filter { it.isNotBlank() }
            assertEquals(2, entries.size)
            entries.forEach { assertTrue("APT source must be signed and HTTPS: $it", pattern.matches(it)) }
            assertEquals(listOf("trixie", "trixie-security"), entries.map { pattern.matchEntire(it)!!.groupValues[1] })
            assertTrue("Guest sources must never fall back to plain HTTP", entries.none { " http://" in it })
        } finally {
            destination.deleteRecursively()
        }
    }

    /** Minimal loopback HTTP fixture: /fast → 200, /slow → 200 after 600 ms, /missing → 404. */
    private class FixtureServer : Closeable {
        private val socket = ServerSocket(0, 16, InetAddress.getByName("127.0.0.1"))
        private val pool = Executors.newFixedThreadPool(8)
        private val running = AtomicBoolean(true)
        val base = "http://127.0.0.1:${socket.localPort}"

        init {
            Thread {
                while (running.get()) {
                    val client = try { socket.accept() } catch (_: Exception) { break }
                    pool.execute { serve(client) }
                }
            }.apply { isDaemon = true }.start()
        }

        private fun serve(client: Socket) = client.use { connection ->
            val reader = connection.getInputStream().bufferedReader()
            val request = reader.readLine() ?: return@use
            val path = request.split(' ').getOrNull(1).orEmpty()
            var header = reader.readLine()
            while (!header.isNullOrEmpty()) header = reader.readLine()
            val status = when {
                path.startsWith("/missing/") -> 404
                path.startsWith("/slow/") -> { SystemClock.sleep(600); 200 }
                path.startsWith("/fast/") -> 200
                else -> 404
            }
            connection.getOutputStream().use { output ->
                output.write(("HTTP/1.1 $status ${if (status == 200) "OK" else "Not Found"}\r\n" +
                    "Content-Length: 0\r\nConnection: close\r\n\r\n").toByteArray())
            }
        }

        override fun close() {
            running.set(false)
            runCatching { socket.close() }
            pool.shutdownNow()
        }
    }
}

/** Dumps installer journals and worker stacks under files/runtime-test/ when a device run fails. */
internal object RuntimeInstallDiagnostics {
    fun dump(context: Context, reason: String) {
        val target = File(context.filesDir, "runtime-test/diagnostics-$reason")
        target.mkdirs()
        for (name in listOf("runtime/install.log", "runtime/preparation.json", "runtime/installation.json", "runtime/update.json")) {
            val source = File(context.filesDir, name)
            if (source.isFile) runCatching { source.copyTo(File(target, source.name), overwrite = true) }
        }
        val threads = Thread.getAllStackTraces().filter { (_, stack) ->
            stack.any { it.className.contains("RuntimePreparation") || it.className.contains("LinuxRuntimeInstaller") }
        }.entries.joinToString("\n") { (thread, stack) -> "${thread.name} ${thread.state}\n" + stack.joinToString("\n") }
        runCatching { LinuxRuntimeInstaller.atomicText(File(target, "threads.txt"), threads) }
    }
}
