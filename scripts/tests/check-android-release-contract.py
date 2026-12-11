#!/usr/bin/env python3
"""SDK-free APK packaging and release contracts; never contact a real device."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import runpy
import subprocess
import tempfile
import textwrap
import unittest
import zipfile
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]


class AndroidReleaseContractTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="rua android scripts ")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.log = self.root / "calls.jsonl"
        self.env = {**os.environ, "RUA_SCRIPT_TEST_LOG": str(self.log),
                    "ANDROID_HOME": str(self.root / "sdk"), "ANDROID_SDK_ROOT": "",
                    "PATH": str(self.root / "bin") + os.pathsep + os.environ["PATH"]}
        self.script("scripts/android/report-native-apk.py", """import json, os, sys
with open(os.environ['RUA_SCRIPT_TEST_LOG'], 'a') as log:
    log.write(json.dumps(['verify', *sys.argv[1:]]) + '\\n')
sys.exit(int(os.environ.get('RUA_SCRIPT_TEST_VERIFY_EXIT', '0')))
""")

    def script(self, name, source):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source)
        path.chmod(0o755)
        return path


    def calls(self, kind):
        if not self.log.exists():
            return []
        return [call for line in self.log.read_text().splitlines()
                if (call := json.loads(line))[0] == kind]






    def test_apk_signer_digest_supports_numbered_and_sdk_scoped_certificates(self):
        parse = runpy.run_path(str(ROOT / 'scripts/android/report-native-apk.py'))['signer_sha256']
        digest = 'ab' * 32
        for name in ('Signer #1', 'Signer (minSdkVersion=28, maxSdkVersion=2147483647)', 'V2 Signer:'):
            with self.subTest(name=name):
                self.assertEqual(parse(f'{name} certificate SHA-256 digest: {digest}\n'), digest)
        with self.assertRaisesRegex(ValueError, 'did not report'):
            parse('Source Stamp Signer certificate SHA-256 digest: ' + digest)
        with self.assertRaisesRegex(ValueError, 'multiple signing certificates'):
            parse(f'Signer #1 certificate SHA-256 digest: {digest}\n'
                  f'Signer #2 certificate SHA-256 digest: {"cd" * 32}\n')


    def test_apk_rejects_termux_classes_including_renamed_documents_provider(self):
        inspect = runpy.run_path(str(ROOT / 'scripts/android/report-native-apk.py'))['inspect']
        # Any build-tools revision satisfies the report's tool lookup.
        (self.root / 'sdk/build-tools/35.0.0').mkdir(parents=True)
        for marker in (b'Lcom/termux/app/TermuxService;', b'Lcom/rua/mobile/RuaDocumentsProvider;'):
            with self.subTest(marker=marker):
                apk = self.root / 'retained-termux.apk'
                with zipfile.ZipFile(apk, 'w') as archive:
                    archive.writestr('classes.dex', marker)
                with patch.dict(os.environ, self.env), patch('subprocess.check_output', return_value=''):
                    with self.assertRaisesRegex(ValueError, 'Termux'):
                        inspect(apk)


    def prepare_gate(self, contract_exit):
        gate = self.root / 'scripts/tests/release-gate.sh'
        gate.parent.mkdir(parents=True)
        shutil.copy2(ROOT / 'scripts/tests/release-gate.sh', gate)
        for name in ('clippy-touched', 'check-feature-flags', 'check-config-roundtrip', 'check-threat-model-coverage'):
            self.script('scripts/tests/' + name + '.sh', '#!/bin/sh\nexit 0\n')
        self.script('scripts/release/check-desktop-signing-config.sh', '#!/bin/sh\nexit 0\n')
        for name in ('check-desktop-release-contract', 'check-desktop-automation-staging'):
            self.script('scripts/tests/' + name + '.py', 'pass\n')
        self.script('scripts/tests/check-android-release-contract.py', f'raise SystemExit({contract_exit})\n')
        self.script('bin/cargo', '#!/bin/sh\nexit 0\n')
        return gate

    def test_release_gate_propagates_android_contract_failure(self):
        gate = self.prepare_gate(9)
        report = self.root / 'gate report.txt'
        result = subprocess.run(['bash', str(gate), '--report', str(report)],
                                cwd=self.root, env=self.env, text=True, capture_output=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn('FAIL: android-release-contract', report.read_text())
        self.assertIn('Total: 10  Passed: 9  Failed: 1', report.read_text())

    def test_release_gate_checks_requested_apk_and_propagates_failure(self):
        gate = self.prepare_gate(0)
        for status in (0, 9):
            with self.subTest(apk_verifier_exit=status):
                self.env['RUA_SCRIPT_TEST_VERIFY_EXIT'] = str(status)
                result = subprocess.run(['bash', str(gate), '--android-apk', '/tmp/native app.apk'],
                                        cwd=self.root, env=self.env, text=True, capture_output=True)
                self.assertEqual(result.returncode, 0 if status == 0 else 1, result.stderr)
                self.assertIn('Results: 11/11 passed' if status == 0 else 'FAIL: android-apk-payload', result.stdout)
        self.assertEqual(self.calls('verify')[-1][1:3], ['--apk', '/tmp/native app.apk'])


    @unittest.skipIf(os.name == "nt", "Android packaging runs on Unix hosts")
    def test_packaging_locks_dependency_install_and_artifact_staging(self):
        for name in ("package-mobile-apk.sh", "with-console-build-lock.py"):
            shutil.copy2(ROOT / "scripts" / name, self.root / "scripts" / name)
        mobile = self.root / "mobile/mobile-shell"
        mobile.mkdir(parents=True)
        (mobile / "gradle.properties").write_text("ndkVersion=test\n")
        native = self.root / "target/aarch64-linux-android/release-android/rua"
        native.parent.mkdir(parents=True)
        native.write_bytes(b"fixture native binary")
        (self.root / "sdk").mkdir(exist_ok=True)
        for tool in ("java", "patchelf"):
            self.script("bin/" + tool, "#!/bin/sh\nexit 0\n")
        probe = """#!/usr/bin/env python3
