#!/usr/bin/env bash
set -euo pipefail

# Builds strictly LGPL FFmpeg and FFprobe binaries from official FFmpeg source
# for macOS (Apple Silicon or Intel) using Xcode Command Line Tools with zero
# Homebrew dependencies.
#
# Output:
#   src-tauri/binaries/ffmpeg-<target-triple>
#   src-tauri/binaries/ffprobe-<target-triple>

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
BINARIES_DIR="${REPO_ROOT}/src-tauri/binaries"

FFMPEG_VERSION="${FFMPEG_VERSION:-7.1.1}"
FFMPEG_SOURCE_URL="${FFMPEG_SOURCE_URL:-https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz}"
MACOS_DEPLOYMENT_TARGET="${MACOS_DEPLOYMENT_TARGET:-12.0}"

TARGET=""
FORCE=0

usage() {
  cat <<'EOF'
Usage: scripts/build-ffmpeg-lgpl-macos.sh [options]

Options:
  --target <triple>  Target triple: aarch64-apple-darwin or x86_64-apple-darwin
                     (defaults to current macOS host architecture)
  --force            Rebuild and overwrite existing binaries
  -h, --help         Show this help message

Environment variables:
  FFMPEG_VERSION            FFmpeg version to build (default: 7.1.1)
  FFMPEG_SOURCE_URL         Override FFmpeg source tarball URL
  MACOS_DEPLOYMENT_TARGET   Minimum macOS version (default: 12.0)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      if [[ $# -lt 2 || -z "${2}" || "${2}" == -* ]]; then
        echo "Error: Missing value for --target." >&2
        exit 1
      fi
      TARGET="$2"
      shift 2
      ;;
    --target=*)
      TARGET="${1#--target=}"
      if [[ -z "${TARGET}" ]]; then
        echo "Error: Missing value for --target=." >&2
        exit 1
      fi
      shift
      ;;
    --force)
      FORCE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Error: Unknown argument: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "Error: scripts/build-ffmpeg-lgpl-macos.sh must be run on macOS." >&2
  exit 1
fi

HOST_ARCH="$(uname -m)"
if [[ -z "${TARGET}" ]]; then
  case "${HOST_ARCH}" in
    arm64)
      TARGET="aarch64-apple-darwin"
      ;;
    x86_64)
      TARGET="x86_64-apple-darwin"
      ;;
    *)
      echo "Error: Unsupported macOS host architecture: ${HOST_ARCH}" >&2
      exit 1
      ;;
  esac
fi

case "${TARGET}" in
  aarch64-apple-darwin)
    FFMPEG_ARCH="arm64"
    ;;
  x86_64-apple-darwin)
    FFMPEG_ARCH="x86_64"
    ;;
  *)
    echo "Error: Unsupported macOS target triple \"${TARGET}\". Expected aarch64-apple-darwin or x86_64-apple-darwin." >&2
    exit 1
    ;;
esac

FFMPEG_OUT="${BINARIES_DIR}/ffmpeg-${TARGET}"
FFPROBE_OUT="${BINARIES_DIR}/ffprobe-${TARGET}"

verify_lgpl_binary() {
  local bin_path="$1"
  local tool_name="$2"

  if [[ ! -x "${bin_path}" ]]; then
    echo "Error: Binary is missing or not executable: ${bin_path}" >&2
    exit 1
  fi

  local version_output
  version_output="$("${bin_path}" -version 2>&1)"

  local first_line
  first_line="$(printf '%s\n' "${version_output}" | head -n 1)"
  if [[ ! "${first_line}" =~ ^${tool_name}[[:space:]]+version[[:space:]]+ ]]; then
    echo "Error: Unexpected ${tool_name} -version header: ${first_line}" >&2
    exit 1
  fi

  if printf '%s\n' "${version_output}" | grep -Eq '(^|[[:space:]])--enable-gpl([[:space:]]|$)'; then
    echo "Error: LGPL compliance check FAILED for ${bin_path}: found --enable-gpl." >&2
    exit 1
  fi
  if printf '%s\n' "${version_output}" | grep -Eq '(^|[[:space:]])--enable-nonfree([[:space:]]|$)'; then
    echo "Error: LGPL compliance check FAILED for ${bin_path}: found --enable-nonfree." >&2
    exit 1
  fi

  echo "Verified LGPL (${tool_name}): ${first_line}"
}

