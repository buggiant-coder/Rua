package com.rua.mobile

import android.content.Context
import android.net.ConnectivityManager
import android.system.Os
import android.system.OsConstants
import org.apache.commons.compress.archivers.tar.TarArchiveInputStream
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.InputStream
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import java.util.zip.GZIPInputStream
import java.util.zip.ZipInputStream

/** One installation transaction shared by offline import and online preparation. */
internal object LinuxRuntimeInstaller {
    data class Artifact(val file: String, val size: Long, val sha256: String)

    /** One candidate sources.list: ordered Debian archive bases plus a diagnostic label. */
    data class PackageSourceCandidate(val label: String, val lines: List<String>)

    /**
     * A language tool whose version is resolved from an upstream index at install time.
     * The APK carries the index/floor/mirror policy, never a pinned file or digest.
     */
    data class Toolchain(
        val name: String,
        val format: String,
        val directory: String,
        val commands: Map<String, String>,
        val provider: String,
        val index: String,
        val floor: String,
        val mirrors: List<String>,
    )

    data class Manifest(
        val id: String,
        val suite: String,
        val requiredFreeBytes: Long,
        val debian: String,
        val python: String,
        val rootfs: Artifact,
        val caBundle: Artifact,
        val packageSeeds: List<String>,
        val versionFloor: Map<String, String>,
        val packageSources: Map<String, List<String>>,
        val toolchains: List<Toolchain>,
    ) {
        /** Downloadable materials. Debian packages and toolchains are resolved at install time. */
        val artifacts get() = listOf(rootfs)
    }

    private val packageName = Regex("[a-z0-9][a-z0-9+.-]*")
    private val dpkgVersion = Regex("[0-9][A-Za-z0-9.+~:-]*")
    private val httpsBase = Regex("https://[^\\s]+/")

    @Volatile var status = "正在检查 Debian 工具环境"
        private set

    fun manifest(context: Context): Manifest {
        require(android.os.Build.SUPPORTED_ABIS.contains("arm64-v8a")) { "此环境需要 ARM64 设备" }
        return context.assets.open("runtime-manifest.json").bufferedReader().use { parseManifest(it.readText()) }
    }

    /** DEV/EVL seam: the shipped manifest text takes the same parse path as the APK asset. */
    internal fun parseManifest(text: String): Manifest = parseManifest(JSONObject(text))

