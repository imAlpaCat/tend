#!/bin/sh
# POSIX-compliant installer for tend (https://github.com/imAlpaCat/tend)
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/imAlpaCat/tend/main/scripts/install.sh | sh
# China / restricted network mirror usage:
#   curl -fsSL https://gh-proxy.org/https://raw.githubusercontent.com/imAlpaCat/tend/main/scripts/install.sh | TEND_GITHUB_MIRROR=https://gh-proxy.org/ sh
# Optional env vars:
#   TEND_VERSION=v0.1.0            Install a specific tag instead of latest
#   TEND_INSTALL_DIR=~/.local/bin  Override install directory
#   TEND_GITHUB_MIRROR=https://... Prefix mirror URL for github.com / raw.githubusercontent.com

set -eu

REPO="imAlpaCat/tend"
DEFAULT_VERSION="v0.1.1"
INSTALL_DIR="${TEND_INSTALL_DIR:-${HOME}/.local/bin}"
MIRROR="${TEND_GITHUB_MIRROR:-}"

say() {
    printf '%s\n' "$*"
}

err() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || err "required command not found: $1"
}

wrap_url() {
    url="$1"
    if [ -n "$MIRROR" ]; then
        case "$MIRROR" in
            */) printf '%s%s' "$MIRROR" "$url" ;;
            *)  printf '%s/%s' "$MIRROR" "$url" ;;
        esac
    else
        printf '%s' "$url"
    fi
}

curl_fetch() {
    curl -fsSL --retry 3 --retry-delay 2 --connect-timeout 15 --max-time 60 "$@"
}

detect_target() {
    os="$(uname -s)"
    [ "$os" = "Linux" ] || err "tend prebuilt binaries currently target Linux (detected: $os)"

    arch="$(uname -m)"
    case "$arch" in
        x86_64|amd64) arch="x86_64" ;;
        aarch64|arm64) arch="aarch64" ;;
        *) err "unsupported CPU architecture: $arch" ;;
    esac

    libc="gnu"
    if [ -f /etc/alpine-release ]; then
        libc="musl"
    elif command -v ldd >/dev/null 2>&1; then
        if ldd --version 2>&1 | grep -qi musl; then
            libc="musl"
        fi
    fi

    printf '%s-unknown-linux-%s' "$arch" "$libc"
}

fetch_latest_tag() {
    # 1. When direct access is available, query GitHub Releases API.
    if [ -z "$MIRROR" ]; then
        tag="$(curl -fsSL --connect-timeout 8 --max-time 15 \
            -H 'Accept: application/vnd.github+json' \
            "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null \
            | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
            | head -n 1 || true)"
        if [ -n "$tag" ]; then
            printf '%s' "$tag"
            return 0
        fi
    fi

    # 2. Mirror-friendly fallback: read package version from Cargo.toml on main.
    cargo_url="$(wrap_url "https://raw.githubusercontent.com/${REPO}/main/Cargo.toml")"
    ver="$(curl_fetch "$cargo_url" 2>/dev/null \
        | sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' \
        | head -n 1 || true)"
    if [ -n "$ver" ]; then
        printf 'v%s' "$ver"
        return 0
    fi

    # 3. Last-resort built-in fallback.
    printf '%s' "$DEFAULT_VERSION"
}

main() {
    need_cmd curl
    need_cmd tar
    need_cmd sha256sum

    target="$(detect_target)"
    tag="${TEND_VERSION:-$(fetch_latest_tag)}"
    case "$tag" in
        v*) ;;
        *) tag="v${tag}" ;;
    esac

    archive="tend-${tag}-${target}.tar.gz"
    base_url="https://github.com/${REPO}/releases/download/${tag}"
    archive_url="$(wrap_url "${base_url}/${archive}")"
    sums_url="$(wrap_url "${base_url}/SHA256SUMS.txt")"

    tmpdir="$(mktemp -d)"
    trap 'rm -rf "$tmpdir"' EXIT INT TERM

    say "Installing tend ${tag} (${target})..."
    if ! curl_fetch "$archive_url" -o "${tmpdir}/${archive}"; then
        err "failed to download ${archive_url}
hint: if github.com is unreachable from this network, retry with a mirror or proxy:
  TEND_GITHUB_MIRROR=https://gh-proxy.org/ sh install.sh"
    fi
    if ! curl_fetch "$sums_url" -o "${tmpdir}/SHA256SUMS.txt"; then
        err "failed to download ${sums_url}"
    fi

    expected="$(awk -v f="$archive" '$2 == f || $2 == "*" f { print $1; exit }' "${tmpdir}/SHA256SUMS.txt")"
    [ -n "$expected" ] || err "SHA256SUMS.txt does not contain ${archive}"
    actual="$(sha256sum "${tmpdir}/${archive}" | awk '{ print $1 }')"
    [ "$actual" = "$expected" ] || err "SHA-256 checksum mismatch (expected ${expected}, got ${actual})"

    tar -xzf "${tmpdir}/${archive}" -C "$tmpdir"
    bin_path="$(find "$tmpdir" -maxdepth 3 -type f -name tend | head -n 1)"
    [ -n "$bin_path" ] || err "extracted archive did not contain tend binary"

    mkdir -p "$INSTALL_DIR"
    chmod 0755 "$bin_path"
    mv "$bin_path" "${INSTALL_DIR}/tend"

    say "Installed tend ${tag} to ${INSTALL_DIR}/tend"
    case ":${PATH}:" in
        *":${INSTALL_DIR}:"*)
            say "Run 'tend' to start and attach, or 'tend doctor' to verify your environment."
            ;;
        *)
            say ""
            say "Add ${INSTALL_DIR} to your PATH:"
            say "  export PATH=\"${INSTALL_DIR}:\$PATH\""
            say "Then run 'tend' to start."
            ;;
    esac
}

main "$@"
