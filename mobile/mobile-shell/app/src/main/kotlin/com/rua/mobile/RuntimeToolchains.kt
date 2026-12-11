package com.rua.mobile

import android.content.Context
import android.system.Os
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.net.URI
import java.util.UUID
import java.util.concurrent.CancellationException

/**
 * Resolves and installs the latest supported Node/uv at install time.
 *
 * The APK only carries the upstream index, a version floor, and mirror bases. Domestic
 * mirrors resolve and serve materials first; each upstream host is contacted only after
 * every domestic source failed. Every artifact is still checked by size + SHA-256,
 * extracted, and probed by running its commands inside the guest.
 *
 * Endpoints: uv resolves from the Tsinghua PEP 503 simple index (one request yields the
 * version, filename, and sha256), falling back to the PyPI release RSS plus per-version
 * JSON. Node resolves its index and SHASUMS256.txt from Tsinghua/npmmirror first, falling
 * back to nodejs.org.
 */
internal object RuntimeToolchains {
    private const val planName = "toolchains.json"
    private const val bind = "/run/rua-toolchain"

    /** One installed toolchain: the resolved identity recorded only after a successful probe. */
    data class Record(
        val name: String,
        val version: String,
        val file: String,
        val size: Long,
        val sha256: String,
        val format: String,
        val directory: String,
    ) {
        val artifact get() = LinuxRuntimeInstaller.Artifact(file, size, sha256)
    }

    private data class Candidate(
        val version: String,
        val artifact: LinuxRuntimeInstaller.Artifact,
        val path: String,
        val officialName: String,
        val officialUrl: String,
    )

    private fun root(context: Context) = File(context.filesDir, "runtime/debian")
    private fun tools(context: Context) = File(root(context), "usr/local/lib/rua/toolchains")
    private fun marker(context: Context, name: String) = File(tools(context), "$name.json")
    private fun plan(context: Context) = File(LinuxRuntimeInstaller.cache(context), planName)

    fun declarations(context: Context): List<LinuxRuntimeInstaller.Toolchain> = LinuxRuntimeInstaller.manifest(context).toolchains

    fun ready(context: Context): Boolean =
        LinuxRuntimeInstaller.ready(context) && declarations(context).all { installed(context, it) }

    /**
     * An existing toolchain stays usable when its recorded version is at or above the
     * manifest floor and every command still points into its content-addressed directory.
     */
    fun compatible(context: Context): Boolean = runCatching {
        val root = root(context)
        val manifest = LinuxRuntimeInstaller.manifest(context)
        LinuxRuntimeInstaller.ready(context) &&
            File(root, "etc/os-release").readText().lineSequence().any { it == "VERSION_ID=\"${manifest.debian}\"" } &&
            File(root, "usr/bin/python${manifest.python}").canExecute() &&
            declarations(context).all { declaration ->
                val record = markerRecord(context, declaration) ?: return@all false
                val destination = File(tools(context), record.sha256)
                record.sha256.matches(Regex("[a-f0-9]{64}")) &&
                    compareVersions(record.version, declaration.floor) >= 0 &&
                    destination.isDirectory &&
                    declaration.commands.all { (name, relative) ->
                        val command = File(root, "usr/local/bin/$name")
                        val target = LinuxRuntimeInstaller.guestFile(destination, record.directory + "/" + relative)
                        command.canExecute() && target.isFile &&
                            command.canonicalPath == target.canonicalPath &&
                            command.canonicalPath.startsWith(destination.path + "/")
                    }
            }
    }.getOrDefault(false)

    private fun installed(context: Context, declaration: LinuxRuntimeInstaller.Toolchain): Boolean = runCatching {
        val record = markerRecord(context, declaration) ?: return false
        val destination = File(tools(context), record.sha256)
        declaration.commands.all { (name, relative) ->
            val target = LinuxRuntimeInstaller.guestFile(destination, record.directory + "/" + relative)
            val link = File(root(context), "usr/local/bin/$name")
            target.isFile && target.canExecute() && link.canonicalFile == target.canonicalFile
        }
    }.getOrDefault(false)

    private fun markerRecord(context: Context, declaration: LinuxRuntimeInstaller.Toolchain): Record? = runCatching {
        val value = JSONObject(marker(context, declaration.name).readText())
        record(value).also { require(it.name == declaration.name) }
    }.getOrNull()

