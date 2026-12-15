#!/usr/bin/env sh
set -eu

REPO="${DEV_BRIDGE_REPO:-zkz098/dev-bridge}"
VERSION="${DEV_BRIDGE_VERSION:-latest}"
INSTALL_DIR="${DEV_BRIDGE_INSTALL_DIR:-${HOME}/.local/bin}"

usage() {
  cat <<'EOF'
Install dev-bridge on Linux (x86_64) from GitHub Releases.

Usage:
  install.sh [--version <TAG>] [--dir <INSTALL_DIR>]

Options:
  --version <TAG>   Release tag to install (default: latest, e.g. v0.1.0)
  --dir <PATH>      Installation directory (default: $HOME/.local/bin)
  -h, --help        Show this help message

Environment variables:
  DEV_BRIDGE_VERSION       Same as --version
  DEV_BRIDGE_INSTALL_DIR   Same as --dir
  DEV_BRIDGE_REPO          GitHub repository (default: zkz098/dev-bridge)
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version)
      [ "$#" -ge 2 ] || { echo "error: --version requires an argument" >&2; exit 1; }
      VERSION="$2"
      shift 2
      ;;
    --dir)
      [ "$#" -ge 2 ] || { echo "error: --dir requires an argument" >&2; exit 1; }
      INSTALL_DIR="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option '$1'" >&2
      usage >&2
      exit 1
      ;;
  esac
done

OS="$(uname -s)"
ARCH="$(uname -m)"

if [ "$OS" != "Linux" ]; then
  echo "error: unsupported OS '$OS' (this installer supports Linux only)" >&2
  exit 1
fi

case "$ARCH" in
  x86_64|amd64)
    TARGET="linux-x86_64"
    ;;
  *)
    echo "error: unsupported architecture '$ARCH' (only x86_64/amd64 prebuilt binaries are published)" >&2
    exit 1
    ;;
esac

have_cmd() {
  command -v "$1" >/dev/null 2>&1
}

if have_cmd curl; then
  HTTP_TOOL="curl"
elif have_cmd wget; then
  HTTP_TOOL="wget"
else
  echo "error: either 'curl' or 'wget' is required" >&2
  exit 1
fi

have_cmd tar || { echo "error: 'tar' is required" >&2; exit 1; }

download_file() {
  url="$1"
  dest="$2"
  if [ "$HTTP_TOOL" = "curl" ]; then
    curl -fsSL "$url" -o "$dest"
  else
    wget -qO "$dest" "$url"
  fi
}

resolve_latest_tag() {
  latest_url="https://github.com/${REPO}/releases/latest"
  if [ "$HTTP_TOOL" = "curl" ]; then
    effective="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$latest_url")"
  else
    effective="$(wget --max-redirect=10 --spider -S "$latest_url" 2>&1 | awk '/Location:/{loc=$2} END{print loc}' | tr -d '\r')"
  fi
  tag="${effective##*/tag/}"
  if [ -z "$tag" ] || [ "$tag" = "$effective" ]; then
    echo "error: failed to resolve latest release tag from $latest_url" >&2
    exit 1
  fi
  printf '%s' "$tag"
}

if [ "$VERSION" = "latest" ]; then
  VERSION="$(resolve_latest_tag)"
fi

case "$VERSION" in
  v*) ;;
  *) VERSION="v${VERSION}" ;;
esac

VER_NO_V="${VERSION#v}"
ARCHIVE="dev-bridge-${VER_NO_V}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

echo "Downloading dev-bridge ${VERSION} (${TARGET})..."
download_file "${BASE_URL}/${ARCHIVE}" "${TMP_DIR}/${ARCHIVE}"

if have_cmd sigilup; then
  echo "Verifying post-quantum signature with sigilup..."
  download_file "${BASE_URL}/${ARCHIVE}.hsig" "${TMP_DIR}/${ARCHIVE}.hsig"
  download_file "${BASE_URL}/sigilup-pins.json" "${TMP_DIR}/sigilup-pins.json"
  sigilup verify --pins "${TMP_DIR}/sigilup-pins.json" "${TMP_DIR}/${ARCHIVE}"
else
  echo "Note: 'sigilup' CLI not found in PATH; skipping detached .hsig verification."
fi

tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "${TMP_DIR}"
if [ ! -f "${TMP_DIR}/dev-bridge" ]; then
  echo "error: archive did not contain 'dev-bridge' binary" >&2
  exit 1
fi

mkdir -p "$INSTALL_DIR"
mv "${TMP_DIR}/dev-bridge" "${INSTALL_DIR}/dev-bridge.tmp"
chmod 0755 "${INSTALL_DIR}/dev-bridge.tmp"
mv "${INSTALL_DIR}/dev-bridge.tmp" "${INSTALL_DIR}/dev-bridge"

echo "Installed: $("${INSTALL_DIR}/dev-bridge" --version) -> ${INSTALL_DIR}/dev-bridge"

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo ""
    echo "Add ${INSTALL_DIR} to your PATH:"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac

echo ""
echo "Quick start:"
echo "  dev-bridge init"
echo "  dev-bridge --config dev-bridge.toml"
