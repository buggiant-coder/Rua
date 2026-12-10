package com.rua.mobile

import android.os.SystemClock
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

/** External-network smoke: use an isolated AVD with no active guest/download cache. */
@RunWith(AndroidJUnit4::class)
class AutomaticRuntimeDeviceTest {
    private val aptEntry = Regex("^deb \\[signed-by=/usr/share/keyrings/debian-archive-keyring\\.gpg\\] https://\\S+ (\\S+) main$")
    private fun aptSuite(line: String): String {
        assertTrue("Staged APT source must be signed and HTTPS: $line", aptEntry.matches(line))
        return aptEntry.matchEntire(line)!!.groupValues[1]
    }
    private fun web(view: View): WebView? {
        if (view is WebView) return view
        if (view is ViewGroup) for (index in 0 until view.childCount) web(view.getChildAt(index))?.let { return it }
        return null
    }
    @Test fun firstLaunchDownloadsTrustedDebianWithoutAnInstallClick() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        assertFalse("This acceptance requires a fresh guest", RuntimeToolchains.ready(context))
        assertFalse("This acceptance must download actual bytes", LinuxRuntimeInstaller.cache(context).exists())
        assertFalse(File(context.filesDir, "usr/bin/bash").exists())
        val started = SystemClock.elapsedRealtime()
        ActivityScenario.launch(MainActivity::class.java).use { activity ->
            val token = PhoneUseBridge.awaitAuthToken(30_000) ?: error("Native resident handshake missing")
            val startup = SystemClock.elapsedRealtime() + 30_000
            while (!RuntimePreparation.running && SystemClock.elapsedRealtime() < startup) SystemClock.sleep(100)
            assertTrue("First launch should prepare automatically: ${LinuxRuntimeInstaller.status}", RuntimePreparation.running)
            activity.recreate()
            assertTrue("Activity recreation observes the existing operation", RuntimePreparation.running)
            var apiReady = false
            while (!apiReady && SystemClock.elapsedRealtime() < startup) {
                val api = URL("http://127.0.0.1:8090/api/models/active").openConnection() as HttpURLConnection
                try {
                    api.connectTimeout = 1000
                    api.readTimeout = 1000
                    api.setRequestProperty("Authorization", "Bearer $token")
                    apiReady = api.responseCode == 200
                } catch (_: java.io.IOException) { SystemClock.sleep(100) }
                finally { api.disconnect() }
            }
            assertTrue("Resident API remains available during installation", apiReady)
            var setupShown = false
            val setupDeadline = SystemClock.elapsedRealtime() + 30_000
            while (!setupShown && SystemClock.elapsedRealtime() < setupDeadline) {
                activity.onActivity {
                    assertNull("Installation must hide the console", web(it.window.decorView))
                    setupShown = it.findViewById<View>(R.id.rua_runtime_setup)?.isShown == true
                }
                SystemClock.sleep(100)
            }
            assertTrue("First run must show the full-screen setup", setupShown)
            val deadline = SystemClock.elapsedRealtime() + 8 * 60_000
            while (!RuntimeToolchains.ready(context) && SystemClock.elapsedRealtime() < deadline) {
                SystemClock.sleep(500)
            }
            assertTrue(LinuxRuntimeInstaller.status, RuntimeToolchains.ready(context))
            var opened = false
            val consoleDeadline = SystemClock.elapsedRealtime() + 30_000
            while (!opened && SystemClock.elapsedRealtime() < consoleDeadline) {
                activity.onActivity {
                    opened = web(it.window.decorView) != null && it.findViewById<View>(R.id.rua_runtime_setup) == null
                }
                SystemClock.sleep(100)
            }
            assertTrue("Ready tools must automatically reveal the console", opened)
            try {
                val log = File(context.filesDir, "runtime/install.log").readText()
                // install-runtime.sh verifies python3/venv itself and only signals the final count.
                assertTrue("The installer must log the chosen signed source: missing RUA_RUNTIME_SOURCE",
                    log.contains("RUA_RUNTIME_SOURCE "))
                assertTrue("The installer must finish the APT transaction: missing RUA_RUNTIME_READY packages=<n>",
                    Regex("RUA_RUNTIME_READY packages=[1-9][0-9]*").containsMatchIn(log))
                val manifest = LinuxRuntimeInstaller.manifest(context)
                assertEquals("Only the rootfs is a manifest-pinned download", listOf(manifest.rootfs), manifest.artifacts)
                assertTrue("Rootfs downloaded by Android UID",
                    LinuxRuntimeInstaller.validCached(File(LinuxRuntimeInstaller.cache(context), manifest.rootfs.sha256), manifest.rootfs))
                val records = RuntimeToolchains.installedRecords(context)
                assertEquals(manifest.toolchains.map { it.name }, records.map { it.name })
                for (declaration in manifest.toolchains) {
                    val record = records.first { it.name == declaration.name }
                    // The installed record must match the resolved version and stay above the manifest floor.
                    assertTrue("${declaration.name} ${record.version} is below floor ${declaration.floor}",
                        RuntimeToolchains.compareVersions(record.version, declaration.floor) >= 0)
                    val marker = org.json.JSONObject(File(context.filesDir,
                        "runtime/debian/usr/local/lib/rua/toolchains/${declaration.name}.json").readText())
                    assertEquals("Installed marker must record the resolved version", record.version, marker.getString("version"))
                    assertTrue("Toolchain artifact must be downloaded and verified by Android UID",
                        LinuxRuntimeInstaller.validCached(File(LinuxRuntimeInstaller.cache(context), record.sha256), record.artifact))
                }
                // The real first install leaves the published APT candidates next to its journal.
                val sources = File(context.filesDir, "runtime/install-packages").listFiles().orEmpty()
                    .filter { it.name.matches(Regex("sources-\\d+\\.list")) }.sortedBy { it.name }
                assertTrue("First install must stage its mirror candidates", sources.isNotEmpty())
                val entries = sources.first().readLines().drop(1).filter { it.isNotBlank() }
                assertEquals("Each candidate pairs the Debian and security archives", 2, entries.size)
                assertEquals(listOf(manifest.suite, "${manifest.suite}-security"), entries.map { aptSuite(it) })
                // A version resolved from the current index, not a manifest-pinned .deb.
                val query = File(context.filesDir, "runtime-test/query")
                query.mkdirs()
                LinuxRuntimeInstaller.guest(context, File(context.filesDir, "runtime/debian"), query, { false },
                    listOf("/bin/bash", "-c",
                        "{ dpkg-query -W -f='\${Version}' openssl; echo; dpkg-query -W -f='\${db:Status-Abbrev}' openssl; } > /root/runtime-test-dpkg.txt"))
                val fields = File(context.filesDir, "guest-home/runtime-test-dpkg.txt").readLines().map { it.trim() }
                assertTrue("dpkg-query must report the installed openssl version: $fields",
                    fields.size >= 2 && fields[0].isNotBlank())
                assertTrue("openssl version must be a real Debian version: ${fields[0]}",
                    fields[0].matches(Regex("[0-9][A-Za-z0-9.+~:-]*")))
                assertTrue("openssl must be fully installed: ${fields[1]}", fields[1].startsWith("ii"))
                LinuxRuntimeInstaller.atomicText(File(context.filesDir, "runtime-test/first-install.json"),
                    org.json.JSONObject().put("elapsed_ms", SystemClock.elapsedRealtime() - started)
                        .put("download_bytes", RuntimeMirrorDownloader.receivedBytes.get())
                        .put("requests", RuntimeMirrorDownloader.requests.get())
                        .put("openssl_version", fields[0]).put("runtime_ready_packages", log.substringAfterLast("RUA_RUNTIME_READY packages=").substringBefore('\n').trim().toIntOrNull()).toString())
            } catch (failure: Throwable) {
                RuntimeInstallDiagnostics.dump(context, "first-install")
                throw failure
            }
        }
    }
}