    /** Records of installed toolchains, used by device acceptance and diagnostics. */
    fun installedRecords(context: Context): List<Record> =
        declarations(context).mapNotNull { markerRecord(context, it) }

    /** Offline bundles carry the identity resolved by the build host. */
    fun parseBundleRecords(context: Context, bundle: JSONObject): List<Record> {
        val values = bundle.optJSONArray("toolchains") ?: return emptyList()
        val declarations = declarations(context).associateBy { it.name }
        return (0 until values.length()).map { index ->
            val value = values.getJSONObject(index)
            val declaration = declarations.getValue(value.getString("name"))
            val version = value.getString("version")
            Record(
                name = declaration.name,
                version = version,
                file = value.getString("file"),
                size = value.getLong("size"),
                sha256 = value.getString("sha256"),
                format = value.getString("format"),
                directory = declaration.directory.replace("{version}", version),
            )
        }
    }

    /** Publish the verified download plan so installation never guesses a version from a filename. */
    fun publish(context: Context, records: List<Record>) {
        val array = org.json.JSONArray()
        for (record in records) {
            check(LinuxRuntimeInstaller.validCached(File(LinuxRuntimeInstaller.cache(context), record.sha256), record.artifact)) {
                "材料未通过校验：${record.file}"
            }
            array.put(recordJson(record))
        }
        LinuxRuntimeInstaller.atomicText(plan(context), array.toString())
    }

    fun resolveAndDownload(context: Context, downloader: RuntimeMirrorDownloader, cancelled: () -> Boolean = { false }): List<Record> {
        val records = declarations(context).map { declaration ->
            val candidates = candidates(declaration, downloader)
            check(candidates.isNotEmpty()) { "没有可用的 ${declaration.name} 版本（版本下限 ${declaration.floor}）" }
            var last: Exception? = null
            for (candidate in candidates) {
                if (cancelled()) throw CancellationException("已取消环境准备")
                try {
                    val mirrors = declaration.mirrors.map { base ->
                        RuntimeMirrorDownloader.Source(mirrorName(base), artifactUrl(base, candidate.path))
                    }
                    LinuxRuntimeInstaller.report("正在下载 ${declaration.name} ${candidate.version}")
                    downloadArtifact(
                        downloader,
                        candidate.artifact,
                        File(LinuxRuntimeInstaller.cache(context), candidate.artifact.sha256),
                        mirrors,
                        RuntimeMirrorDownloader.Source(candidate.officialName, candidate.officialUrl),
                    )
                    return@map Record(
                        name = declaration.name,
                        version = candidate.version,
                        file = candidate.artifact.file,
                        size = candidate.artifact.size,
                        sha256 = candidate.artifact.sha256,
                        format = declaration.format,
                        directory = declaration.directory.replace("{version}", candidate.version),
                    )
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    last = error
                }
            }
            error("无法安装 ${declaration.name} ${candidates.first().version}：${last?.message}")
        }
        publish(context, records)
        return records
    }

    private fun candidates(declaration: LinuxRuntimeInstaller.Toolchain, downloader: RuntimeMirrorDownloader): List<Candidate> =
        when (declaration.provider) {
            "pypi" -> uvCandidates(declaration, downloader)
            "nodejs-dist" -> nodeVersions(declaration, downloader).mapNotNull { version ->
                attempt { nodeCandidate(declaration, version, downloader) }
            }
            else -> error("不支持的解析器：${declaration.provider}")
        }

    /** Domestic simple index: one request yields the version, filename, and sha256. */
    private const val tunaUvIndex = "https://pypi.tuna.tsinghua.edu.cn/simple/uv/"
    private val hrefPattern = Regex("href=\"([^\"]+)\"")
    private val uvWheelVersion = Regex("^uv-([0-9]+(?:\\.[0-9]+)+)-")

    internal data class UvWheel(val version: String, val file: String, val path: String, val sha256: String)

