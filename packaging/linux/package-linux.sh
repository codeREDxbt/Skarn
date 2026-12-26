#!/usr/bin/env bash
set -euo pipefail

# Build and smoke-verify Linux x86_64 release artifacts (.tar.gz and .deb) for Skarn.

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/../.." && pwd)"

VERSION=""
BINARY=""
OUT_DIR="${REPO_ROOT}/dist/linux"

usage() {
  cat <<'EOF'
Usage: packaging/linux/package-linux.sh --version <X.Y.Z> --binary <path> [--out-dir <dir>]

Options:
  --version <X.Y.Z>  Release version matching Cargo.toml (numeric triple).
  --binary <path>    Path to the compiled skarn-gpui Linux x86_64 binary.
  --out-dir <dir>    Output directory (default: <repo>/dist/linux).
  -h, --help         Show this help message.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      if [[ $# -lt 2 ]]; then
        printf 'Error: --version requires a value.\n' >&2
        exit 2
      fi
      VERSION="$2"
      shift 2
      ;;
    --binary)
      if [[ $# -lt 2 ]]; then
        printf 'Error: --binary requires a value.\n' >&2
        exit 2
      fi
      BINARY="$2"
      shift 2
      ;;
    --out-dir)
      if [[ $# -lt 2 ]]; then
        printf 'Error: --out-dir requires a value.\n' >&2
        exit 2
      fi
      OUT_DIR="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      printf 'Error: unknown argument: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -z "${VERSION}" || -z "${BINARY}" ]]; then
  printf 'Error: --version and --binary are required.\n' >&2
  usage >&2
  exit 2
fi

if [[ ! "${VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  printf 'Error: --version must be a numeric X.Y.Z triple (got: %s).\n' "${VERSION}" >&2
  exit 2
fi

if [[ ! -f "${BINARY}" ]]; then
  printf 'Error: binary not found: %s\n' "${BINARY}" >&2
  exit 1
fi

DESKTOP_SRC="${SCRIPT_DIR}/skarn.desktop"
INSTALL_SRC="${SCRIPT_DIR}/install.sh"
ICON_SRC="${REPO_ROOT}/apps/skarn-gpui/assets/icons/icon.png"
LICENSE_SRC="${REPO_ROOT}/LICENSE"

for src in "${DESKTOP_SRC}" "${INSTALL_SRC}" "${ICON_SRC}" "${LICENSE_SRC}"; do
  if [[ ! -f "${src}" ]]; then
    printf 'Error: required packaging input missing: %s\n' "${src}" >&2
    exit 1
  fi
done

if ! command -v dpkg-deb >/dev/null 2>&1; then
  printf 'Error: dpkg-deb is required to build the .deb package.\n' >&2
  exit 1
fi

STAGE_DIR=""
SANDBOX_HOME=""
SANDBOX_UNPACK=""

cleanup() {
  if [[ -n "${STAGE_DIR}" ]]; then
    rm -rf -- "${STAGE_DIR}"
  fi
  if [[ -n "${SANDBOX_HOME}" ]]; then
    rm -rf -- "${SANDBOX_HOME}"
  fi
  if [[ -n "${SANDBOX_UNPACK}" ]]; then
    rm -rf -- "${SANDBOX_UNPACK}"
  fi
}
trap cleanup EXIT

STAGE_DIR="$(mktemp -d)"
mkdir -p -- "${OUT_DIR}"
OUT_DIR="$(cd -- "${OUT_DIR}" && pwd)"

TAR_NAME="skarn-${VERSION}-x86_64-linux"
TAR_STAGE="${STAGE_DIR}/${TAR_NAME}"
TAR_PATH="${OUT_DIR}/${TAR_NAME}.tar.gz"
DEB_ROOT="${STAGE_DIR}/deb-root"
DEB_PATH="${OUT_DIR}/skarn_${VERSION}_amd64.deb"

# --- Stage .tar.gz payload -----------------------------------------------

install -Dm755 -- "${BINARY}" "${TAR_STAGE}/bin/skarn"
install -Dm644 -- "${DESKTOP_SRC}" "${TAR_STAGE}/share/applications/skarn.desktop"
install -Dm644 -- "${ICON_SRC}" "${TAR_STAGE}/share/icons/hicolor/256x256/apps/skarn.png"
install -Dm755 -- "${INSTALL_SRC}" "${TAR_STAGE}/install.sh"
install -Dm644 -- "${LICENSE_SRC}" "${TAR_STAGE}/LICENSE"

cat > "${TAR_STAGE}/README-LINUX.txt" <<EOF
Skarn ${VERSION} for Linux (x86_64)

Install (user-local, no root required):
  ./install.sh

Uninstall:
  ./install.sh --uninstall

Runtime requirements:
  Wayland or X11 display server, Vulkan driver (libvulkan1), glibc 2.35+.
  Verify downloads against SHA256SUMS.txt using: sha256sum -c SHA256SUMS.txt
EOF
chmod 0644 -- "${TAR_STAGE}/README-LINUX.txt"

rm -f -- "${TAR_PATH}"
tar --owner=0 --group=0 --numeric-owner --sort=name -czf "${TAR_PATH}" -C "${STAGE_DIR}" "${TAR_NAME}"

# --- Stage .deb payload --------------------------------------------------

install -Dm755 -- "${BINARY}" "${DEB_ROOT}/usr/bin/skarn"
install -Dm644 -- "${DESKTOP_SRC}" "${DEB_ROOT}/usr/share/applications/skarn.desktop"
install -Dm644 -- "${ICON_SRC}" "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps/skarn.png"
install -Dm644 -- "${LICENSE_SRC}" "${DEB_ROOT}/usr/share/doc/skarn/copyright"

INSTALLED_SIZE="$(du -sk "${DEB_ROOT}/usr" | awk '{print $1}')"
mkdir -p -- "${DEB_ROOT}/DEBIAN"

cat > "${DEB_ROOT}/DEBIAN/control" <<EOF
Package: skarn
Version: ${VERSION}
Architecture: amd64
Section: devel
Priority: optional
Maintainer: codeREDxbt <228718820+codeREDxbt@users.noreply.github.com>
Homepage: https://github.com/codeREDxbt/Skarn
Installed-Size: ${INSTALLED_SIZE}
Depends: libc6 (>= 2.35), libgcc-s1, libdbus-1-3, libfontconfig1, libfreetype6, libwayland-client0, libxcb1, libxcb-render0, libxcb-shape0, libxcb-xfixes0, libxkbcommon0, libxkbcommon-x11-0, libvulkan1
Recommends: xdg-utils, libsecret-1-0
Description: Native pure-Rust coding-agent workstation
 Skarn is a pure-Rust, native GPUI desktop coding-agent workstation with
 dual Agents and Editor windows, a deterministic decision kernel,
 content-addressed turn checkpoints, and built-in Git and PTY terminal
 workflows.
EOF
chmod 0644 -- "${DEB_ROOT}/DEBIAN/control"

cat > "${DEB_ROOT}/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e

if command -v update-desktop-database >/dev/null 2>&1 && [ -d /usr/share/applications ]; then
    update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -d /usr/share/icons/hicolor ]; then
    gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true
fi
EOF
chmod 0755 -- "${DEB_ROOT}/DEBIAN/postinst"

cat > "${DEB_ROOT}/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e

if command -v update-desktop-database >/dev/null 2>&1 && [ -d /usr/share/applications ]; then
    update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -d /usr/share/icons/hicolor ]; then
    gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true
fi
EOF
chmod 0755 -- "${DEB_ROOT}/DEBIAN/postrm"

rm -f -- "${DEB_PATH}"
dpkg-deb --root-owner-group --build "${DEB_ROOT}" "${DEB_PATH}"

# --- Smoke verification --------------------------------------------------

printf '==> Validating install.sh syntax\n'
bash -n "${INSTALL_SRC}"
bash -n "${TAR_STAGE}/install.sh"

printf '==> Verifying tarball contents: %s\n' "${TAR_PATH}"
TAR_LIST="$(tar -tzf "${TAR_PATH}")"
for expected in \
  "${TAR_NAME}/bin/skarn" \
  "${TAR_NAME}/share/applications/skarn.desktop" \
  "${TAR_NAME}/share/icons/hicolor/256x256/apps/skarn.png" \
  "${TAR_NAME}/install.sh" \
  "${TAR_NAME}/LICENSE" \
  "${TAR_NAME}/README-LINUX.txt"; do
  if ! printf '%s\n' "${TAR_LIST}" | grep -Fxq "${expected}"; then
    printf 'Error: tarball is missing expected entry: %s\n' "${expected}" >&2
    exit 1
  fi
done

printf '==> Verifying .deb metadata and contents: %s\n' "${DEB_PATH}"
dpkg-deb --info "${DEB_PATH}"
DEB_LIST="$(dpkg-deb --contents "${DEB_PATH}")"
for expected in \
  "./usr/bin/skarn" \
  "./usr/share/applications/skarn.desktop" \
  "./usr/share/icons/hicolor/256x256/apps/skarn.png" \
  "./usr/share/doc/skarn/copyright"; do
  if ! printf '%s\n' "${DEB_LIST}" | awk '{print $NF}' | grep -Fxq "${expected}"; then
    printf 'Error: .deb is missing expected entry: %s\n' "${expected}" >&2
    exit 1
  fi
done

if command -v desktop-file-validate >/dev/null 2>&1; then
  printf '==> Validating desktop entry with desktop-file-validate\n'
  desktop-file-validate "${DESKTOP_SRC}"
fi

printf '==> Running isolated install.sh / --uninstall sandbox test\n'
SANDBOX_HOME="$(mktemp -d)"
SANDBOX_UNPACK="$(mktemp -d)"
tar -xzf "${TAR_PATH}" -C "${SANDBOX_UNPACK}"

HOME="${SANDBOX_HOME}" XDG_DATA_HOME="${SANDBOX_HOME}/.local/share" PATH="/usr/bin:/bin" \
  bash "${SANDBOX_UNPACK}/${TAR_NAME}/install.sh"

INSTALLED_BIN="${SANDBOX_HOME}/.local/skarn.app/bin/skarn"
INSTALLED_LINK="${SANDBOX_HOME}/.local/bin/skarn"
INSTALLED_DESKTOP="${SANDBOX_HOME}/.local/share/applications/skarn.desktop"
INSTALLED_ICON="${SANDBOX_HOME}/.local/share/icons/hicolor/256x256/apps/skarn.png"

test -x "${INSTALLED_BIN}"
test -L "${INSTALLED_LINK}"
test "$(readlink -f "${INSTALLED_LINK}")" = "$(readlink -f "${INSTALLED_BIN}")"
test -f "${INSTALLED_DESKTOP}"
test -f "${INSTALLED_ICON}"
grep -Fxq "Exec=${INSTALLED_LINK} %F" "${INSTALLED_DESKTOP}"

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "${INSTALLED_DESKTOP}"
fi

HOME="${SANDBOX_HOME}" XDG_DATA_HOME="${SANDBOX_HOME}/.local/share" PATH="/usr/bin:/bin" \
  bash "${SANDBOX_UNPACK}/${TAR_NAME}/install.sh" --uninstall

test ! -e "${INSTALLED_LINK}" && test ! -L "${INSTALLED_LINK}"
test ! -e "${SANDBOX_HOME}/.local/skarn.app"
test ! -e "${INSTALLED_DESKTOP}"
test ! -e "${INSTALLED_ICON}"

printf '==> Built and verified:\n  %s\n  %s\n' "${TAR_PATH}" "${DEB_PATH}"
