#!/bin/sh
# POSIX-compliant installer for tend (https://github.com/imAlpaCat/tend)
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/imAlpaCat/tend/main/scripts/install.sh | sh
# Optional env vars:
#   TEND_VERSION=v0.1.0   Install a specific tag instead of latest
#   TEND_INSTALL_DIR=...  Override install directory (default: ~/.local/bin)

set -eu

REPO="imAlpaCat/tend"
INSTALL_DIR="${TEND_INSTALL_DIR:-${HOME}/.local/bin}"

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
    url="https://api.github.com/repos/${REPO}/releases/latest"
    tag="$(curl -fsSL -H 'Accept: application/vnd.github+json' "$url" \
        | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
        | head -n 1)"
    [ -n "$tag" ] || err "failed to resolve latest release tag from ${url}"
    printf '%s' "$tag"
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

    tmpdir="$(mktemp -d)"
    trap 'rm -rf "$tmpdir"' EXIT INT TERM

    say "Installing tend ${tag} (${target})..."
    curl -fsSL "${base_url}/${archive}" -o "${tmpdir}/${archive}"
    curl -fsSL "${base_url}/SHA256SUMS.txt" -o "${tmpdir}/SHA256SUMS.txt"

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

    say "Installed tend to ${INSTALL_DIR}/tend"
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