    /** Resolves arm64 uv wheels from a PEP 503 simple index, newest version first, one wheel per version. */
    internal fun parseTunaUvIndex(html: String, floor: String): List<UvWheel> =
        hrefPattern.findAll(html).mapNotNull { match ->
            val href = match.groupValues[1]
            val file = href.substringBefore('#').substringAfterLast('/')
            val sha = href.substringAfter('#', "")
                .takeIf { it.startsWith("sha256=") }?.removePrefix("sha256=")?.lowercase()
            val version = uvWheelVersion.find(file)?.groupValues?.get(1)
            val path = runCatching { URI(tunaUvIndex).resolve(href.substringBefore('#')).path }.getOrNull()
            if (!file.endsWith(".whl") || !file.contains("aarch64") || version == null ||
                sha == null || !sha.matches(Regex("[a-f0-9]{64}")) ||
                compareVersions(version, floor) < 0 || path == null || !path.startsWith("/packages/")) {
                null
            } else {
                UvWheel(version, file, path, sha)
            }
        }
            .distinctBy { it.file }
            .sortedWith { left, right ->
                val byVersion = compareVersions(right.version, left.version)
                if (byVersion != 0) byVersion
                else (if (left.file.contains("manylinux")) 0 else 1) - (if (right.file.contains("manylinux")) 0 else 1)
            }
            .distinctBy { it.version }
            .take(3)
            .toList()

    /** Resolve from the domestic simple index first; RSS + per-version JSON is the fallback. */
    private fun uvCandidates(declaration: LinuxRuntimeInstaller.Toolchain, downloader: RuntimeMirrorDownloader): List<Candidate> {
        val simplified = try {
            val html = String(
                downloader.metadata(RuntimeMirrorDownloader.Source("清华 PyPI 镜像", tunaUvIndex), 8 shl 20, 12_000),
                Charsets.UTF_8,
            )
            parseTunaUvIndex(html, declaration.floor).mapNotNull { wheel -> attempt { uvWheelCandidate(declaration, wheel, downloader) } }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            Log.w("RuaRuntime", "清华 simple 索引不可用，改用 PyPI RSS", error)
            emptyList()
        }
        if (simplified.isNotEmpty()) return simplified
        return uvRssVersions(declaration, downloader).mapNotNull { version -> attempt { uvCandidate(declaration, version, downloader) } }
    }

    private fun uvWheelCandidate(
        declaration: LinuxRuntimeInstaller.Toolchain,
        wheel: UvWheel,
        downloader: RuntimeMirrorDownloader,
    ): Candidate {
        val mirrors = declaration.mirrors.map { base ->
            RuntimeMirrorDownloader.Source(mirrorName(base), artifactUrl(base, wheel.path))
        }
        val official = RuntimeMirrorDownloader.Source("PyPI 官方", "https://files.pythonhosted.org" + wheel.path)
        val size = domesticFirstLength(downloader, mirrors, official)
        return Candidate(wheel.version, LinuxRuntimeInstaller.Artifact(wheel.file, size, wheel.sha256), wheel.path, "PyPI 官方", official.url)
    }

    private fun uvRssVersions(declaration: LinuxRuntimeInstaller.Toolchain, downloader: RuntimeMirrorDownloader): List<String> {
        val rss = String(downloader.metadata(RuntimeMirrorDownloader.Source("PyPI", declaration.index), 1 shl 20, 8_000), Charsets.UTF_8)
        return Regex("<title>\\s*([^<]+?)\\s*</title>").findAll(rss)
            .map { it.groupValues[1].trim() }
            .filter { it.matches(Regex("[0-9]+(\\.[0-9]+)*")) && compareVersions(it, declaration.floor) >= 0 }
            .distinct()
            .sortedWith { left, right -> compareVersions(right, left) }
            .take(3)
            .toList()
    }

    private fun uvCandidate(declaration: LinuxRuntimeInstaller.Toolchain, version: String, downloader: RuntimeMirrorDownloader): Candidate {
        val base = declaration.index.substringBefore("/rss/", missingDelimiterValue = "")
        check(base.startsWith("https://")) { "PyPI 索引地址不合法" }
        val url = "$base/pypi/${declaration.name}/$version/json"
        val json = JSONObject(String(downloader.metadata(RuntimeMirrorDownloader.Source("PyPI", url), 2 shl 20, 8_000), Charsets.UTF_8))
        val files = json.getJSONArray("urls")
        val wheels = (0 until files.length()).map { files.getJSONObject(it) }
            .filter {
                val filename = it.getString("filename")
                filename.endsWith(".whl") && filename.contains("aarch64") && filename.contains("-$version-")
            }
            .sortedBy { if (it.getString("filename").contains("manylinux")) 0 else 1 }
        val wheel = wheels.firstOrNull() ?: error("PyPI $version 未提供 ARM64 wheel")
        val download = URI(wheel.getString("url"))
        val path = download.path
        check(path.startsWith("/packages/")) { "PyPI wheel 地址不合法" }
        val artifact = LinuxRuntimeInstaller.Artifact(
            wheel.getString("filename"),
            wheel.getLong("size").also { check(it > 0) },
            wheel.getJSONObject("digests").getString("sha256").also { check(it.matches(Regex("[a-f0-9]{64}"))) },
        )
        return Candidate(version, artifact, path, "PyPI 官方", wheel.getString("url"))
    }