if [[ "${FORCE}" -eq 0 && -f "${FFMPEG_OUT}" && -f "${FFPROBE_OUT}" ]]; then
  echo "macOS sidecars for ${TARGET} already exist (pass --force to rebuild)."
  if [[ "${HOST_ARCH}" == "${FFMPEG_ARCH}" ]]; then
    verify_lgpl_binary "${FFMPEG_OUT}" "ffmpeg"
    verify_lgpl_binary "${FFPROBE_OUT}" "ffprobe"
  else
    echo "Skipping runtime -version check because target arch (${FFMPEG_ARCH}) differs from host arch (${HOST_ARCH})."
  fi
  exit 0
fi

for cmd in curl tar make clang xcrun; do
  if ! command -v "${cmd}" >/dev/null 2>&1; then
    echo "Error: Required tool \"${cmd}\" not found. Install Xcode Command Line Tools." >&2
    exit 1
  fi
done

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/ffmpeg-lgpl-macos.XXXXXX")"
cleanup() {
  rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

TARBALL="${WORK_DIR}/ffmpeg-${FFMPEG_VERSION}.tar.xz"
SRC_DIR="${WORK_DIR}/ffmpeg-${FFMPEG_VERSION}"

echo "Downloading official FFmpeg ${FFMPEG_VERSION} source from ${FFMPEG_SOURCE_URL}..."
curl -fsSL --retry 3 --retry-delay 2 -o "${TARBALL}" "${FFMPEG_SOURCE_URL}"

echo "Extracting FFmpeg source..."
tar -xJf "${TARBALL}" -C "${WORK_DIR}"

if [[ ! -d "${SRC_DIR}" ]]; then
  echo "Error: Expected source directory not found: ${SRC_DIR}" >&2
  exit 1
fi

SDK_PATH="$(xcrun --sdk macosx --show-sdk-path)"
CFLAGS="-arch ${FFMPEG_ARCH} -mmacosx-version-min=${MACOS_DEPLOYMENT_TARGET} -isysroot ${SDK_PATH}"
LDFLAGS="-arch ${FFMPEG_ARCH} -mmacosx-version-min=${MACOS_DEPLOYMENT_TARGET} -isysroot ${SDK_PATH}"

CONFIGURE_ARGS=(
  "--prefix=${WORK_DIR}/install"
  "--arch=${FFMPEG_ARCH}"
  "--cc=clang"
  "--cxx=clang++"
  "--extra-cflags=${CFLAGS}"
  "--extra-ldflags=${LDFLAGS}"
  "--disable-gpl"
  "--disable-nonfree"
  "--disable-doc"
  "--disable-ffplay"
  "--disable-network"
  "--disable-debug"
  "--enable-pic"
  "--enable-static"
  "--disable-shared"
  "--disable-autodetect"
  "--enable-videotoolbox"
  "--enable-audiotoolbox"
  "--enable-zlib"
)

if [[ "${HOST_ARCH}" != "${FFMPEG_ARCH}" ]]; then
  CONFIGURE_ARGS+=(
    "--enable-cross-compile"
    "--target-os=darwin"
  )
fi

if [[ "${FFMPEG_ARCH}" == "x86_64" ]]; then
  if ! command -v nasm >/dev/null 2>&1 && ! command -v yasm >/dev/null 2>&1; then
    echo "Notice: nasm/yasm not found; disabling x86 assembly optimizations for clean Xcode CLT build."
    CONFIGURE_ARGS+=("--disable-x86asm")
  fi
fi

JOBS="$(sysctl -n hw.ncpu 2>/dev/null || echo 4)"

echo "Configuring strictly LGPL FFmpeg ${FFMPEG_VERSION} for ${TARGET} (arch=${FFMPEG_ARCH})..."
(
  cd "${SRC_DIR}"
  ./configure "${CONFIGURE_ARGS[@]}"
  echo "Building ffmpeg and ffprobe with ${JOBS} parallel jobs..."
  make -j"${JOBS}" ffmpeg ffprobe
)

mkdir -p "${BINARIES_DIR}"
cp "${SRC_DIR}/ffmpeg" "${FFMPEG_OUT}"
cp "${SRC_DIR}/ffprobe" "${FFPROBE_OUT}"
chmod +x "${FFMPEG_OUT}" "${FFPROBE_OUT}"

echo "Installed ${FFMPEG_OUT}"
echo "Installed ${FFPROBE_OUT}"

if [[ "${HOST_ARCH}" == "${FFMPEG_ARCH}" ]]; then
  verify_lgpl_binary "${FFMPEG_OUT}" "ffmpeg"
  verify_lgpl_binary "${FFPROBE_OUT}" "ffprobe"
else
  echo "Skipping runtime -version check because target arch (${FFMPEG_ARCH}) differs from host arch (${HOST_ARCH})."
fi
