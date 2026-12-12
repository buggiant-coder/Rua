#!/bin/bash
# Install or update the Debian package set from signed APT indexes.
#
# The APK contributes only the rootfs digest, the Debian archive keyring that is
# already inside that rootfs, and a CA bundle. Package identity comes from
# Debian's own InRelease -> Packages -> .deb signature chain; versions are never
# pinned here, so a mirror that has moved on still installs the current release.
#
# Inputs live in /run/rua-install:
#   runtime-manifest.json  provenance copy of the APK manifest
#   ca-certificates.crt    TLS trust anchors for the https APT method
#   package-seeds.txt      one top-level package per line
#   version-floor.txt      "<package> <minimum dpkg version>" per line
#   sources-*.list         ordered candidate sources; first line is a label
#
# --cache-dir points at a persistent directory (the app binds
# files/runtime/downloads/apt to /run/rua-cache/apt) so the APT index lists and
# downloaded .deb files survive retries, reinstalls, and runtime updates. APT
# still runs `update` every time, so only indexes that actually changed are
# fetched again.
set -euo pipefail

mode=""
debian=""
python=""
cache_dir=""
offline=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --mode) mode="${2:-}"; shift 2 ;;
    --debian) debian="${2:-}"; shift 2 ;;
    --python) python="${2:-}"; shift 2 ;;
    --cache-dir) cache_dir="${2:-}"; shift 2 ;;
    --offline) offline=1; shift ;;
    *) echo "install-runtime: unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$mode" in
  install|update) ;;
  *) echo "install-runtime: --mode must be install or update" >&2; exit 2 ;;
esac
[[ "$debian" =~ ^[0-9]+$ ]] || { echo "install-runtime: invalid Debian version" >&2; exit 2; }
[[ "$python" =~ ^[0-9]+\.[0-9]+$ ]] || { echo "install-runtime: invalid Python version" >&2; exit 2; }
# Empty keeps the historical layout under the install root so the host contract
# test (RUA_INSTALL_ROOT) stays self-contained; production always passes the
# persistent guest path.
if [ -n "$cache_dir" ]; then
  [[ "$cache_dir" =~ ^/[A-Za-z0-9._/-]+$ ]] || { echo "install-runtime: invalid cache dir: $cache_dir" >&2; exit 2; }
fi

# Defaults are the guest contract. The RUA_* overrides exist only so the
# contract test can run this script on a host; guest() always starts with an
# empty environment, so production cannot redirect these paths.
root="${RUA_INSTALL_ROOT:-/run/rua-install}"
os_release="${RUA_OS_RELEASE:-/etc/os-release}"
keyring="${RUA_ARCHIVE_KEYRING:-/usr/share/keyrings/debian-archive-keyring.gpg}"
apt_dir="$root/apt"
[ -n "$cache_dir" ] || cache_dir="$apt_dir"
mkdir -p "$apt_dir"
lists="$cache_dir/lists"
archives="$cache_dir/archives"
ca="$root/ca-certificates.crt"

die() { echo "install-runtime: $*" >&2; exit 1; }

[ -s "$root/runtime-manifest.json" ] || die "缺少 runtime-manifest.json"
[ -s "$ca" ] || die "缺少 CA bundle"
[ -s "$root/package-seeds.txt" ] || die "缺少 package-seeds.txt"
[ -s "$root/version-floor.txt" ] || die "缺少 version-floor.txt"
[ -s "$keyring" ] || die "rootfs 缺少 Debian archive keyring"

grep -qx 'ID=debian\|ID="debian"' "$os_release" || die "guest 不是 Debian"
grep -qx "VERSION_ID=\"$debian\"\|VERSION_ID=$debian" "$os_release" || die "guest Debian 版本不是 $debian"

mapfile -t seeds < "$root/package-seeds.txt"
[ "${#seeds[@]}" -gt 0 ] || die "packageSeeds 为空"
for name in "${seeds[@]}"; do
  [[ "$name" =~ ^[a-z0-9][a-z0-9+.-]*$ ]] || die "非法包名：$name"
done

declare -A floors=()
while read -r name version; do
  [ -n "${name:-}" ] || continue
  [[ "$name" =~ ^[a-z0-9][a-z0-9+.-]*$ ]] || die "非法版本下限包名：$name"
  [[ "$version" =~ ^[0-9][A-Za-z0-9.+~:-]*$ ]] || die "非法版本下限：$name=$version"
  floors["$name"]="$version"