    /** Domestic mirrors first; the nodejs.org index/SHASUMS are consulted only after every mirror fails. */
    internal fun nodeIndexUrls(index: String, mirrors: List<String>): List<String> =
        (mirrors.map { it.trimEnd('/') + "/index.json" } + index).distinct()

    internal fun nodeSumsUrls(index: String, mirrors: List<String>, version: String): List<String> {
        val officialBase = index.removeSuffix("index.json")
        return (mirrors.map { it.trimEnd('/') + "/v$version/SHASUMS256.txt" } + (officialBase + "v$version/SHASUMS256.txt")).distinct()
    }

    private fun nodeVersions(declaration: LinuxRuntimeInstaller.Toolchain, downloader: RuntimeMirrorDownloader): List<String> {
        val indexes = nodeIndexUrls(declaration.index, declaration.mirrors)
        val failures = mutableListOf<String>()
        for (url in indexes) {
            try {
                val text = String(downloader.metadata(RuntimeMirrorDownloader.Source("Node 索引", url), 4 shl 20, 12_000), Charsets.UTF_8)
                val entries = org.json.JSONArray(text)
                return (0 until entries.length()).map { entries.getJSONObject(it) }
                    .filter {
                        val version = it.getString("version").removePrefix("v")
                        val files = it.optJSONArray("files") ?: org.json.JSONArray()
                        !version.contains('-') &&
                            compareVersions(version, declaration.floor) >= 0 &&
                            (0 until files.length()).any { index -> files.getString(index) == "linux-arm64" }
                    }
                    .map { it.getString("version").removePrefix("v") }
                    .distinct()
                    .sortedWith { left, right -> compareVersions(right, left) }
                    .take(3)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                Log.w("RuaRuntime", "Node 版本索引不可用：$url", error)
                failures.add("$url: ${error.message}")
            }
        }
        error("无法获取 Node 版本索引：${failures.joinToString("；")}")
    }

    private fun nodeCandidate(declaration: LinuxRuntimeInstaller.Toolchain, version: String, downloader: RuntimeMirrorDownloader): Candidate {
        val officialBase = declaration.index.removeSuffix("index.json")
        check(officialBase != declaration.index && officialBase.endsWith("/")) { "Node 索引地址不合法" }
        val file = "node-v$version-linux-arm64.tar.gz"
        val path = "v$version/$file"
        var sha: String? = null
        var failure: Exception? = null
        for (url in nodeSumsUrls(declaration.index, declaration.mirrors, version)) {
            try {
                val text = String(downloader.metadata(RuntimeMirrorDownloader.Source("Node 校验和", url), 1 shl 20, 8_000), Charsets.UTF_8)
                sha = text.lineSequence().mapNotNull { line ->
                    val parts = line.trim().split(Regex("\\s+"))
                    if (parts.size >= 2 && parts[1].removePrefix("*") == file && parts[0].matches(Regex("[a-f0-9]{64}"))) parts[0] else null
                }.firstOrNull()
                if (sha != null) break
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                Log.w("RuaRuntime", "Node 校验和不可用：$url", error)
                failure = error
            }
        }
        check(sha != null) { "无法校验 Node $version：${failure?.message}" }
        val mirrors = declaration.mirrors.map { RuntimeMirrorDownloader.Source(mirrorName(it), artifactUrl(it, path)) }
        val official = RuntimeMirrorDownloader.Source("Node 官方", officialBase + path)
        val size = domesticFirstLength(downloader, mirrors, official)
        return Candidate(version, LinuxRuntimeInstaller.Artifact(file, size, sha), path, "Node 官方", official.url)
    }