import fcntl, json, os, sys
from pathlib import Path
root = Path(os.environ['RUA_SCRIPT_TEST_LOG']).parent
path = root / 'target/console-build.lock'
path.parent.mkdir(exist_ok=True)
with path.open('a+b') as lock:
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        held = False
    except BlockingIOError:
        held = True
with open(os.environ['RUA_SCRIPT_TEST_LOG'], 'a') as log:
    log.write(json.dumps(['console-lock', Path(sys.argv[0]).name, sys.argv[1:], held]) + '\\n')
if Path(sys.argv[0]).name == 'gradlew' and any('properties' in arg for arg in sys.argv):
    # The packaging entry point queries the app build directory instead of
    # assuming the default location, so report the same layout it produces below.
    print('buildDir: ' + str(root / 'mobile/mobile-shell/app/build'))
elif Path(sys.argv[0]).name == 'gradlew':
    apk = root / 'mobile/mobile-shell/app/build/outputs/apk/release/rua-release-arm64-v8a.apk'
    apk.parent.mkdir(parents=True, exist_ok=True)
    apk.write_bytes(b'fixture APK')
"""
        self.script("bin/npm", probe)
        self.script("mobile/mobile-shell/gradlew", probe)
        (self.root / "console").mkdir()
        # Pin the Gradle entry point so the test always runs the fixture
        # wrapper rather than a host-installed Gradle.
        env = {**self.env, "RUA_GRADLE": str(mobile / "gradlew")}
        env.pop("CARGO_TARGET_DIR", None)
        env.pop("RUA_ANDROID_BINARY", None)
        result = subprocess.run(
            ["bash", str(self.root / "scripts/package-mobile-apk.sh"),
             "--release", "--skip-runtime-build", "--out-dir", str(self.root / "APK output")],
            cwd=self.root, env=env, text=True, capture_output=True, timeout=20,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        calls = self.calls("console-lock")
        # The last two Gradle invocations resolve the build directory and package.
        self.assertEqual([call[1] for call in calls], ["npm", "npm", "gradlew", "gradlew"])
        self.assertTrue(any("properties" in arg for arg in calls[-2][2]))
        self.assertFalse(any("properties" in arg for arg in calls[-1][2]))
        self.assertTrue(all(call[3] for call in calls), calls)
        self.assertTrue((self.root / "APK output/rua-release-arm64-v8a.apk").is_file())
        # Child failures propagate, and the OS lock is released for another build.
        wrapper = self.root / "scripts/with-console-build-lock.py"
        for status in (7, 0):
            completed = subprocess.run(["python3", str(wrapper), "bash", "-c", f"exit {status}"],
                                       env=self.env, timeout=5)
            self.assertEqual(completed.returncode, status)

    @unittest.skipIf(os.name == "nt", "Android packaging runs on Unix hosts")
    def test_native_runtime_links_against_the_declared_platform(self):
        # cargo-ndk's -P defaults to 21 and is injected as a linker environment
        # variable, which outranks the linker in .cargo/config.toml. Omitting it
        # therefore lowers the recorded platform below the declared minimum
        # without failing the build, so the flag must always be passed.
        for name, text in (
            ("scripts/android/build-android-native-runtime.sh",
             (ROOT / "scripts/android/build-android-native-runtime.sh").read_text()),
            ("scripts/package-mobile-apk.sh", (ROOT / "scripts/package-mobile-apk.sh").read_text()),
        ):
            shutil.copy2(ROOT / name, self.root / name)
        mobile = self.root / "mobile/mobile-shell"
        mobile.mkdir(parents=True)
        (mobile / "gradle.properties").write_text("ndkVersion=test\nminSdkVersion=26\n")
        self.script("bin/cargo-ndk", "#!/bin/sh\nexit 0\n")
        self.script("bin/rustup", "#!/bin/sh\necho aarch64-linux-android\n")
        # Record the arguments cargo-ndk receives, then produce the artifact the
        # script inspects so the run reaches its platform report.
        self.script("bin/cargo", """#!/bin/sh
