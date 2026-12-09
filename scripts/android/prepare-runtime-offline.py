#!/usr/bin/env python3
"""Build an offline ZIP carrying a signed Debian APT index snapshot.

The Android installer consumes the bundle as a local ``file://`` APT repository:

    bundle.json
    repo/dists/<suite>/InRelease
    repo/dists/<suite>/main/binary-arm64/Packages.xz
    repo/dists/<suite>/main/binary-arm64/Release
    repo/pool/<archive path>/<package>.deb

The indexes are Debian's own signed ``InRelease`` files, not a private re-signing.
Generation needs ``apt-get`` on a Debian/Ubuntu host (CI container or Debian
device); macOS cannot resolve or assemble the snapshot. Rootfs and toolchain
tarballs are included by default so a fully offline device can boot.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tempfile
import urllib.parse
import urllib.request
import zipfile
from datetime import datetime, timezone

ROOT = Path(__file__).resolve().parents[2]
BINARY = "binary-arm64"
ARCHITECTURE = "arm64"
MAX_MEMBER = 256 * 1024 * 1024
MAX_BUNDLE = 2 * 1024 * 1024
MAX_TOTAL = 3 * 1024 * 1024 * 1024
PACKAGE_NAME = re.compile(r"[a-z0-9][a-z0-9+.-]*")
SUITE = re.compile(r"[a-z][a-z0-9-]*")
INRELEASE_HEADER = b"-----BEGIN PGP SIGNED MESSAGE-----"

spec = importlib.util.spec_from_file_location("stage", Path(__file__).with_name("stage-native-payload.py"))
stage = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stage)


def _safe_repo_name(name):
    """Return the path below ``repo/`` or reject traversal and odd members."""
    if not name.startswith("repo/"):
        raise ValueError(f"offline bundle has an unknown member: {name}")
    relative = name[len("repo/"):]
    if "\\" in name or name.startswith("/"):
        raise ValueError(f"offline bundle has an unsafe path: {name}")
    if not relative or any(part in ("", ".", "..") for part in relative.split("/")):
        raise ValueError(f"offline bundle has an unsafe path: {name}")
    return relative


def _read_member(archive, name, limit):
    info = archive.getinfo(name)
    if info.file_size > limit:
        raise ValueError(f"offline bundle member is too large: {name}")
    with archive.open(info) as source:
        data = source.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"offline bundle member is too large: {name}")
    return data


def _parse_bundle(data, manifest):
    try:
        bundle = json.loads(data.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise ValueError(f"offline bundle.json is invalid: {error}")
    if not isinstance(bundle, dict) or bundle.get("schema") != 2:
        raise ValueError("offline bundle schema must be 2; regenerate the offline bundle")
    suite = bundle.get("suite")
    if not isinstance(suite, str) or not SUITE.fullmatch(suite):
        raise ValueError("offline bundle suite is invalid")
    if bundle.get("securitySuite") != suite + "-security":
        raise ValueError("offline bundle securitySuite is invalid")
    created = bundle.get("created")
    try:
        datetime.fromisoformat(str(created).replace("Z", "+00:00"))
    except (TypeError, ValueError):
        raise ValueError("offline bundle created must be ISO-8601")
    seeds = bundle.get("seeds")
    if not isinstance(seeds, list) or not seeds or len(set(seeds)) != len(seeds):
        raise ValueError("offline bundle seeds are invalid")
    if not all(isinstance(seed, str) and PACKAGE_NAME.fullmatch(seed) for seed in seeds):
        raise ValueError("offline bundle seeds are invalid")
    if manifest is not None:
        if suite != manifest["suite"]:
            raise ValueError("offline bundle suite does not match the APK manifest")
        unknown = set(seeds) - set(manifest["packageSeeds"])
        if unknown:
            raise ValueError("offline bundle seeds are outside the APK manifest: " + ", ".join(sorted(unknown)))
    return bundle


def validate_bundle(path, manifest=None):
    """Validate only the bundle structure; no network or apt is required."""
    try:
        archive = zipfile.ZipFile(path)
    except zipfile.BadZipFile as error:
        raise ValueError(f"offline bundle is not a ZIP archive: {error}")
    with archive:
        infos = archive.infolist()
        names = [info.filename for info in infos]
        if len(set(names)) != len(names):
            raise ValueError("offline bundle contains duplicate members")
        if "bundle.json" not in names:
            raise ValueError("offline bundle is missing bundle.json; the old format is no longer compatible")
        if names[0] != "bundle.json":
            raise ValueError("offline bundle must start with bundle.json; regenerate it")
        if sum(max(info.file_size, 0) for info in infos) > MAX_TOTAL:
            raise ValueError("offline bundle is too large")
        bundle = _parse_bundle(_read_member(archive, "bundle.json", MAX_BUNDLE), manifest)
        members = {info.filename: info for info in infos}
        artifacts = set()
        if manifest is not None:
            artifacts = {manifest["rootfs"]["file"], *(tool["file"] for tool in manifest["toolchains"])}
        repos = set()
        pool = 0
        for name, info in members.items():
            if name == "bundle.json" or name in artifacts:
                continue
            if not name.startswith("repo/"):
                raise ValueError(f"offline bundle has an unknown member: {name}")
            relative = _safe_repo_name(name)
            if info.file_size > MAX_MEMBER:
                raise ValueError(f"offline bundle member is too large: {name}")
            repos.add(relative)
            if relative.startswith("pool/"):
                if not relative.endswith(".deb"):
                    raise ValueError("repo/pool may only contain .deb files")
                pool += 1
            elif not relative.startswith("dists/"):
                raise ValueError(f"offline bundle has an unknown member: {name}")
        for suite in (bundle["suite"], bundle["securitySuite"]):
            for leaf in ("InRelease", f"main/{BINARY}/Packages.xz", f"main/{BINARY}/Release"):
                relative = f"dists/{suite}/{leaf}"
                if relative not in repos:
                    raise ValueError(f"offline bundle is missing repo/{relative}")
            inrelease = _read_member(archive, f"repo/dists/{suite}/InRelease", MAX_BUNDLE)
            if not inrelease.startswith(INRELEASE_HEADER):
                raise ValueError(f"repo/dists/{suite}/InRelease is not a signed Debian index")
        if pool == 0:
            raise ValueError("offline bundle repo/pool contains no .deb files")
        return bundle


def _download(url, timeout=120):
    request = urllib.request.Request(url, headers={"User-Agent": "rua-runtime-offline/2"})
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return response.read()


def _verified_download(url, size, digest):
    data = _download(url)
    if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
        raise ValueError("Checksum mismatch: " + url)
    return data


def _ensure_artifact(cache, artifact, package_sources):
    file = cache / artifact["file"]
    if not file.is_file():
        if artifact is package_sources["rootfs"]:
            token_url = "https://auth.docker.io/token?service=registry.docker.io&scope=repository:library/debian:pull"
            with urllib.request.urlopen(token_url, timeout=30) as response:
                token = json.load(response)["token"]
            requests = [urllib.request.Request(artifact["url"], headers={"Authorization": "Bearer " + token})]
        elif "sources" in artifact:
            requests = [urllib.request.Request(source["url"]) for source in artifact["sources"]]
        else:
            requests = [urllib.request.Request(base + artifact["path"]) for base in package_sources["bases"]]
        failure = None
        for request in requests:
            try:
                with urllib.request.urlopen(request, timeout=180) as response:
                    data = response.read(artifact["size"] + 1)
                if len(data) != artifact["size"] or hashlib.sha256(data).hexdigest() != artifact["sha256"]:
                    raise ValueError("Checksum mismatch: " + artifact["file"])
                stage.atomic_bytes(file, data)
                failure = None
                break
            except Exception as error:  # try the next verified source
                failure = error
        if failure:
            raise failure
    if file.stat().st_size != artifact["size"] or hashlib.sha256(file.read_bytes()).hexdigest() != artifact["sha256"]:
        raise ValueError("Invalid cached artifact: " + str(file))
    return file


def _release_packages_digest(inrelease, relative):
    text = inrelease.decode("utf-8", "replace")
    for line in text.splitlines():
        fields = line.split()
        if len(fields) == 3 and fields[2] == relative and re.fullmatch(r"[0-9a-f]{64}", fields[0]):
            return fields[0]
    raise ValueError(f"InRelease does not list {relative}")


def _fetch_dists(repo, base, suite):
    inrelease = _download(base + f"dists/{suite}/InRelease")
    if not inrelease.startswith(INRELEASE_HEADER):
        raise ValueError(f"{base}dists/{suite}/InRelease is not a signed Debian index")
    packages = _download(base + f"dists/{suite}/main/{BINARY}/Packages.xz")
    expected = _release_packages_digest(inrelease, f"main/{BINARY}/Packages.xz")
    if hashlib.sha256(packages).hexdigest() != expected:
        raise ValueError(f"{suite} Packages.xz does not match its signed InRelease")
    release = _download(base + f"dists/{suite}/main/{BINARY}/Release")
    expected_release = _release_packages_digest(inrelease, f"main/{BINARY}/Release")
    if hashlib.sha256(release).hexdigest() != expected_release:
        raise ValueError(f"{suite} component Release does not match its signed InRelease")
    stage.atomic_bytes(repo / "dists" / suite / "InRelease", inrelease)
    stage.atomic_bytes(repo / "dists" / suite / "Release", _download(base + f"dists/{suite}/Release"))
    stage.atomic_bytes(repo / "dists" / suite / "main" / BINARY / "Packages.xz", packages)
    stage.atomic_bytes(repo / "dists" / suite / "main" / BINARY / "Release", release)


def _parse_print_uris(output):
    resolved = []
    for line in output.splitlines():
        line = line.strip()
        if not line.startswith("'"):
            continue
        try:
            uri, _, size, digest = shlex.split(line)
            size = int(size)
        except (ValueError, IndexError):
            continue
        if digest.startswith("SHA256:") and size > 0:
            resolved.append((uri, size, digest[len("SHA256:"):]))
    if not resolved:
        raise ValueError("apt-get --print-uris did not resolve any packages")
    return resolved


def _pool_relative(uri):
    path = urllib.parse.urlsplit(uri).path
    index = path.find("/pool/")
    if index < 0:
        raise ValueError("resolved package URI has no pool path: " + uri)
    return path[index + 1:]


def _apt_options(root, sources, status):
    return [
        "-o", f"Dir::Etc::sourcelist={sources}",
        "-o", "Dir::Etc::sourceparts=-",
        "-o", f"Dir::State::lists={root / 'lists'}",
        "-o", f"Dir::Cache={root / 'cache'}",
        "-o", f"Dir::State::status={status}",
        "-o", "APT::Architecture=" + ARCHITECTURE,
        "-o", "APT::Architectures=" + ARCHITECTURE,
        "-o", "Acquire::Retries=3",
        "-o", "Acquire::Languages=none",
        "-o", "Acquire::Check-Valid-Until=false",
    ]


def _run_apt(root, sources, status, command):
    options = _apt_options(root, sources, status)
    result = subprocess.run(["apt-get", *options, *command], text=True, capture_output=True)
    if result.returncode != 0:
        raise SystemExit("apt-get failed:\n" + (result.stdout + result.stderr).strip())
    return result.stdout


def _fetch_packages(repo, resolved):
    cached = {}
    for uri, size, digest in resolved:
        relative = _pool_relative(uri)
        if relative in cached:
            if cached[relative] != digest:
                raise ValueError("two archives resolve the same pool path with different digests: " + relative)
            continue
        data = _verified_download(uri, size, digest)
        stage.atomic_bytes(repo / relative, data)
        cached[relative] = digest
    return cached


def _bundle_json(suite, security_suite, seeds):
    return {
        "schema": 2,
        "suite": suite,
        "securitySuite": security_suite,
        "created": datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
        "seeds": sorted(seeds),
    }


def _write_zip(out, repo, bundle, artifacts, cache):
    out.parent.mkdir(parents=True, exist_ok=True)
    temporary = out.with_suffix(".tmp")
    try:
        with open(temporary, "w+b") as output:
            with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_STORED) as archive:
                def add(name, data):
                    archive.writestr(zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0)), data)
                add("bundle.json", json.dumps(bundle, sort_keys=True, separators=(",", ":")).encode() + b"\n")
                for path in sorted(repo.rglob("*")):
                    if path.is_file():
                        add("repo/" + path.relative_to(repo).as_posix(), path.read_bytes())
                for artifact in artifacts:
                    add(artifact["file"], (cache / artifact["file"]).read_bytes())
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, out)
        stage.sync_dir(out.parent)
    finally:
        temporary.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, default=Path("target/native-runtime-inputs"))
    parser.add_argument("--out", type=Path, default=Path("target/debian-runtime-offline.zip"))
    parser.add_argument("--seeds", help="space/comma separated package seeds (default: manifest packageSeeds)")
    parser.add_argument("--debian-base", help="Debian archive base (default: first manifest packageSources.debian)")
    parser.add_argument("--security-base", help="Debian security archive base (default: first manifest packageSources.security)")
    parser.add_argument("--keyring", type=Path, default=Path("/usr/share/keyrings/debian-archive-keyring.gpg"))
    parser.add_argument("--without-rootfs", action="store_true", help="omit the rootfs tarball from the ZIP")
    parser.add_argument("--without-toolchains", action="store_true", help="omit Node/uv tarballs from the ZIP")
    args = parser.parse_args()

    if shutil.which("apt-get") is None or shutil.which("dpkg") is None:
        raise SystemExit("prepare-runtime-offline.py needs apt-get and dpkg on a Debian/Ubuntu host "
                         "(CI container or Debian device). macOS cannot generate the signed snapshot.")
    if not args.keyring.is_file():
        raise SystemExit(f"missing Debian archive keyring: {args.keyring}; install debian-archive-keyring or pass --keyring")

    manifest = json.loads((ROOT / "mobile/runtime/runtime-manifest.json").read_text())
    suite = manifest["suite"]
    security_suite = suite + "-security"
    bases = manifest["packageSources"]
    debian_base = (args.debian_base or bases["debian"][0]).rstrip("/") + "/"
    security_base = (args.security_base or bases["security"][0]).rstrip("/") + "/"
    seeds = args.seeds.replace(",", " ").split() if args.seeds else list(manifest["packageSeeds"])
    invalid = [seed for seed in seeds if not PACKAGE_NAME.fullmatch(seed)]
    if invalid or not seeds:
        raise SystemExit("invalid package seeds: " + " ".join(invalid or ["<empty>"]))

    with tempfile.TemporaryDirectory(prefix="rua-offline-") as temporary:
        root = Path(temporary)
        repo = root / "repo"
        apt_root = root / "apt"
        sources = apt_root / "sources.list"
        status = apt_root / "status"
        for directory in (repo, apt_root / "lists", apt_root / "cache", status.parent):
            directory.mkdir(parents=True, exist_ok=True)
        status.write_text("")
        sources.write_text(
            f"deb [signed-by={args.keyring}] {debian_base} {suite} main\n"
            f"deb [signed-by={args.keyring}] {security_base} {security_suite} main\n")
        print(f"Fetching signed {suite} indexes from {debian_base}")
        _run_apt(apt_root, sources, status, ["update"])
        print(f"Resolving {len(seeds)} package seeds for {ARCHITECTURE}")
        output = _run_apt(apt_root, sources, status,
                          ["--print-uris", "--no-install-recommends", "-y", "install", *seeds])
        resolved = _parse_print_uris(output)
        print(f"Downloading {len(resolved)} packages")
        _fetch_packages(repo, resolved)
        _fetch_dists(repo, debian_base, suite)
        _fetch_dists(repo, security_base, security_suite)
        artifacts = []
        if not args.without_rootfs:
            artifacts.append(manifest["rootfs"])
        if not args.without_toolchains:
            artifacts.extend(manifest["toolchains"])
        cache = args.cache
        for artifact in artifacts:
            _ensure_artifact(cache, artifact, {"rootfs": manifest["rootfs"], "bases": bases["debian"]})

        bundle = _bundle_json(suite, security_suite, seeds)
        _write_zip(args.out, repo, bundle, artifacts, cache)
        validate_bundle(args.out, manifest)
        print(f"Verified offline bundle: {args.out} ({args.out.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