    /** Mirror bases and package paths may or may not carry the separator; join them exactly once. */
    internal fun artifactUrl(base: String, path: String): String = base.trimEnd('/') + "/" + path.trimStart('/')

    /** Latency is compared only among domestic mirrors; the official host is a fallback. */
    private fun domesticFirstLength(
        downloader: RuntimeMirrorDownloader,
        mirrors: List<RuntimeMirrorDownloader.Source>,
        official: RuntimeMirrorDownloader.Source,
    ): Long = try {
        downloader.contentLength(mirrors)
    } catch (error: CancellationException) {
        throw error
    } catch (error: Exception) {
        Log.w("RuaRuntime", "国内镜像未提供材料大小，改用 ${official.name}", error)
        downloader.contentLength(listOf(official))
    }

    private fun downloadArtifact(
        downloader: RuntimeMirrorDownloader,
        artifact: LinuxRuntimeInstaller.Artifact,
        target: File,
        mirrors: List<RuntimeMirrorDownloader.Source>,
        official: RuntimeMirrorDownloader.Source,
    ) {
        try {
            downloader.download(artifact, target, mirrors)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            Log.w("RuaRuntime", "国内镜像未能提供 ${artifact.file}，改用 ${official.name}", error)
            downloader.download(artifact, target, listOf(official))
        }
    }

    private inline fun <T> attempt(block: () -> T): T? = try {
        block()
    } catch (error: CancellationException) {
        throw error
    } catch (_: Exception) {
        null
    }

    private fun mirrorName(base: String): String = runCatching { URI(base).host }.getOrNull() ?: base

    @Synchronized
    fun installCached(context: Context, replaceManaged: Boolean = false, cancelled: () -> Boolean = { false }) {
        check(LinuxRuntimeInstaller.ready(context)) { "Debian 尚未就绪" }
        val root = root(context)
        val tools = tools(context).apply { mkdirs() }
        val bin = File(root, "usr/local/bin").apply { mkdirs() }
        val cache = LinuxRuntimeInstaller.cache(context)
        val planned = runCatching {
            val array = org.json.JSONArray(plan(context).readText())
            (0 until array.length()).map { record(array.getJSONObject(it)) }.associateBy { it.name }
        }.getOrDefault(emptyMap())
        fun checkCancelled() { if (cancelled()) throw CancellationException("已取消环境准备") }
        for (declaration in declarations(context)) {
            checkCancelled()
            if (installed(context, declaration)) continue
            val record = planned[declaration.name] ?: error("工具链版本尚未解析：${declaration.name}")
            require(record.format == declaration.format) { "工具链格式不符：${declaration.name}" }
            require(record.sha256.matches(Regex("[a-f0-9]{64}"))) { "工具链摘要不合法：${declaration.name}" }
            require(compareVersions(record.version, declaration.floor) >= 0) {
                "${declaration.name} ${record.version} 低于版本下限 ${declaration.floor}"
            }
            val artifact = record.artifact
            val source = File(cache, artifact.sha256)
            check(LinuxRuntimeInstaller.validCached(source, artifact)) { "缺失或损坏的材料：${artifact.file}" }
            check(tools.usableSpace >= artifact.size * 5) { "存储空间不足，无法安装 ${declaration.name}" }
            val journalFile = File(tools, "${declaration.name}.installation.json")
            if (journalFile.isFile) {
                val previous = JSONObject(journalFile.readText())
                val operation = previous.getString("operation_id")
                require(UUID.fromString(operation).toString() == operation)
                val owned = File(tools, ".staging-$operation")
                if (owned.exists()) LinuxRuntimeInstaller.removeStaging(owned)
                NativePayload.syncDirectory(tools)
            }
            val destination = File(tools, artifact.sha256)
            if (destination.exists()) LinuxRuntimeInstaller.removeStaging(destination)
            LinuxRuntimeInstaller.report("正在安装 ${declaration.name} ${record.version}")
            val operation = UUID.randomUUID().toString()
            val staging = File(tools, ".staging-$operation")
            LinuxRuntimeInstaller.atomicText(journalFile, JSONObject().put("operation_id", operation).toString())
            check(staging.mkdir())
            try {
                source.inputStream().use { LinuxRuntimeInstaller.extractArchive(it, record.format, staging, cancelled) }
                checkCancelled()
                for ((name, relative) in declaration.commands) {
                    val target = LinuxRuntimeInstaller.guestFile(staging, record.directory + "/" + relative)
                    check(target.isFile && target.canExecute()) { "工具发行物缺少 $name" }
                }
                LinuxRuntimeInstaller.syncTree(staging)
                // Versions come from actual guest execution, never from a filename.
                val versions = probe(context, root, staging, record, declaration, cancelled)
                checkCancelled()
                check(staging.renameTo(destination)) { "无法激活 ${declaration.name}" }
                NativePayload.syncDirectory(tools)
                for ((name, relative) in declaration.commands) {
                    checkCancelled()
                    val target = LinuxRuntimeInstaller.guestFile(destination, record.directory + "/" + relative)
                    val link = File(bin, name)
                    // Never replace a command Rua does not manage.
                    val managed = link.canonicalPath.startsWith(tools.path + "/") &&
                        (File(tools, link.canonicalPath.removePrefix(tools.path + "/").substringBefore('/')).isDirectory || replaceManaged)
                    check(!link.exists() || link.canonicalFile == target.canonicalFile || managed) { "已有 $name，保留原文件" }
                    val temporary = File(bin, ".$name-${UUID.randomUUID()}")
                    try {
                        Os.symlink(target.relativeTo(bin).path, temporary.path)
                        check(temporary.renameTo(link))
                        NativePayload.syncDirectory(bin)
                    } finally { temporary.delete() }
                }
                LinuxRuntimeInstaller.atomicText(File(destination, ".rua-versions.json"), versions.toString())
                LinuxRuntimeInstaller.atomicText(marker(context, declaration.name), recordJson(record).toString())
                NativePayload.syncDirectory(tools)
            } finally {
                if (staging.exists()) LinuxRuntimeInstaller.removeStaging(staging)
                if (journalFile.exists()) journalFile.delete()
            }
        }
        LinuxRuntimeInstaller.report("Debian、Python 和 Node 工具环境已就绪")
    }