    /** Schema 3: the APK pins the rootfs, CA bundle, seeds, floors, and toolchain resolution policy. */
    internal fun parseManifest(json: JSONObject): Manifest {
        require(json.getInt("schema") == 3) { "运行环境清单版本不受支持" }
        require(json.getString("architecture") == "arm64") { "运行环境清单架构不符" }
        fun artifact(value: JSONObject): Artifact {
            val file = value.getString("file")
            require(file.matches(Regex("[a-zA-Z0-9_.+%~-]+")) && file != "." && file != "..")
            val sha = value.getString("sha256")
            require(sha.matches(Regex("[a-f0-9]{64}")))
            return Artifact(file, value.getLong("size").also { require(it > 0) }, sha)
        }
        fun httpsUrl(value: String) {
            require(value.matches(Regex("https://[^\\s]+")) && !value.contains('\\')) { "环境来源必须使用 HTTPS：$value" }
        }
        fun relativePath(value: String, label: String) {
            require(!value.startsWith('/') && !value.contains('\\') && value.split('/').none { it.isEmpty() || it == "." || it == ".." }) {
                "$label 路径不合法：$value"
            }
        }
        fun toolchain(value: JSONObject): Toolchain {
            require(!value.has("file") && !value.has("size") && !value.has("sha256")) { "工具链不得钉死文件或摘要" }
            val name = value.getString("name").also { require(it.matches(Regex("[a-z][a-z0-9]*"))) { "工具链名称不合法：$it" } }
            val format = value.getString("format").also { require(it in setOf("tar.gz", "wheel")) { "工具链格式不受支持：$it" } }
            val directory = value.getString("directory").also {
                relativePath(it, "工具链目录")
                require(it.contains("{version}") && it.matches(Regex("[a-zA-Z0-9_.+{}/-]+"))) { "工具链目录模板不合法：$it" }
                require(it.indexOf("{version}") == it.lastIndexOf("{version}")) { "工具链目录模板不合法：$it" }
            }
            val commands = value.getJSONObject("commands")
            val names = commands.keys().asSequence().toList()
            require(names.isNotEmpty() && names.all { it.matches(Regex("[a-z][a-z0-9]*")) }) { "$name 的命令名不合法" }
            val commandPaths = names.associateWith { command ->
                commands.getString(command).also { relativePath(it, "$name/$command") }
            }
            val resolution = value.getJSONObject("resolution")
            val provider = resolution.getString("provider").also {
                require(it in setOf("pypi", "nodejs-dist")) { "$name 的解析器不受支持：$it" }
            }
            val index = resolution.getString("index").also { httpsUrl(it) }
            val floor = resolution.getString("floor").also {
                require(it.matches(Regex("[0-9]+(\\.[0-9]+)*"))) { "$name 的版本下限不合法：$it" }
            }
            val mirrors = value.getJSONArray("mirrors")
            require(mirrors.length() > 0) { "$name 缺少镜像" }
            val bases = (0 until mirrors.length()).map { indexValue ->
                mirrors.getString(indexValue).also { require(it.matches(httpsBase)) { "$name 镜像必须使用 HTTPS：$it" } }
            }
            return Toolchain(name, format, directory, commandPaths, provider, index, floor, bases)
        }
        val seeds = json.getJSONArray("packageSeeds")
        val floors = json.getJSONObject("versionFloor")
        val sources = json.getJSONObject("packageSources")
        val toolchains = json.getJSONArray("toolchains")
        val compatibility = json.getJSONObject("compatibility")
        val caBundle = artifact(json.getJSONObject("caBundle"))
        val id = json.getString("id")
        require(id.matches(Regex("[a-zA-Z0-9_.-]+")))
        val seedNames = (0 until seeds.length()).map { seeds.getString(it) }
        require(seedNames.isNotEmpty() && seedNames.all { it.matches(packageName) } && seedNames.distinct().size == seedNames.size) {
            "运行环境包种子不合法"
        }
        val floorValues = floors.keys().asSequence().associateWith { name ->
            floors.getString(name).also { require(name.matches(packageName) && it.matches(dpkgVersion)) { "运行环境版本下限不合法：$name" } }
        }
        require(floorValues.isNotEmpty())
        val archives = listOf("debian", "security").associateWith { archive ->
            val values = sources.getJSONArray(archive)
            require(values.length() > 0)
            (0 until values.length()).map { index ->
                values.getString(index).also { require(it.matches(httpsBase)) { "安装源必须使用 HTTPS：$it" } }
            }
        }
        val all = (0 until toolchains.length()).map { toolchain(toolchains.getJSONObject(it)) }
        require(all.isNotEmpty() && all.map { it.name }.distinct().size == all.size) { "工具链声明不合法" }
        return Manifest(
            id = id,
            suite = json.getString("suite").also { require(it.matches(Regex("[a-z][a-z0-9-]*"))) },
            requiredFreeBytes = json.getLong("requiredFreeBytes").also { require(it > 0) },
            debian = compatibility.getString("debian").also { require(it.matches(Regex("[0-9]+"))) },
            python = compatibility.getString("python").also { require(it.matches(Regex("[0-9]+\\.[0-9]+"))) },
            rootfs = artifact(json.getJSONObject("rootfs")),
            caBundle = caBundle,
            packageSeeds = seedNames,
            versionFloor = floorValues,
            packageSources = archives,
            toolchains = all,
        ).also { manifest ->
            val files = (manifest.artifacts + manifest.caBundle).map { it.file }
            require(files.distinct().size == files.size) { "运行环境材料重名" }
        }
    }

    fun ready(context: Context): Boolean = File(context.filesDir, "runtime/debian/.rua-runtime-ready").isFile

    /** One line shown on the install page and the settings summary; details stay in logs. */
    internal const val ESTIMATED_DOWNLOAD_MB = 190

    internal fun downloadSummary(): String = "下载材料约 $ESTIMATED_DOWNLOAD_MB MB"

    @Suppress("UNUSED_PARAMETER")
    fun describe(context: Context): String = downloadSummary()

    /** Publish every guest input for install-runtime.sh into one directory bound at /run/rua-install. */
    internal fun stageInstallerInputs(context: Context, manifest: Manifest, destination: File, sources: List<PackageSourceCandidate>) {
        destination.mkdirs()
        context.assets.open(manifest.caBundle.file).use { verifiedCopy(it, File(destination, manifest.caBundle.file), manifest.caBundle) }
        context.assets.open("runtime-manifest.json").bufferedReader().use { atomicText(File(destination, "runtime-manifest.json"), it.readText()) }
        context.assets.open("install-runtime.sh").bufferedReader().use { atomicText(File(destination, "install-runtime.sh"), it.readText()) }
        atomicText(File(destination, "package-seeds.txt"), manifest.packageSeeds.joinToString("\n", postfix = "\n"))
        atomicText(File(destination, "version-floor.txt"),
            manifest.versionFloor.entries.joinToString("\n") { "${it.key} ${it.value}" } + "\n")
        require(sources.isNotEmpty()) { "缺少 Debian 安装源" }
        sources.forEachIndexed { index, candidate ->
            require(candidate.lines.isNotEmpty())
            atomicText(File(destination, "sources-${index + 1}.list"),
                "# " + candidate.label + "\n" + candidate.lines.joinToString("\n", postfix = "\n"))
        }
    }