printf '%s\n' "$@" >> "$RUA_SCRIPT_TEST_ROOT/cargo-args.txt"
out="$RUA_SCRIPT_TEST_ROOT/target/aarch64-linux-android/debug"
mkdir -p "$out" && : > "$out/rua"
""")
        # The script honours CARGO_TARGET_DIR, so drop any inherited value and
        # let it place the artifact inside the sandbox instead of the developer's
        # real build directory.
        env = {**self.env, "ANDROID_NDK_HOME": str(self.root / "ndk"),
               "RUA_SCRIPT_TEST_ROOT": str(self.root)}
        env.pop("CARGO_TARGET_DIR", None)
        result = subprocess.run(
            ["bash", str(self.root / "scripts/android/build-android-native-runtime.sh"), "--debug"],
            cwd=self.root, env=env, text=True, capture_output=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        args = (self.root / "cargo-args.txt").read_text().split()
        self.assertIn("-P", args, f"cargo ndk called without -P: {args}")
        self.assertEqual(args[args.index("-P") + 1], "26",
                         "platform must follow minSdkVersion, not cargo-ndk's default 21")

    def test_native_packaging_shell_entrypoints_parse(self):
        for name in ('scripts/package-mobile-apk.sh', 'scripts/android/build-android-native-runtime.sh',
                     'scripts/tests/release-gate.sh', 'mobile/runtime/install-runtime.sh'):
            with self.subTest(script=name):
                result = subprocess.run(['bash', '-n', str(ROOT / name)], text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr)

    @unittest.skipIf(os.name == "nt", "The runtime installer is a POSIX shell script")
    def test_install_runtime_falls_back_between_mirrors_and_enforces_invariants(self):
        runtime = self.root / "runtime"
        runtime.mkdir()
        for name in ("runtime-manifest.json", "ca-certificates.crt", "install-runtime.sh"):
            shutil.copy2(ROOT / "mobile/runtime" / name, runtime / name)
        (runtime / "package-seeds.txt").write_text("python3\n")
        (runtime / "version-floor.txt").write_text("python3 3.13\nlibc6 2.41\n")
        for index, name in enumerate(("first.invalid", "second.invalid"), start=1):
            (runtime / f"sources-{index}.list").write_text(
                f"# {name}\n"
                f"deb [signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] https://{name}/debian trixie main\n"
                f"deb [signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] https://{name}/debian-security trixie-security main\n")
        os_release = self.root / "os-release"
        os_release.write_text('ID=debian\nVERSION_ID="13"\n')
        keyring = self.root / "debian-archive-keyring.gpg"
        keyring.write_bytes(b"test keyring")
        status = self.root / "dpkg.status"
        status.write_text("python3\t3.13.5-2+deb13u5\tii \nlibc6\t2.41-12+deb13u4\tii \n")
        apt_log = self.root / "apt.log"
        self.script("bin/apt-get", textwrap.dedent("""\
            #!/bin/bash
            for arg in "$@"; do
              case "$arg" in
                update) mode=update ;;
                install) mode=install ;;
                check) mode=check ;;
                Dir::Etc::sourcelist=*) source=${arg#Dir::Etc::sourcelist=} ;;
              esac
            done
            echo "${mode:-?} ${source##*/}" >> "$RUA_TEST_APT_LOG"
            if [ "$mode" = update ] && [ "${source##*/}" = sources-1.list ]; then
              echo "first mirror is unavailable" >&2
              exit 100
            fi
            if [ "$mode" = install ] && [ -n "${RUA_TEST_DROP:-}" ]; then
              awk -F '\\t' -v drop="$RUA_TEST_DROP" '$1 != drop' "$RUA_TEST_STATE" > "$RUA_TEST_STATE.tmp"
              mv "$RUA_TEST_STATE.tmp" "$RUA_TEST_STATE"
            fi
            exit 0
            """))
        self.script("bin/dpkg-query", textwrap.dedent("""\
            #!/bin/bash
            format=""
            name=""
            while [ "$#" -gt 0 ]; do
              case "$1" in
                -W) shift ;;
                -f=*) format=${1#-f=}; shift ;;
                -f) format=$2; shift 2 ;;
                *) name=$1; shift ;;
              esac
            done
            if [ "$format" = '${Version}' ] && [ -n "$name" ]; then
              awk -F '\\t' -v name="$name" '$1 == name { print $2 }' "$RUA_TEST_STATE"
            else
              cat "$RUA_TEST_STATE"
            fi
            """))
        self.script("bin/dpkg", textwrap.dedent("""\
            #!/bin/bash
            case "$1" in
              --audit|--compare-versions) exit 0 ;;
            esac
            exit 1
            """))
        self.script("bin/python3", textwrap.dedent("""\
            #!/bin/bash
            if [ "$1" = "-m" ] && [ "$2" = "venv" ]; then mkdir -p "$3"; fi
            exit 0
            """))
        env = {**self.env, "RUA_INSTALL_ROOT": str(runtime), "RUA_OS_RELEASE": str(os_release),
               "RUA_ARCHIVE_KEYRING": str(keyring), "RUA_TEST_STATE": str(status),
               "RUA_TEST_APT_LOG": str(apt_log)}
        command = ["bash", str(runtime / "install-runtime.sh"), "--mode", "install",
                   "--debian", "13", "--python", "3.13"]
        result = subprocess.run(command, env=env, text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("RUA_RUNTIME_READY packages=2", result.stdout)
        calls = apt_log.read_text().splitlines()
        self.assertIn("update sources-1.list", calls)
        self.assertIn("update sources-2.list", calls)
        self.assertIn("install sources-2.list", calls)
        self.assertNotIn("install sources-1.list", calls)

        status.write_text("python3\t3.13.5-2+deb13u5\tii \nlibc6\t2.41-12+deb13u4\tii \n")
        failed = subprocess.run(command, env={**env, "RUA_TEST_DROP": "libc6"},
                                text=True, capture_output=True, timeout=30)
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("移除了已有软件包", failed.stderr)

    def make_offline_zip(self, name, *, schema=2, omit=(), extra=None, pool=True, toolchain=True):
        path = self.root / name
        bundle = {"schema": schema, "suite": "trixie", "securitySuite": "trixie-security",
                  "created": "2026-12-01T00:00:00Z", "seeds": ["python3"], "toolchains": []}
        files = {"bundle.json": b""}
        if toolchain:
            data = b"fixture wheel bytes"
            tool = {"name": "uv", "version": "0.13.13",
                    "file": "uv-0.13.13-py3-none-manylinux_2_17_aarch64.whl", "size": len(data),
                    "sha256": hashlib.sha256(data).hexdigest(), "format": "wheel"}
            bundle["toolchains"].append(tool)
            files["toolchains/" + tool["file"]] = data
        files["bundle.json"] = json.dumps(bundle).encode()
        for suite in ("trixie", "trixie-security"):
            files[f"repo/dists/{suite}/InRelease"] = b"-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n"
            files[f"repo/dists/{suite}/Release"] = b"Suite: trixie\n"
            files[f"repo/dists/{suite}/main/binary-arm64/Packages.xz"] = b"\xfd7zXZ\x00fixture"
            files[f"repo/dists/{suite}/main/binary-arm64/Release"] = b"Archive: trixie\n"
        if pool:
            files["repo/pool/main/p/python3/python3_3.13.5-1_arm64.deb"] = b"!<arch>\n"
        for member in omit:
            files.pop(member, None)
        if extra:
            files.update(extra)
        with zipfile.ZipFile(path, "w") as archive:
            for member, data in files.items():
                archive.writestr(member, data)
        return path

    def test_offline_bundle_layout(self):
        validate = runpy.run_path(str(ROOT / "scripts/android/prepare-runtime-offline.py"))["validate_bundle"]
        validate(self.make_offline_zip("valid-offline.zip"))
        cases = {
            "missing-inrelease.zip": (dict(omit=("repo/dists/trixie/InRelease",)), "InRelease"),
            "traversal.zip": (dict(extra={"repo/../escape": b"x"}), r"\.\."),
            "unknown-member.zip": (dict(extra={"notes.txt": b"x"}), "unknown"),
            "legacy-schema.zip": (dict(schema=1), "schema"),
            "missing-bundle.zip": (dict(omit=("bundle.json",)), "bundle.json"),
            "missing-toolchain.zip": (dict(omit=("toolchains/uv-0.13.13-py3-none-manylinux_2_17_aarch64.whl",)), "missing"),
            "toolchain-digest.zip": (dict(extra={"toolchains/uv-0.13.13-py3-none-manylinux_2_17_aarch64.whl": b"x" * 19}), "digest"),
            "stray-toolchain.zip": (dict(extra={"toolchains/extra.whl": b"x"}), "unknown"),
        }
        for name, (kwargs, message) in cases.items():
            with self.subTest(name=name):
                with self.assertRaisesRegex(ValueError, message):
                    validate(self.make_offline_zip(name, **kwargs))

    def test_download_manifests_pin_debian_and_minimal_native_dependencies(self):
        manifest = json.loads((ROOT / 'mobile/runtime/runtime-manifest.json').read_text())
        self.assertTrue(manifest['id'].startswith('debian-'))
        self.assertEqual(manifest['architecture'], 'arm64')
        self.assertEqual(manifest['schema'], 3)
        self.assertNotIn('packages', manifest)
        self.assertNotIn('snapshot', manifest)
        self.assertGreaterEqual(len(manifest['packageSeeds']), 8)
        self.assertTrue(all(re.fullmatch(r'[a-z0-9][a-z0-9+.-]*', name) for name in manifest['packageSeeds']))
        self.assertIn('python3', manifest['versionFloor'])
        self.assertIn('libc6', manifest['versionFloor'])
        artifacts = [manifest['rootfs'], manifest['caBundle']]
        self.assertEqual(len({item['file'] for item in artifacts}), len(artifacts))
        for item in artifacts:
            self.assertEqual(Path(item['file']).name, item['file'])
            self.assertGreater(item['size'], 0)
            self.assertRegex(item['sha256'], r'^[0-9a-f]{64}$')
        # Toolchains are resolved at install time: policy only, never pinned bytes.
        self.assertEqual({tool['name'] for tool in manifest['toolchains']}, {'node', 'uv'})
        for tool in manifest['toolchains']:
            self.assertNotIn('file', tool)
            self.assertNotIn('size', tool)
            self.assertNotIn('sha256', tool)
            self.assertIn(tool['format'], ('tar.gz', 'wheel'))
            self.assertIn(tool['resolution']['provider'], ('pypi', 'nodejs-dist'))
            self.assertTrue(tool['resolution']['index'].startswith('https://'))
            self.assertRegex(tool['resolution']['floor'], r'^[0-9]+(?:\.[0-9]+)*$')
            self.assertTrue(tool['mirrors'])
            self.assertTrue(all(base.startswith('https://') for base in tool['mirrors']))
        self.assertNotIn('github-release', json.dumps(manifest))
        # Domestic mirrors are the preferred group; the official Debian archive is last.
        for archive, official in (('debian', 'https://deb.debian.org/debian/'),
                                  ('security', 'https://deb.debian.org/debian-security/')):
            sources = manifest['packageSources'][archive]
            self.assertGreater(len(sources), 1, archive)
            self.assertEqual(sources[-1], official, archive)
            self.assertTrue(all(base.startswith('https://') for base in sources), archive)
            self.assertNotIn(official, sources[:-1], archive)
        ca_bundle = ROOT / 'mobile/runtime' / manifest['caBundle']['file']
        self.assertEqual(hashlib.sha256(ca_bundle.read_bytes()).hexdigest(), manifest['caBundle']['sha256'])
        self.assertEqual(ca_bundle.stat().st_size, manifest['caBundle']['size'])
        self.assertTrue((ROOT / 'mobile/runtime/install-runtime.sh').is_file())
        urls = [manifest['rootfs']['url'],
                *(url for bases in manifest['packageSources'].values() for url in bases),
                *(tool['resolution']['index'] for tool in manifest['toolchains']),
                *(base for tool in manifest['toolchains'] for base in tool['mirrors'])]
        for url in urls:
            self.assertTrue(url.startswith('https://'), url)
        native = json.loads((ROOT / 'mobile/runtime/native-dependencies.json').read_text())
        self.assertEqual({item['Package'] for item in native['packages']},
                         {'proot', 'libtalloc', 'libandroid-shmem'})
        for item in native['packages']:
            self.assertGreater(int(item['Size']), 0)
            self.assertRegex(item['SHA256'], r'^[0-9a-f]{64}$')
            self.assertTrue(item['SourceURL'].startswith('https://'))
            self.assertRegex(item['SourceSHA256'], r'^[0-9a-f]{64}$')


if __name__ == '__main__':
    unittest.main(verbosity=2)