    private fun probe(
        context: Context,
        root: File,
        staging: File,
        record: Record,
        declaration: LinuxRuntimeInstaller.Toolchain,
        cancelled: () -> Boolean,
    ): JSONObject {
        val probeId = UUID.randomUUID().toString()
        val results = File(context.filesDir, "tmp/$probeId").apply { check(mkdirs()) }
        val packages = File(context.filesDir, "runtime/toolchain-probe").apply { mkdirs() }
        try {
            val guestBin = "$bind/${record.directory}"
            val names = declaration.commands.keys
            val command = "set -eu; export PATH=$guestBin/bin:$guestBin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin; " +
                names.joinToString("; ") { "$it --version > /tmp/$probeId/$it" }
            LinuxRuntimeInstaller.guest(context, root, packages, cancelled, listOf("/bin/bash", "-c", command),
                extraBinds = listOf(staging.path to bind))
            val versions = JSONObject()
            for (name in names) versions.put(name, File(results, name).readText().trim().also { check(it.isNotEmpty()) })
            val actual = versions.getString(declaration.name)
                .removePrefix("v").removePrefix("uv ").removePrefix("uvx ").substringBefore(' ')
            check(actual == record.version) { "${declaration.name} 实际版本 $actual 与解析值 ${record.version} 不符" }
            return versions
        } finally {
            LinuxRuntimeInstaller.removeStaging(results)
        }
    }

    private fun record(value: JSONObject) = Record(
        name = value.getString("name"),
        version = value.getString("version"),
        file = value.getString("file"),
        size = value.getLong("size"),
        sha256 = value.getString("sha256"),
        format = value.getString("format"),
        directory = value.getString("directory"),
    )

    private fun recordJson(record: Record) = JSONObject()
        .put("name", record.name)
        .put("version", record.version)
        .put("file", record.file)
        .put("size", record.size)
        .put("sha256", record.sha256)
        .put("format", record.format)
        .put("directory", record.directory)

    internal fun compareVersions(left: String, right: String): Int {
        val a = left.split('.')
        val b = right.split('.')
        for (index in 0 until maxOf(a.size, b.size)) {
            val x = a.getOrNull(index)?.takeWhile { it.isDigit() }?.toIntOrNull() ?: 0
            val y = b.getOrNull(index)?.takeWhile { it.isDigit() }?.toIntOrNull() ?: 0
            if (x != y) return x.compareTo(y)
        }
        return 0
    }
}