    private const val offlineBundleLimit = 2L * 1024 * 1024
    private const val offlineMemberLimit = 256L * 1024 * 1024
    private const val offlineTotalLimit = 3L * 1024 * 1024 * 1024

    private fun offlineRepoPath(name: String): String {
        require(name.startsWith("repo/")) { "离线包包含未知成员：$name" }
        require(!name.contains('\\') && !name.startsWith('/')) { "离线包路径越界：$name" }
        val relative = name.removePrefix("repo/")
        require(relative.isNotEmpty() && relative.split('/').none { it.isEmpty() || it == "." || it == ".." }) {
            "离线包路径越界：$name"
        }
        return relative
    }

    private fun readZipMember(zip: ZipInputStream, name: String, limit: Long, cancelled: () -> Boolean): ByteArray {
        val output = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(64 * 1024)
        var count = 0L
        while (true) {
            checkCancelled(cancelled)
            val size = zip.read(buffer)
            if (size < 0) break
            count += size
            check(count <= limit) { "离线包成员过大：$name" }
            output.write(buffer, 0, size)
        }
        return output.toByteArray()
    }

    private fun writeZipMember(zip: ZipInputStream, target: File, name: String, limit: Long, cancelled: () -> Boolean): Long {
        target.parentFile!!.mkdirs()
        val temporary = File.createTempFile("offline-", ".part", target.parentFile)
        try {
            var count = 0L
            FileOutputStream(temporary).use { output ->
                val buffer = ByteArray(64 * 1024)
                while (true) {
                    checkCancelled(cancelled)
                    val size = zip.read(buffer)
                    if (size < 0) break
                    count += size
                    check(count <= limit) { "离线包成员过大：$name" }
                    output.write(buffer, 0, size)
                }
                output.fd.sync()
            }
            check(temporary.renameTo(target)) { "无法写入离线材料：$name" }
            return count
        } finally { temporary.delete() }
    }

    private fun validateOfflineBundle(bundle: JSONObject, manifest: Manifest): JSONObject {
        require(bundle.getInt("schema") == 2) { "离线包格式不兼容：bundle.json schema 不受支持，请重新生成离线包" }
        val suite = bundle.getString("suite")
        require(suite == manifest.suite) { "离线包 suite 与 APK 清单不符" }
        require(bundle.getString("securitySuite") == "$suite-security") { "离线包 securitySuite 不合法" }
        val created = bundle.getString("created")
        require(created.matches(Regex("\\d{4}-\\d{2}-\\d{2}T\\d{2}:\\d{2}:\\d{2}(\\.\\d+)?(Z|[+-]\\d{2}:\\d{2})"))) {
            "离线包 created 不是 ISO-8601 时间"
        }
        val seeds = bundle.getJSONArray("seeds")
        require(seeds.length() > 0) { "离线包 seeds 为空" }
        val names = (0 until seeds.length()).map { seeds.getString(it) }
        require(names.all { it.matches(packageName) } && names.distinct().size == names.size) { "离线包 seeds 不合法" }
        require(manifest.packageSeeds.containsAll(names)) { "离线包 seeds 超出 APK 包集合" }
        val rawToolchains = bundle.opt("toolchains")
        require(rawToolchains == null || rawToolchains is org.json.JSONArray) { "离线包工具链记录不合法" }
        val toolchains = rawToolchains as? org.json.JSONArray ?: org.json.JSONArray()
        val declared = manifest.toolchains.associateBy { it.name }
        val seen = mutableSetOf<String>()
        for (index in 0 until toolchains.length()) {
            val record = toolchains.getJSONObject(index)
            val name = record.getString("name")
            require(declared.containsKey(name) && seen.add(name)) { "离线包工具链超出 APK 清单：$name" }
            require(record.getString("format") == declared.getValue(name).format) { "离线包工具链格式不符：$name" }
            require(record.getString("version").matches(Regex("[0-9]+(\\.[0-9]+)*"))) { "离线包工具链版本不合法：$name" }
            val file = record.getString("file")
            require(file.matches(Regex("[a-zA-Z0-9_.+%~-]+")) && file != "." && file != "..") { "离线包工具链文件名不合法：$name" }
            require(record.getLong("size") > 0) { "离线包工具链大小不合法：$name" }
            require(record.getString("sha256").matches(Regex("[a-f0-9]{64}"))) { "离线包工具链摘要不合法：$name" }
        }
        return bundle
    }

