#!/usr/bin/env bash
set -euo pipefail

# User-local installer and uninstaller for Skarn on Linux (x86_64).
# Requires zero root privileges.

usage() {
  cat <<'EOF'
Usage: ./install.sh [--uninstall | --help]

Options:
  (no args)    Install Skarn into ~/.local for the current user.
  --uninstall  Remove all files installed by this script.
  -h, --help   Show this help message.
EOF
}

MODE="install"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --uninstall)
      MODE="uninstall"
      shift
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

: "${HOME:?HOME environment variable must be set}"

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="${HOME}/.local/skarn.app"
BIN_DIR="${HOME}/.local/bin"
BIN_TARGET="${APP_DIR}/bin/skarn"
BIN_LINK="${BIN_DIR}/skarn"
DATA_HOME="${XDG_DATA_HOME:-${HOME}/.local/share}"
DESKTOP_DIR="${DATA_HOME}/applications"
DESKTOP_TARGET="${DESKTOP_DIR}/skarn.desktop"
ICON_BASE="${DATA_HOME}/icons/hicolor"
ICON_DIR="${ICON_BASE}/256x256/apps"
ICON_TARGET="${ICON_DIR}/skarn.png"

refresh_desktop_caches() {
  if command -v update-desktop-database >/dev/null 2>&1 && [[ -d "${DESKTOP_DIR}" ]]; then
    update-desktop-database "${DESKTOP_DIR}" >/dev/null 2>&1 || true
  fi
  if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -d "${ICON_BASE}" ]]; then
    gtk-update-icon-cache -f -t "${ICON_BASE}" >/dev/null 2>&1 || true
  fi
}

escape_desktop_exec() {
  local val="$1"
  local special_re="[[:space:]\"'\`\$\\><~&|;*?#()]"
  val="${val//%/%%}"
  if [[ "$val" =~ $special_re ]]; then
    val="${val//\\/\\\\}"
    val="${val//\"/\\\"}"
    val="${val//\`/\\\`}"
    val="${val//\$/\\\$}"
    printf '"%s"' "$val"
  else
    printf '%s' "$val"
  fi
}

write_desktop_entry() {
  local src="$1"
  local dst="$2"
  local exec_path="$3"
  local escaped_exec
  escaped_exec="$(escape_desktop_exec "${exec_path}")"

  local line
  local wrote_exec=0
  {
    while IFS= read -r line || [[ -n "$line" ]]; do
      case "$line" in
        Exec=*)
          printf 'Exec=%s %%F\n' "${escaped_exec}"
          wrote_exec=1
          ;;
        *)
          printf '%s\n' "$line"
          ;;
      esac
    done < "${src}"
    if [[ "${wrote_exec}" -eq 0 ]]; then
      printf 'Exec=%s %%F\n' "${escaped_exec}"
    fi
  } > "${dst}"
  chmod 0644 -- "${dst}"
}

uninstall_skarn() {
  rm -f -- "${BIN_LINK}" "${DESKTOP_TARGET}" "${ICON_TARGET}"
  rm -rf -- "${APP_DIR}"
  refresh_desktop_caches
  printf 'Uninstalled Skarn from %s\n' "${HOME}/.local"
}

install_skarn() {
  local src_bin="${SCRIPT_DIR}/bin/skarn"
  local src_desktop="${SCRIPT_DIR}/share/applications/skarn.desktop"
  local src_icon="${SCRIPT_DIR}/share/icons/hicolor/256x256/apps/skarn.png"

  local req
  for req in "${src_bin}" "${src_desktop}" "${src_icon}"; do
    if [[ ! -f "${req}" ]]; then
      printf 'Error: missing package file: %s\n' "${req}" >&2
      exit 1
    fi
  done

  install -Dm755 -- "${src_bin}" "${BIN_TARGET}"
  mkdir -p -- "${BIN_DIR}"
  ln -sf -- "${BIN_TARGET}" "${BIN_LINK}"

  if [[ -f "${SCRIPT_DIR}/LICENSE" ]]; then
    install -Dm644 -- "${SCRIPT_DIR}/LICENSE" "${APP_DIR}/LICENSE"
  fi
  if [[ -f "${SCRIPT_DIR}/README-LINUX.txt" ]]; then
    install -Dm644 -- "${SCRIPT_DIR}/README-LINUX.txt" "${APP_DIR}/README-LINUX.txt"
  fi

  install -Dm644 -- "${src_icon}" "${ICON_TARGET}"
  mkdir -p -- "${DESKTOP_DIR}"
  write_desktop_entry "${src_desktop}" "${DESKTOP_TARGET}" "${BIN_LINK}"

  refresh_desktop_caches

  printf 'Installed Skarn to %s (linked at %s)\n' "${APP_DIR}" "${BIN_LINK}"
  case ":${PATH:-}:" in
    *":${BIN_DIR}:"*) ;;
    *)
      # shellcheck disable=SC2016
      printf 'Note: %s is not in PATH; add export PATH="%s:$PATH" to your shell profile to launch skarn from a terminal.\n' "${BIN_DIR}" "${BIN_DIR}"
      ;;
  esac
}

if [[ "${MODE}" == "uninstall" ]]; then
  uninstall_skarn
else
  install_skarn
fi
