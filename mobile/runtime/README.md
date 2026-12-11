# Android runtime inputs

The APK carries Rua, WebUI, PRoot and its Android ELF dependencies. Debian and
its toolchains are separate, verified installation inputs. No Docker daemon or
local Docker image build is required.

## Pinned materials

`runtime-manifest.json` is the trust root shipped inside the APK. The rootfs
and CA bundle are pinned by size and SHA-256; Debian packages are trusted through
Debian's own InRelease -> Packages -> .deb signature chain, never through a
bundle-supplied checksum list. Node and uv are resolved from their upstream
indexes at install time (schema 3): the manifest carries only the HTTPS index,
a version floor and mirror bases, and each resolved artifact is still verified by
size and SHA-256 before extraction. Architecture is ARM64, Debian trixie.

The base is the official Debian 13.7 ARM64 image published on 2026-10-27 by
[debuerreotype](https://github.com/debuerreotype/docker-debian-artifacts/tree/e36653f9967231373aeba7cff2102fd004ac4f4a/trixie).
[Debian's official checksum page](https://docker.debian.net/) identifies its OCI
manifest. The manifest digest pins the compressed rootfs layer digest recorded
here. The installer uses the archive as files, not as a running container.

The manifest no longer pins individual `.deb` files. First install unpacks the
rootfs, then runs `apt-get update` and `apt-get install` inside the guest against
Debian's signed indexes, so package identity and dependency resolution remain
Debian's contract. APT verifies the archive InRelease signatures with the
keyring already present in the rootfs, then requires an empty dpkg audit, Python
SSL/SQLite imports and venv creation before activation. Using upstream packages
rather than a private reconstructed rootfs keeps that trust chain intact.

`native-dependencies.json` separately pins three upstream Android packages from
[Termux's package repository](https://packages.termux.dev/apt/termux-main/).
Only PRoot, its loader, talloc and android-shmem ELF files are packaged. There is
no Termux bootstrap, shell, prefix tree or Termux service in the native launch
path. The staging script adjusts talloc's ELF SONAME for Android APK library
filenames and verifies original package bytes first.

The supply chain is upstream PRoot/talloc/android-shmem source → Termux Android
package builds → pinned official `.deb` downloads → selected ELF files in the
APK. This follows the same component sourcing as DSHBox, whose checked-in
`jniLibs` contain prebuilt PRoot dependencies. Rua downloads and verifies the
original packages directly rather than depending on a DSHBox checkout.
`SourceURL` and `SourceSHA256` record the upstream source archives;
`LibraryLicense` distinguishes talloc's LGPL library license from its package
metadata. Keep the corresponding build recipes and patches with binary-release
source materials; upstream archives alone are not the complete build inputs.

## Offline material preparation

The offline ZIP is a signed APT index snapshot, not a list of APK-pinned `.deb`
files. It must be built on a Debian/Ubuntu host or CI container with `apt-get`
and `debian-archive-keyring`; macOS cannot resolve dependencies or assemble the
snapshot. From the repository root:

```sh
python3 scripts/android/prepare-runtime-offline.py --out target/debian-runtime-offline.zip
```

The script uses a private apt root for `trixie` and `trixie-security`, resolves
the manifest seeds for `arm64` with `apt-get install --print-uris
--no-install-recommends`, downloads only the resolved `.deb` files, and stores:

```text
bundle.json
repo/dists/trixie/{InRelease,Release}
repo/dists/trixie/main/binary-arm64/{Packages.xz,Release}
repo/dists/trixie-security/...
repo/pool/**            only the resolved .deb files, original archive paths
toolchains/<file>       the Node tarball and uv wheel resolved at build time
```

`bundle.json` records each resolved toolchain as
name/version/file/size/sha256/format. Import verifies those bytes and installs
them without network access. The rootfs and toolchains are included by default;
`--without-rootfs` and `--without-toolchains` reuse verified device cache.
`--cache` reuses verified downloads, `--seeds` overrides the manifest seeds, and
`--keyring` selects the Debian keyring used for resolution.

On the device, import extracts `repo/` into the app-private
`runtime/downloads/offline-<sha256(bundle.json)>/` directory, rejects traversal,
unknown members and oversized files, then installs with
`file:///run/rua-install/repo/` as the APT base. Signature verification stays
enabled through the rootfs keyring; only `Valid-Until` is disabled for the
snapshot (`--offline`). The old manifest-pinned offline ZIP format is no longer
compatible and must be regenerated.

A manifest update must include refreshed dependency resolution, upstream trust
evidence and device installation/probe acceptance. Do not edit hashes to make
an unexpected download pass. Preserve the previous working environment until
its replacement has passed its own probes.

## Automatic preparation and mirrors

The native resident and environment preparation start together. The foreground
Service owns one preparation operation; Activity recreation only observes it.
A verified ready guest is not reinstalled. Offline startup waits for validated
connectivity. Transient failures have at most three attempts per service start;
explicit cancellation persists and requires a user retry. Offline import remains
available through the environment status strip.

Debian's OCI manifest is fetched by its fixed digest from DaoCloud first and
only then Docker Hub, using anonymous, repository-scoped pull tokens. No Docker
engine is used. Tokens are never forwarded to a cross-host blob redirect.
Package candidates are the ordered HTTPS bases in the APK manifest (TUNA, USTC,
Huawei Cloud, Aliyun, then Debian CDN as the official fallback). The domestic
group is probed first; the official archive is probed only when every domestic
mirror fails. Package versions are whatever the signed index currently
provides; they are not pinned paths.

Each rootfs/toolchain artifact is ranked independently by monotonic elapsed time
for HTTPS HEAD metadata, but only among domestic mirrors; the upstream host is
contacted only after every domestic mirror failed. HTTP failures and unexpected
content lengths are excluded. This measures request latency, not sustained throughput. Missing files
at an otherwise reachable host do not qualify. Metadata eligibility is not a
trust decision: size and the expected SHA-256 (pinned for the rootfs, resolved
from the upstream index for toolchains) are checked over downloaded bytes before
cache publication, and a bad download tries the next eligible mirror.
There are at most three probe workers, an eight-second selection window,
four-second connection/read timeouts and six redirects. Debian packages are
instead verified through the archive's signed InRelease and Packages indexes.
Upstream index reads are bounded (1 MiB for PyPI RSS/SHASUMS, 4 MiB for the Node index, 8 MiB for the uv simple index, with longer read timeouts) so a slow or oversized document cannot stall preparation. Node resolves the index and `SHASUMS256.txt` from Tsinghua (then npmmirror, then nodejs.org), rejects prereleases containing `-`, and keeps every mirror ahead of the official host. uv first reads the Tsinghua PEP 503 `simple/uv/` index, which returns the version, filename, and sha256 in one request, and falls back to the PyPI release RSS plus per-version JSON only when that index cannot be read.

Controlled HTTP tests are restricted to loopback and explicitly enabled only by
test construction; production requests require HTTPS throughout redirects. Device
acceptance downloads actual upstream materials under the Android app UID and runs
the installed Debian Python/venv probes.

## Installation ownership and recovery

`installation.json` records the unique operation ID and its exact staging directory.
Recovery removes only that recorded directory; unrelated directories and canonical
workspace/home data stay intact. A complete ready marker plus directory rename is
the commit point. Restart after rename reconciles the journal without reinstalling.
Invalid cache entries are quarantined. Unverified partial HTTP downloads restart
from the beginning; there is no optimistic Range resume without content validation.

The small `process-group.c` launcher is compiled with the Android NDK into the APK.
It supervises an isolated installer group, kills the whole group on TERM or parent
exit, and reaps its leader. Holding the leader unreaped during cleanup prevents PID
reuse. No downloaded host executable or Termux userland is involved.

Recovery acceptance requires process death during download, extraction, probing,
and both sides of activation. Device UI tests exercise the actual cancel/retry
buttons while dpkg runs and check descendant cleanup. Run destructive acceptance
on dedicated test devices.

## Language toolchains

The manifest declares Linux ARM64 Node and uv resolution policy, never a pinned
release: provider, HTTPS index, version floor, format and mirror bases. Node is
resolved to the newest stable `node-v<version>-linux-arm64.tar.gz`; uv is resolved
to the newest `>= floor` arm64 wheel. Up to three candidate versions are tried
newest-first. They are downloaded on first launch, after Debian becomes available.
Offline ZIPs contain the resolved toolchain artifacts plus the signed APT index
snapshot; none of them are included in the APK.
Each archive extracts into an owned staging directory, then moves atomically to
`/usr/local/lib/rua/toolchains/<sha256>`. Relative `/usr/local/bin` links expose
commands; existing unrelated commands are preserved. `toolchains/<name>.json`
records the resolved version/size/SHA-256/file/format only after the real guest
commands run successfully, so a failed replacement leaves the previous version
installed. Runtime Inventory reads that marker through the command's actual target.
Retry preserves Debian and reuses verified downloads.

Guest uv uses `UV_LINK_MODE=copy`: PRoot's hard-link emulation can otherwise create
absolute native cache links that guest Python cannot resolve. npm's global prefix
is `/root/.local`, whose bin directory is on guest PATH. Guest home and canonical
workspace are persistent binds; language tool updates do not replace user packages.

Skill acceptance imports deterministic Python wheel and npm package fixtures
through the normal Skill API and executes them through the actual Agent. Coverage
includes dependency installation, shebangs, nested processes, private-environment
checks and cross-tool workspace reads.

## Independent environment updates

A compatible installed Debian 13 / Python 3.13 environment remains usable when the
APK changes. A toolchain stays compatible when its record exists, its version is at
or above the manifest floor, and every command still points into the managed
directory. Startup does not download a new toolchain merely because newer upstream
releases exist. Upgrading from the previous pinned-record format re-downloads Node
and uv once (the record format changed); Debian is not reinstalled. The native
environment status strip offers an explicit update action; first installation
remains automatic.

All Android external process plans enter through `librua-runtime-gate.so`. PRoot
holds a shared lease for the traced process lifetime. An update takes an exclusive,
nonblocking lease before copying any data. Active tools, MCP, ACP, Plugins or terminal
sessions therefore reject the update with an explicit retry instruction. Closing the
last terminal also closes its otherwise idle Node state bridge. The lock coordinates
process lifecycle inside the app UID; it is not an isolation boundary.

`RuntimeUpdate` clones Debian and guest HOME, keeps canonical Rua HOME/agents
separate, then applies the verified recipe to the private candidate. Existing newer
system packages remain installed. Required cached packages are unpacked/configured
with dpkg and checked with APT; additional base upgrades use exact requested versions
from signed Debian Snapshot repositories at the manifest date. No removals, downgrades,
rootfs overlay, or Python/Node major ABI change is accepted. Incompatible dependencies
fail the candidate instead of silently replacing the user's environment.

A durable journal and IDs in both directories describe the activation. Admission
stays closed throughout their renames. A kill before the new rootfs commit restores
the owned backups; a kill after both directories commit completes the transaction.
`update.pending` prevents new guest execution until recovery restores a consistent
pair. APK resources use their own content-addressed activation and never share this
journal. `runtime/update.log` retains the last failed candidate's diagnostic tail.

Update acceptance covers process kills/restarts during both guest transactions
and APK resource extraction on dedicated test devices. The same-process
`runtime_info` probe checks that the installed version is refreshed following
activation, without restarting the resident.