    private fun verifyOfflineLayout(repo: File, bundle: JSONObject) {
        for (suite in listOf(bundle.getString("suite"), bundle.getString("securitySuite"))) {
            for (leaf in listOf("InRelease", "main/binary-arm64/Packages.xz", "main/binary-arm64/Release")) {
                val file = File(repo, "dists/$suite/$leaf")
                require(file.isFile) { "离线包格式不兼容：缺少 repo/dists/$suite/$leaf，请重新生成离线包" }
                if (leaf == "InRelease") {
                    val first = file.bufferedReader().use { it.readLine() }
                    require(first == "-----BEGIN PGP SIGNED MESSAGE-----") { "离线包 InRelease 不是签名的 Debian 索引" }
                }
            }
        }
    }

    /**
     * The ZIP carries a signed Debian APT index snapshot under repo/ plus the
     * manifest-pinned rootfs and toolchains. It is never matched against a fixed
     * .deb list: the guest resolves the seed set from Debian's own signed indexes.
     */
    @Synchronized
    fun importOffline(context: Context, input: InputStream, cancelled: () -> Boolean = { false }) {
        val manifest = manifest(context)
        val cache = cache(context).apply { mkdirs() }
        status = "正在校验离线材料"
        try {
            cache.listFiles()?.filter { it.isDirectory && it.name.startsWith("offline-tmp-") }?.forEach {
                runCatching { removeStaging(it) }
            }
            val seen = mutableSetOf<String>()
            val working = File(cache, "offline-tmp-" + java.util.UUID.randomUUID())
            check(working.mkdirs()) { "无法创建离线材料目录" }
            var bundle: JSONObject? = null
            var bundleDigest: String? = null
            var repoRoot: File? = null
            var toolchains: List<RuntimeToolchains.Record> = emptyList()
            var poolCount = 0
            var total = 0L
            ZipInputStream(input).use { zip ->
                while (true) {
                    checkCancelled(cancelled)
                    val entry = zip.nextEntry ?: break
                    if (entry.isDirectory) continue
                    val name = entry.name
                    check(seen.add(name)) { "离线包包含重复文件：$name" }
                    when {
                        name == "bundle.json" -> {
                            require(seen.size == 1) { "离线包必须以 bundle.json 开头，请重新生成离线包" }
                            val bytes = readZipMember(zip, name, offlineBundleLimit, cancelled)
                            bundleDigest = hash(bytes.inputStream())
                            val parsed = validateOfflineBundle(JSONObject(String(bytes, Charsets.UTF_8)), manifest)
                            bundle = parsed
                            toolchains = RuntimeToolchains.parseBundleRecords(context, parsed)
                            working.resolve(name).writeBytes(bytes)
                            repoRoot = File(working, "repo").apply { check(mkdirs()) { "无法创建离线材料目录" } }
                            total += bytes.size
                        }
                        name == manifest.rootfs.file -> {
                            verifiedCopy(zip, File(cache, manifest.rootfs.sha256), manifest.rootfs, cancelled)
                        }
                        name.startsWith("toolchains/") -> {
                            val record = toolchains.firstOrNull { "toolchains/" + it.file == name }
                                ?: error("离线包包含未知工具链：$name，请重新生成离线包")
                            verifiedCopy(zip, File(cache, record.sha256), record.artifact, cancelled)
                        }
                        name.startsWith("repo/") -> {
                            val repo = repoRoot ?: error("离线包必须以 bundle.json 开头，请重新生成离线包")
                            val relative = offlineRepoPath(name)
                            if (relative.startsWith("pool/")) {
                                require(relative.endsWith(".deb")) { "离线包 pool 只允许 .deb 文件：$name" }
                                poolCount++
                            } else {
                                require(relative.startsWith("dists/")) { "离线包包含未知成员：$name" }
                            }
                            val target = File(repo, relative)
                            require(target.canonicalPath.startsWith(repo.canonicalPath + "/")) { "离线包路径越界：$name" }
                            total += writeZipMember(zip, target, name, offlineMemberLimit, cancelled)
                            check(total <= offlineTotalLimit) { "离线包体积过大" }
                        }
                        else -> error("离线包格式不兼容：未知成员 $name，请重新生成离线包")
                    }
                }
            }
            val parsed = bundle ?: error("离线包格式不兼容：缺少 bundle.json，请重新生成离线包")
            val repo = repoRoot ?: error("离线包格式不兼容：缺少 repo/，请重新生成离线包")
            require(poolCount > 0) { "离线包不包含任何软件包" }
            verifyOfflineLayout(repo, parsed)
            require(validCached(File(cache, manifest.rootfs.sha256), manifest.rootfs)) { "离线材料不完整：缺少 ${manifest.rootfs.file}" }
            for (record in toolchains) {
                require(validCached(File(cache, record.sha256), record.artifact)) { "离线材料不完整：缺少 ${record.file}" }
            }
            if (toolchains.isNotEmpty()) RuntimeToolchains.publish(context, toolchains)
            syncTree(working)
            val finalDir = File(cache, "offline-" + bundleDigest!!)
            if (finalDir.exists()) removeStaging(finalDir)
            check(working.renameTo(finalDir)) { "无法提交离线材料" }
            NativePayload.syncDirectory(cache)
            status = "正在离线安装 Debian"
            val base = "file:///run/rua-install/repo/"
            val sources = listOf(PackageSourceCandidate("离线签名索引快照", listOf(
                "deb [signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] $base ${parsed.getString("suite")} main",
                "deb [signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] $base ${parsed.getString("securitySuite")} main")))
            installCached(context, manifest, cancelled, packageSources = sources, offlineRepo = File(finalDir, "repo"))
            RuntimeToolchains.installCached(context, cancelled = cancelled)
        } catch (error: Exception) {
            status = "环境准备失败：${error.message} · 点击重试"
            throw error
        }
    }

