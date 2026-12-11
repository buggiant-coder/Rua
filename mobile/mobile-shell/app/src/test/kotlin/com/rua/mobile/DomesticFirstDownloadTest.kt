package com.rua.mobile

import org.junit.Assert.assertEquals
import org.junit.Test

/** Domestic mirrors are the preferred group; upstream hosts are only the fallback. */
class DomesticFirstDownloadTest {
    @Test
    fun debianDomesticSourcesProbeBeforeTheOfficialFallback() {
        val bases = listOf(
            "https://mirrors.tuna.tsinghua.edu.cn/debian/",
            "https://mirrors.ustc.edu.cn/debian/",
            "https://deb.debian.org/debian/",
        )
        val (domestic, official) = RuntimePreparation.splitDebianSources(bases)
        assertEquals(listOf(
            "https://mirrors.tuna.tsinghua.edu.cn/debian/",
            "https://mirrors.ustc.edu.cn/debian/",
        ), domestic)
        assertEquals(listOf("https://deb.debian.org/debian/"), official)
    }

    @Test
    fun nodeMetadataTriesEveryMirrorBeforeTheOfficialHost() {
        val index = "https://nodejs.org/dist/index.json"
        val mirrors = listOf(
            "https://mirrors.tuna.tsinghua.edu.cn/nodejs-release/",
            "https://npmmirror.com/mirrors/node/",
        )
        assertEquals(listOf(
            "https://mirrors.tuna.tsinghua.edu.cn/nodejs-release/index.json",
            "https://npmmirror.com/mirrors/node/index.json",
            "https://nodejs.org/dist/index.json",
        ), RuntimeToolchains.nodeIndexUrls(index, mirrors))
        assertEquals(listOf(
            "https://mirrors.tuna.tsinghua.edu.cn/nodejs-release/v24.1.0/SHASUMS256.txt",
            "https://npmmirror.com/mirrors/node/v24.1.0/SHASUMS256.txt",
            "https://nodejs.org/dist/v24.1.0/SHASUMS256.txt",
        ), RuntimeToolchains.nodeSumsUrls(index, mirrors, "24.1.0"))
    }

    @Test
    fun tunaSimpleIndexResolvesNewestArm64WheelsWithHashes() {
        val sha = { byte: Char -> byte.toString().repeat(64) }
        val html = """
            <html><body>
            <a href="../../packages/aa/bb/uv-0.13.7-py3-none-musllinux_1_2_aarch64.whl#sha256=${sha('b')}">musl</a>
            <a href="../../packages/cc/dd/uv-0.13.7-py3-none-manylinux_2_17_aarch64.whl#sha256=${sha('a')}">glibc</a>
            <a href="../../packages/ee/ff/uv-0.13.6-py3-none-manylinux_2_17_aarch64.whl#sha256=${sha('c')}">older</a>
            <a href="../../packages/gg/hh/uv-0.13.7-py3-none-manylinux_2_17_x86_64.whl#sha256=${sha('d')}">x86_64</a>
            <a href="../../packages/ii/jj/uv-0.12.0-py3-none-manylinux_2_17_aarch64.whl#sha256=${sha('e')}">below floor</a>
            <a href="../../packages/kk/ll/uv-0.13.8-py3-none-manylinux_2_17_aarch64.whl">unsigned</a>
            </body></html>
        """.trimIndent()
        val wheels = RuntimeToolchains.parseTunaUvIndex(html, "0.13.5")
        assertEquals(listOf("0.13.7", "0.13.6"), wheels.map { it.version })
        assertEquals("uv-0.13.7-py3-none-manylinux_2_17_aarch64.whl", wheels[0].file)
        assertEquals("/packages/cc/dd/uv-0.13.7-py3-none-manylinux_2_17_aarch64.whl", wheels[0].path)
        assertEquals(sha('a'), wheels[0].sha256)
    }

    @Test
    fun artifactUrlsJoinTheBaseAndPathExactlyOnce() {
        assertEquals(
            "https://mirrors.tuna.tsinghua.edu.cn/nodejs-release/v26.15.0/node-v26.15.0-linux-arm64.tar.gz",
            RuntimeToolchains.artifactUrl(
                "https://mirrors.tuna.tsinghua.edu.cn/nodejs-release/",
                "v26.15.0/node-v26.15.0-linux-arm64.tar.gz",
            ),
        )
        assertEquals(
            "https://pypi.tuna.tsinghua.edu.cn/packages/aa/bb/uv-0.13.14-py3-none-manylinux_2_17_aarch64.whl",
            RuntimeToolchains.artifactUrl(
                "https://pypi.tuna.tsinghua.edu.cn/",
                "/packages/aa/bb/uv-0.13.14-py3-none-manylinux_2_17_aarch64.whl",
            ),
        )
    }

    @Test
    fun installSummaryStaysOneShortLine() {
        assertEquals("下载材料约 190 MB", LinuxRuntimeInstaller.downloadSummary())
    }
}
