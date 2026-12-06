#!/usr/bin/env python3
"""Prefetch and verify the pinned Android native packages for offline APK builds.

The `.deb` bytes are third-party binaries, so they are not committed. They live in
a git-ignored directory (default `mobile/runtime/vendor`, override with `--dir` or
`RUA_NATIVE_VENDOR_DIR`). APK staging reads that directory first and downloads a
package only when it is missing, so running this once per pinned version keeps
builds repeatable, offline-capable, and independent of `target/` cleans.
"""
import argparse
import importlib.util
import sys
from pathlib import Path

spec = importlib.util.spec_from_file_location("stage", Path(__file__).with_name("stage-native-payload.py"))
stage = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stage)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dir", type=Path, help="vendor directory (default: mobile/runtime/vendor)")
    parser.add_argument("--check", action="store_true", help="verify only; never download or delete")
    parser.add_argument("--prune", action="store_true", help="delete .deb files that are not pinned")
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[2]
    manifest = stage.load_manifest(repo)
    directory = args.dir or stage.native_dependency_dir(repo)
    pinned = {Path(package["Filename"]).name for package in manifest["packages"]}
    failures = 0
    for package in manifest["packages"]:
        name = Path(package["Filename"]).name
        archive = directory / name
        if archive.exists():
            try:
                stage.verify_archive(package, archive)
            except ValueError as error:
                if args.check:
                    print(f"INVALID {name}: {error}", file=sys.stderr)
                    failures += 1
                    continue
                print(f"Replacing unverified {name}", file=sys.stderr)
            else:
                print(f"ok      {name} ({archive.stat().st_size} bytes)")
                continue
        elif args.check:
            print(f"MISSING {name}", file=sys.stderr)
            failures += 1
            continue
        stage.download_package(manifest, package, archive)
        stage.verify_archive(package, archive)
        print(f"fetched {name} ({archive.stat().st_size} bytes)")
    if args.prune and not args.check:
        for leftover in sorted(directory.glob("*.deb")):
            if leftover.name not in pinned:
                leftover.unlink()
                print(f"pruned  {leftover.name}")
    if args.check and failures:
        raise SystemExit(f"{failures} of {len(pinned)} pinned packages missing or invalid in {directory}")
    print(f"Vendored {len(pinned)} pinned packages in {directory} (git-ignored)")


if __name__ == "__main__":
    main()