    fun cache(context: Context) = File(context.filesDir, "runtime/downloads")

    /** Persistent APT index/deb cache, bound at /run/rua-cache/apt for every install and update. */
    internal fun aptCache(context: Context) = File(cache(context), "apt")

    internal const val aptCacheMount = "/run/rua-cache/apt"

    /** PRoot needs the bind target to exist inside the guest root. */
    internal fun ensureAptCacheMountPoint(root: File) { File(root, aptCacheMount.removePrefix("/")).mkdirs() }

    internal fun validCached(file: File, artifact: Artifact): Boolean =
        file.isFile && file.length() == artifact.size && file.inputStream().use { hash(it) } == artifact.sha256

    internal fun report(message: String) { status = message }

    internal fun verifiedCopy(input: InputStream, target: File, artifact: Artifact, cancelled: () -> Boolean = { false }) {
        target.parentFile!!.mkdirs()
        val temporary = File.createTempFile("download-", ".part", target.parentFile)
        try {
            val digest = MessageDigest.getInstance("SHA-256")
            var count = 0L
            FileOutputStream(temporary).use { output ->
                val buffer = ByteArray(64 * 1024)
                while (true) {
                    checkCancelled(cancelled)
                    val size = input.read(buffer)
                    if (size < 0) break
                    count += size
                    check(count <= artifact.size) { "材料大小超出清单" }
                    digest.update(buffer, 0, size)
                    output.write(buffer, 0, size)
                }
                output.fd.sync()
            }
            check(count == artifact.size && hex(digest.digest()) == artifact.sha256) { "材料校验失败：${artifact.file}" }
            check(temporary.renameTo(target))
            NativePayload.syncDirectory(target.parentFile!!)
        } finally { temporary.delete() }
    }

    /** Reconcile the commit marker with the durable journal after process death. */
    @Synchronized
    fun recover(context: Context) {
        val runtime = File(context.filesDir, "runtime")
        val journal = File(runtime, "installation.json")
        val previous = journal.takeIf { it.isFile }?.let { JSONObject(it.readText()) }
        // Only this installer's transport temporary files are disposable; verified cache stays.
        val temporaryDownloads = cache(context).listFiles()?.filter { it.isFile && it.name.matches(Regex("download-.*\\.part")) }.orEmpty()
        temporaryDownloads.forEach { check(it.delete()) { "无法清理下载临时文件" } }
        if (temporaryDownloads.isNotEmpty()) NativePayload.syncDirectory(cache(context))
        if (ready(context)) {
            if (previous?.optString("phase") != "ready") {
                cleanupOwnedStaging(runtime, previous)
                atomicText(journal, JSONObject().put("phase", "ready")
                    .put("id", File(runtime, "debian/.rua-runtime-ready").readText().trim()).toString())
            }
            status = "Debian 工具环境已就绪"
            return
        }
        cleanupOwnedStaging(runtime, previous)
        if (previous != null && previous.optString("phase") != "interrupted") {
            atomicText(journal, previous.put("phase", "interrupted").toString())
        }
    }

