# ADR-0067: Android runtime installs from signed Debian indexes

> **Status:** Accepted
> **Date:** 2026-12-09
> **Related:** [ADR-0002](0002-runtime-layout-and-agent-path-contract.md), [ADR-0003](0003-runtime-authority-and-external-process-environment.md)

## Context

The Android runtime manifest froze 64 Debian trixie `.deb` files by filename,
size, and SHA-256, and the APK downloaded each file before unpacking it with
`dpkg --unpack`. That made the APK the distribution system for Debian packages.
Rolling archives delete superseded versions, so within weeks several pinned
files returned 404 from every normal mirror; the snapshot fallback was rate
limited. Each file also re-ranked five mirrors with a HEAD request, so first
install could issue hundreds of probes before installing anything.

The shipped rootfs already contains `apt`, `libapt-pkg`, `sqv`, the Debian
archive keyring, and an OpenSSL-based HTTPS method. The only missing TLS input
is a CA bundle. Debian's own distribution model already binds an archive to a
signature chain the device can verify: the rootfs-pinned archive keyring
authenticates `InRelease`, `InRelease` authenticates `Packages`, and `Packages`
authenticates each `.deb` by hash.

## Decision

### 1. Manifest schema 2 is the trust root

`mobile/runtime/runtime-manifest.json` keeps the pinned rootfs OCI identity and
language toolchains, and replaces the frozen package list with:

- `caBundle`: an APK asset with size, SHA-256, and its Debian package provenance;
- `packageSeeds`: top-level packages requested by name, never by version;
- `versionFloor`: minimum acceptable versions for ABI-critical packages;
- `packageSources`: ordered HTTPS bases for the `debian` and `security` archives.

`packages[]` and `snapshot` are removed. The APK no longer names or hashes any
`.deb`; that is Debian's job.

### 2. Acquisition probes indexes, not artifacts

For each archive the APK performs one bounded HEAD request for
`dists/<suite>/InRelease` or `dists/<suite>-security/InRelease` against each
configured base, with a 4 s window. Only HTTPS responses with status 200 are
eligible. Survivors are ordered by measured latency and paired into at most
three `sources.list` candidates. The worst case is ten probes instead of up to
320.

### 3. Installation is one guest transaction

`install-runtime.sh` runs inside the rootfs and:

- builds a private `sources.list`, lists directory, and archive cache under
  `/run/rua-install`, passing `Dir::Etc::sourcelist`, `Dir::Etc::sourceparts=-`,
  `APT::Sandbox::User=root`, `Acquire::https::CaInfo`, and
  `Dpkg::Options::=--force-confold`;
- runs `apt-get update` and
  `apt-get install --no-remove --no-install-recommends -y <seeds>`;
- retries the next candidate pair when a mirror fails, reporting every failed
  mirror and reason;
- fails the whole transaction unless no installed package was removed,
  `dpkg --audit` is empty, `python3` and `libc6` meet their floors, Python can
  import `ssl`/`sqlite3`/`venv`, and `python3 -m venv` succeeds;
- prints `RUA_RUNTIME_READY packages=<n>` only after those invariants hold.

Online acquisition never disables `Acquire::Check-Valid-Until`, never uses
`trusted=yes` or `AllowInsecureRepositories`, and never configures an `http://`
archive. `sqv` and the rootfs keyring verify archive signatures; the APK CA
bundle only supplies TLS anchors.

### 4. Install and update share the script

First install and `RuntimeUpdate.install` both stage the same manifest, CA
bundle, seeds, floors, and source candidates and run
`install-runtime.sh --mode install|update`. The update path keeps its existing
lease, staging copy, verification, and atomic activation of the environment and
guest home. `update-runtime.py` is deleted.

## Consequences

- Installing on different dates can produce different package versions. This is
  expected; `versionFloor` plus post-install probes protect ABI assumptions.
- Debian archive keys, not the APK, decide which package bytes are trusted.
  Compromising a mirror cannot substitute a package without a valid signature.
- Package indexes and downloads need network on first install. Offline material
  becomes a signed index snapshot in the follow-up offline-bundle decision.
- The preparation page reports rootfs and toolchain download size separately
  from the variable-size Debian package download.

## Rejected alternatives

- **Refresh the frozen package list.** Buys weeks at most and keeps the
  maintenance load.
- **Keep exact pins and add a signed fallback.** Two acquisition models, same
  upkeep.
- **Parse `Packages` in Kotlin and resolve dependencies manually.** Reimplements
  apt's resolver and its failure modes.
- **Ship a preinstalled rootfs.** Couples tool updates to APK releases and grows
  the application payload.