done < "$root/version-floor.txt"
[ "${#floors[@]}" -gt 0 ] || die "versionFloor 为空"

installed() {
  dpkg-query -W -f='${Package}\t${Version}\t${db:Status-Abbrev}\n' 2>/dev/null |
    awk -F'\t' '$3 ~ /^ii/ { print $1 "\t" $2 }' | LC_ALL=C sort
}

before="$(installed)"
[ -n "$before" ] || die "无法读取已安装包清单"

mkdir -p "$lists/partial" "$archives/partial"

shopt -s nullglob
sources=("$root"/sources-*.list)
shopt -u nullglob
[ "${#sources[@]}" -gt 0 ] || die "缺少 Debian 安装源"

failures=()
ok=0
for src in "${sources[@]}"; do
  label="$(head -n 1 "$src")"
  echo "RUA_RUNTIME_SOURCE $label"
  : > "$apt_dir/apt.log"
  options=(
    -o "Dir::Etc::sourcelist=$src"
    -o "Dir::Etc::sourceparts=-"
    -o "Dir::State::lists=$lists"
    -o "Dir::Cache::archives=$archives"
    -o "APT::Sandbox::User=root"
    -o "Acquire::Retries=2"
    -o "Acquire::https::Timeout=20"
    -o "Acquire::https::CaInfo=$ca"
    -o "Acquire::Languages=none"
    -o "Acquire::Queue-Mode=access"
    -o "Dpkg::Options::=--force-confold"
  )
  if [ "$offline" -eq 1 ]; then
    # The imported repo carries Debian's real InRelease. Its Valid-Until is a
    # snapshot property, so only the offline branch relaxes that one check;
    # signature verification stays enabled through the rootfs keyring.
    options+=(-o "Acquire::Check-Valid-Until=false")
  fi
  if ! apt-get "${options[@]}" update 2>&1 | tee -a "$apt_dir/apt.log"; then
    failures+=("$label: 索引更新失败：$(tail -n 3 "$apt_dir/apt.log" | tr '\n' ' ')")
    continue
  fi
  if ! apt-get "${options[@]}" --no-remove --no-install-recommends -y install "${seeds[@]}" 2>&1 | tee -a "$apt_dir/apt.log"; then
    failures+=("$label: 软件包安装失败：$(tail -n 3 "$apt_dir/apt.log" | tr '\n' ' ')")
    continue
  fi
  if ! apt-get "${options[@]}" check 2>&1 | tee -a "$apt_dir/apt.log"; then
    failures+=("$label: APT 一致性检查失败：$(tail -n 3 "$apt_dir/apt.log" | tr '\n' ' ')")
    continue
  fi
  ok=1
  break
done
if [ "$ok" -ne 1 ]; then
  echo "所有 Debian 安装源均失败：" >&2
  printf ' - %s\n' "${failures[@]}" >&2
  exit 1
fi

after="$(installed)"
removed="$(awk -F'\t' 'NR==FNR { kept[$1]=1; next } !($1 in kept) { print $1 }' <(printf '%s\n' "$after") <(printf '%s\n' "$before"))"
[ -z "$removed" ] || die "安装移除了已有软件包：$removed"

[ -z "$(dpkg --audit)" ] || die "dpkg --audit 报告了不完整状态"

for name in "${!floors[@]}"; do
  actual="$(dpkg-query -W -f='${Version}' "$name")" || die "缺少 $name"
  dpkg --compare-versions "$actual" ge "${floors[$name]}" ||
    die "$name $actual 低于版本下限 ${floors[$name]}"
done

python3 -c 'import ssl, sqlite3, venv' || die "python3 缺少 ssl/sqlite3/venv"
python3 -c 'import sys; assert sys.version_info[:2] == tuple(int(part) for part in sys.argv[1].split("."))' "$python" ||
  die "python3 不是预期的 $python"
venv_dir="$(mktemp -d /tmp/rua-venv-XXXXXX)"
trap 'rm -rf "$venv_dir"' EXIT
python3 -m venv "$venv_dir" || die "python3 -m venv 失败"
trap - EXIT
rm -rf "$venv_dir"

count="$(printf '%s\n' "$after" | wc -l | tr -d ' ')"
echo "RUA_RUNTIME_READY packages=$count"