    private fun cleanupOwnedStaging(runtime: File, previous: JSONObject?) {
        if (previous == null) return
        val name = previous.optString("staging")
        if (name.isEmpty()) return
        val operation = previous.getString("operation_id")
        require(java.util.UUID.fromString(operation).toString() == operation && name == "debian.staging-$operation") { "无法确认临时目录归属，已保留原目录" }
        val owned = File(runtime, name)
        if (owned.exists()) { removeStaging(owned); NativePayload.syncDirectory(runtime) }
    }

    @Synchronized
    fun installCached(
        context: Context,
        manifest: Manifest = manifest(context),
        cancelled: () -> Boolean = { false },
        onPhase: (String) -> Unit = {},
        packageSources: List<PackageSourceCandidate> = emptyList(),
        offlineRepo: File? = null,
    ) {
        recover(context)
        if (ready(context)) return
        checkCancelled(cancelled)
        val runtime = File(context.filesDir, "runtime").apply { mkdirs() }
        check(runtime.usableSpace >= manifest.requiredFreeBytes) { "存储空间不足：需要 ${manifest.requiredFreeBytes / 1_000_000} MB 可用空间" }
        check(validCached(File(cache(context), manifest.rootfs.sha256), manifest.rootfs)) {
            "缺失或损坏的材料：${manifest.rootfs.file}"
        }
        val destination = File(runtime, "debian")
        check(!destination.exists()) { "已有未确认环境，保留原目录；请先完成环境恢复" }
        val operation = java.util.UUID.randomUUID().toString()
        val staging = File(runtime, "debian.staging-$operation")
        val journal = JSONObject().put("id", manifest.id).put("operation_id", operation).put("staging", staging.name)
        fun phase(name: String, message: String) {
            checkCancelled(cancelled)
            status = message
            atomicText(File(runtime, "installation.json"), journal.put("phase", name).toString())
            if (name != "unpacking") onPhase(name)
            checkCancelled(cancelled)
        }
        try {
            phase("unpacking", "正在安装 Debian")
            check(staging.mkdirs())
            File(cache(context), manifest.rootfs.sha256).inputStream().use { source -> extractRootfs(source, staging, cancelled) { onPhase("unpacking") } }
            for (dir in listOf("tmp", "guest-home", "home")) File(context.filesDir, dir).mkdirs()
            File(staging, "run/rua-install").mkdirs()
            ensureAptCacheMountPoint(staging)
            val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
            val dns = cm.activeNetwork?.let { cm.getLinkProperties(it) }?.dnsServers.orEmpty().mapNotNull { it.hostAddress }.ifEmpty { DnsSyncManager.DEFAULT_DNS }
            atomicText(File(staging, "etc/resolv.conf"), dns.joinToString("") { "nameserver $it\n" })
            atomicText(File(staging, "usr/sbin/policy-rc.d"), "#!/bin/sh\nexit 101\n")
            Os.chmod(File(staging, "usr/sbin/policy-rc.d").path, 0x1ed)
            val packages = File(runtime, "install-packages")
            if (packages.exists()) removeStaging(packages)
            packages.mkdirs()
            stageInstallerInputs(context, manifest, packages, packageSources)
            val aptCache = aptCache(context).apply { mkdirs() }
            val extraBinds = buildList {
                add(aptCache.path to aptCacheMount)
                offlineRepo?.let { repo ->
                    require(repo.isDirectory) { "离线材料目录不存在" }
                    add(repo.path to "/run/rua-install/repo")
                }
            }
            val command = mutableListOf("/bin/bash", "/run/rua-install/install-runtime.sh", "--mode", "install",
                "--debian", manifest.debian, "--python", manifest.python, "--cache-dir", aptCacheMount)
            if (offlineRepo != null) command += "--offline"
            phase("configuring", "正在从 Debian 签名索引安装软件包")
            guest(context, staging, packages, cancelled, command,
                extraBinds = extraBinds, timeoutMinutes = 20)
            atomicText(File(staging, ".rua-runtime-ready"), manifest.id + "\n")
            syncTree(staging)
            phase("before_activation", "正在激活工具环境")
            check(staging.renameTo(destination)) { "无法激活 Debian" }
            NativePayload.syncDirectory(runtime)
            // The marker/rename is the commit point. A kill before the final journal write is recovered.
            onPhase("after_activation")
            atomicText(File(runtime, "installation.json"), JSONObject().put("phase", "ready").put("id", manifest.id).toString())
            status = "Debian 工具环境已就绪"
        } catch (error: Exception) {
            val message = if (generateSequence<Throwable>(error) { it.cause }.any {
                (it is android.system.ErrnoException && it.errno == OsConstants.ENOSPC) || it.message?.contains("No space left", true) == true
            }) "存储空间不足，请释放空间后重试" else error.message
            status = "环境准备失败：$message · 点击重试"
            // A full disk may prevent even the failure journal; the prior durable stage still owns cleanup.
            runCatching { atomicText(File(runtime, "installation.json"), journal.put("phase", "failed").put("message", message).toString()) }
            throw IllegalStateException(message, error)
        }
    }

    private fun isSymlink(file: File): Boolean =
        Os.lstat(file.path).st_mode and OsConstants.S_IFMT == OsConstants.S_IFLNK

    internal fun removeStaging(file: File) {
        if (!isSymlink(file) && file.isDirectory) {
            file.listFiles()?.forEach(::removeStaging)
        }
        check(file.delete()) { "无法清理未完成的安装" }
    }

    internal fun syncTree(file: File) {
        if (isSymlink(file) || !file.isDirectory) return
        file.listFiles()?.forEach(::syncTree)
        NativePayload.syncDirectory(file)
    }

    internal fun extractRootfs(input: InputStream, root: File, cancelled: () -> Boolean = { false }, onExtractedFile: () -> Unit = {}) {
        extractArchive(input, "tar.gz", root, cancelled, onExtractedFile)
    }

    /** Extract a downloaded toolchain: Node's tar.gz or uv's wheel, with the same traversal checks. */
    internal fun extractArchive(input: InputStream, format: String, root: File, cancelled: () -> Boolean = { false }, onExtractedFile: () -> Unit = {}) {
        when (format) {
            "tar.gz" -> extractTarGz(input, root, cancelled, onExtractedFile)
            "wheel", "zip" -> extractZip(input, root, cancelled, onExtractedFile)
            else -> error("不支持的归档类型：$format")
        }
    }

    private fun extractZip(input: InputStream, root: File, cancelled: () -> Boolean, onExtractedFile: () -> Unit) {
        ZipInputStream(input).use { zip ->
            while (true) {
                checkCancelled(cancelled)
                val entry = zip.nextEntry ?: break
                val name = entry.name.removePrefix("./").trimEnd('/')
                if (name.isEmpty() || name == ".") continue
                val target = guestFile(root, name)
                check(target.parentFile!!.isDirectory || target.parentFile!!.mkdirs())
                if (entry.isDirectory) {
                    check(target.isDirectory || target.mkdirs())
                    continue
                }
                val temporary = File.createTempFile("extract-", ".part", target.parentFile)
                try {
                    FileOutputStream(temporary).use { output -> zip.copyTo(output); output.fd.sync() }
                    Os.chmod(temporary.path, if (name.contains(".data/scripts/")) 0x1ed else 0x1a4)
                    check(temporary.renameTo(target))
                    onExtractedFile()
                } finally { temporary.delete() }
            }
        }
    }

    private fun extractTarGz(input: InputStream, root: File, cancelled: () -> Boolean, onExtractedFile: () -> Unit) {
        val hardlinks = mutableListOf<Pair<File, File>>()
        TarArchiveInputStream(GZIPInputStream(input)).use { tar ->
            while (true) {
                checkCancelled(cancelled)
                val entry = tar.nextEntry ?: break
                val name = entry.name.removePrefix("./").trimEnd('/')
                if (name.isEmpty() || name == ".") continue
                val target = guestFile(root, name)
                check(target.parentFile!!.isDirectory || target.parentFile!!.mkdirs())
                when {
                    entry.isDirectory -> check(target.isDirectory || target.mkdirs())
                    entry.isSymbolicLink -> {
                        val link = if (entry.linkName.startsWith('/')) entry.linkName.trimStart('/')
                            else name.substringBeforeLast('/', "").let { if (it.isEmpty()) entry.linkName else "$it/${entry.linkName}" }
                        val destination = guestFile(root, link)
                        // Relative links work both in the guest and for native capability inventory checks.
                        Os.symlink(destination.relativeTo(target.parentFile!!).path, target.path)
                    }
                    entry.isLink -> hardlinks.add(target to guestFile(root, entry.linkName.removePrefix("./")))
                    entry.isFile -> {
                        val temp = File.createTempFile("extract-", ".part", target.parentFile)
                        try {
                            FileOutputStream(temp).use { tar.copyTo(it); it.fd.sync() }
                            Os.chmod(temp.path, entry.mode and 0x1ff or 0x180)
                            check(temp.renameTo(target))
                            onExtractedFile()
                        } finally { temp.delete() }
                    }
                    else -> error("不支持的归档类型：$name")
                }
            }
        }
        for ((target, source) in hardlinks) {
            check(source.isFile && source.canonicalPath.startsWith(root.canonicalPath + "/"))
            val temporary = File.createTempFile("link-", ".part", target.parentFile)
            try {
                FileOutputStream(temporary).use { output -> source.inputStream().use { it.copyTo(output) }; output.fd.sync() }
                Os.chmod(temporary.path, Os.stat(source.path).st_mode and 0x1ff)
                check(temporary.renameTo(target))
            } finally { temporary.delete() }
        }
    }

    internal fun guestFile(root: File, name: String): File {
        require(!name.startsWith('/') && !name.contains('\\')) { "归档路径越界" }
        val parts = mutableListOf<String>()
        for (part in name.split('/')) {
            when (part) {
                "", "." -> Unit
                ".." -> { require(parts.isNotEmpty()) { "归档路径越界" }; parts.removeAt(parts.lastIndex) }
                else -> parts.add(part)
            }
        }
        val target = File(root, parts.joinToString("/"))
        require(target.canonicalPath.startsWith(root.canonicalPath + "/")) { "归档链接越界" }
        return target
    }

    internal fun atomicText(target: File, value: String) {
        target.parentFile!!.mkdirs()
        val temporary = File.createTempFile("write-", ".tmp", target.parentFile)
        try {
            FileOutputStream(temporary).use { it.write(value.toByteArray()); it.fd.sync() }
            check(temporary.renameTo(target))
            NativePayload.syncDirectory(target.parentFile!!)
        } finally { temporary.delete() }
    }

    private fun checkCancelled(cancelled: () -> Boolean) {
        if (cancelled()) throw java.util.concurrent.CancellationException("已取消环境准备")
    }

    internal fun guest(context: Context, root: File, packages: File, cancelled: () -> Boolean, command: List<String>,
                       extraBinds: List<Pair<String, String>> = emptyList(), timeoutMinutes: Long = 5) {
        val native = File(context.applicationInfo.nativeLibraryDir)
        val log = File(context.filesDir, "runtime/install.log")
        val args = listOf(File(native, "libproot.so").path, "-0", "--link2symlink", "--kill-on-exit",
            "-r", root.path, "-b", "/dev", "-b", "/proc", "-b", "/sys", "-b", "${packages.path}:/run/rua-install",
            "-b", "${File(context.filesDir, "tmp").path}:/tmp",
            "-b", "${File(context.filesDir, "guest-home").path}:/root") +
            extraBinds.flatMap { (host, guest) -> listOf("-b", "$host:$guest") } + listOf("-w", "/root", "/usr/bin/env", "-i",
            "HOME=/root", "PATH=/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "LANG=C.UTF-8", "DEBIAN_FRONTEND=noninteractive") + command
        val builder = ProcessBuilder(listOf(File(native, "librua-process-group.so").path) + args).redirectErrorStream(true).redirectOutput(ProcessBuilder.Redirect.appendTo(log))
        builder.environment().apply {
            clear()
            put("LD_LIBRARY_PATH", native.path)
            put("PROOT_LOADER", File(native, "libproot-loader.so").path)
            put("PROOT_TMP_DIR", File(context.filesDir, "tmp").path)
            put("PROOT_NO_SECCOMP", "1")
        }
        val child = builder.start()
        try {
            val deadline = android.os.SystemClock.elapsedRealtime() + TimeUnit.MINUTES.toMillis(timeoutMinutes)
            while (!child.waitFor(100, TimeUnit.MILLISECONDS)) {
                checkCancelled(cancelled)
                check(android.os.SystemClock.elapsedRealtime() < deadline) { "安装探测超时" }
            }
            checkCancelled(cancelled)
            check(child.exitValue() == 0) { "安装探测失败，详见环境安装日志" }
        } finally {
            if (child.isAlive) {
                // The APK-native owner kills and reaps the isolated group on TERM.
                child.destroy()
                check(child.waitFor(5, TimeUnit.SECONDS)) { "安装进程清理未完成" }
            }
        }
    }

    private fun hash(input: InputStream): String {
        val digest = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(64 * 1024)
        while (true) { val size = input.read(buffer); if (size < 0) break; digest.update(buffer, 0, size) }
        return hex(digest.digest())
    }
    private fun hex(bytes: ByteArray) = bytes.joinToString("") { "%02x".format(it) }
}
