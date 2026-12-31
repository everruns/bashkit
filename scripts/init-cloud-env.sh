#!/usr/bin/env bash
# Fast initialization for disposable Linux cloud agent sandboxes.
# Installs pinned, SHA-256-verified pre-built binaries instead of compiling from source.
#
# Usage:
#   ./scripts/init-cloud-env.sh   # install just and gh (Linux)
#
# On macOS/Windows, install tools via your platform package manager (see CONTRIBUTING.md).

set -euo pipefail

GREEN='\033[0;32m'
YELLOW='\033[1;33m'
RED='\033[0;31m'
NC='\033[0m'

info() { echo -e "${GREEN}[INFO]${NC} $1"; }
warn() { echo -e "${YELLOW}[WARN]${NC} $1"; }
error() { echo -e "${RED}[ERROR]${NC} $1" >&2; exit 1; }

usage() {
    cat <<'EOF'
Usage: ./scripts/init-cloud-env.sh [OPTIONS]

Bootstrap a Linux cloud sandbox with pinned pre-built binaries for `just` and `gh`.

Options:
  -h, --help   Show this help message

On macOS or Windows, install `just` and `gh` via your package manager
(for example: `brew install just gh` or `cargo install just`).
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        *)
            error "Unknown option: $1 (run with --help for usage)"
            ;;
    esac
done

# Decision: pin tool versions + verify SHA-256 in-repo to avoid remote script execution
# and unverified binary extraction during bootstrap.
sha256_file() {
    local file="$1"
    if command -v sha256sum &> /dev/null; then
        sha256sum "$file" | awk '{print $1}'
    elif command -v shasum &> /dev/null; then
        shasum -a 256 "$file" | awk '{print $1}'
    else
        error "No SHA-256 tool found (need sha256sum or shasum)"
    fi
}

verify_sha256() {
    local file="$1"
    local expected="$2"
    local actual
    actual=$(sha256_file "$file")
    if [[ "$actual" != "$expected" ]]; then
        error "Checksum mismatch for $(basename "$file"): expected $expected got $actual"
    fi
}

INSTALL_DIR="${HOME}/.cargo/bin"
mkdir -p "$INSTALL_DIR"
if [[ ":$PATH:" != *":$INSTALL_DIR:"* ]]; then
    export PATH="$INSTALL_DIR:$PATH"
fi

OS_NAME=$(uname -s)

require_linux_for_download() {
    local tool="$1"
    local hint="$2"
    if [[ "$OS_NAME" != "Linux" ]]; then
        warn "Pre-built binary download for $tool only supports Linux (detected: $OS_NAME)."
        warn "Install $tool manually instead, e.g.: $hint"
        return 1
    fi
    return 0
}

install_just() {
    if command -v just &> /dev/null; then
        info "just already installed: $(just --version)"
        return 0
    fi

    require_linux_for_download "just" "brew install just  # or: cargo install just" || return 1

    info "Installing just (pre-built binary)..."

    ARCH=$(uname -m)
    case "$ARCH" in
        x86_64)  JUST_ARCH="x86_64"; JUST_SHA256="27e011cd6328fadd632e59233d2cf5f18460b8a8c4269acd324c1a8669f34db0" ;;
        aarch64) JUST_ARCH="aarch64"; JUST_SHA256="3beb4967ce05883cf09ac12d6d128166eb4c6d0b03eff74b61018a6880655d7d" ;;
        *)       error "Unsupported Linux architecture for just: $ARCH" ;;
    esac

    JUST_VERSION="1.50.0"
    JUST_TARBALL="just-${JUST_VERSION}-${JUST_ARCH}-unknown-linux-musl.tar.gz"
    JUST_URL="https://github.com/casey/just/releases/download/${JUST_VERSION}/${JUST_TARBALL}"

    TEMP_DIR=$(mktemp -d)
    trap 'rm -rf "${TEMP_DIR:-}"' EXIT

    # -L required: GitHub releases redirect to S3; without it curl writes an empty body.
    curl --proto '=https' --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --retry 2 --retry-delay 2 "$JUST_URL" -o "$TEMP_DIR/$JUST_TARBALL"
    verify_sha256 "$TEMP_DIR/$JUST_TARBALL" "$JUST_SHA256"
    tar -xzf "$TEMP_DIR/$JUST_TARBALL" -C "$TEMP_DIR"
    cp "$TEMP_DIR/just" "$INSTALL_DIR/just"
    chmod +x "$INSTALL_DIR/just"

    if command -v just &> /dev/null; then
        info "just installed: $(just --version)"
    else
        error "Failed to install just"
    fi
}

install_gh() {
    if command -v gh &> /dev/null; then
        info "gh already installed: $(gh --version | head -1)"
        return 0
    fi

    require_linux_for_download "gh" "brew install gh" || return 1

    info "Installing gh (GitHub CLI, pre-built binary)..."

    ARCH=$(uname -m)
    case "$ARCH" in
        x86_64)  GH_ARCH="amd64"; GH_SHA256="912fdb1ca29cb005fb746fc5d2b787a289078923a29d0f9ec19a0b00272ded00" ;;
        aarch64) GH_ARCH="arm64"; GH_SHA256="0f31e2a8549c64b5c1679f0b99ce5e0dac7c91da9e86f6246adb8805b0f0b4bb" ;;
        *)       error "Unsupported Linux architecture for gh: $ARCH" ;;
    esac

    # Pinned version — skip GitHub API call to avoid rate limits and hangs
    GH_VERSION="2.63.2"

    GH_TARBALL="gh_${GH_VERSION}_linux_${GH_ARCH}.tar.gz"
    GH_URL="https://github.com/cli/cli/releases/download/v${GH_VERSION}/${GH_TARBALL}"

    TEMP_DIR=$(mktemp -d)
    trap 'rm -rf "${TEMP_DIR:-}"' EXIT

    info "Downloading gh v${GH_VERSION}..."
    curl --proto '=https' --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 --retry 2 --retry-delay 2 "$GH_URL" -o "$TEMP_DIR/$GH_TARBALL"
    verify_sha256 "$TEMP_DIR/$GH_TARBALL" "$GH_SHA256"
    tar -xzf "$TEMP_DIR/$GH_TARBALL" -C "$TEMP_DIR"
    cp "$TEMP_DIR/gh_${GH_VERSION}_linux_${GH_ARCH}/bin/gh" "$INSTALL_DIR/gh"
    chmod +x "$INSTALL_DIR/gh"

    if command -v gh &> /dev/null; then
        info "gh installed: $(gh --version | head -1)"
    else
        error "Failed to install gh"
    fi
}

configure_gh_auth() {
    if ! command -v gh &> /dev/null; then
        warn "gh not installed, skipping GitHub auth check"
        return 0
    fi

    # Already authenticated (interactive login, GH_TOKEN, or sandbox credential helper)
    if gh auth status >/dev/null 2>&1; then
        info "gh already authenticated"
        return 0
    fi

    # Direct environment token (if present)
    if [[ -n "${GITHUB_TOKEN:-}" ]]; then
        if GH_TOKEN="$GITHUB_TOKEN" gh auth status >/dev/null 2>&1; then
            info "gh authenticated via GITHUB_TOKEN"
        else
            warn "GITHUB_TOKEN present but gh auth check failed"
        fi
        return 0
    fi

    warn "gh not authenticated. Run 'gh auth login' or set GH_TOKEN / GITHUB_TOKEN."
}

configure_gh_repo() {
    if ! command -v gh &> /dev/null; then
        return 0
    fi

    # Set default repo for gh CLI (needed when git remote uses a local sandbox proxy)
    local remote_url repo

    remote_url=$(git remote get-url origin 2>/dev/null || echo "")
    if [[ -z "$remote_url" ]]; then
        warn "No git remote found, skipping gh repo configuration"
        return 0
    fi

    # Extract owner/repo from URL patterns:
    # - https://github.com/owner/repo.git
    # - git@github.com:owner/repo.git
    # - http://proxy@127.0.0.1:PORT/git/owner/repo
    if [[ "$remote_url" =~ github\.com[:/]([^/]+/[^/]+) ]]; then
        repo="${BASH_REMATCH[1]}"
    elif [[ "$remote_url" =~ /git/([^/]+/[^/]+) ]]; then
        repo="${BASH_REMATCH[1]}"
    else
        warn "Could not extract repo from remote URL: $remote_url"
        return 0
    fi

    repo="${repo%/}"
    repo="${repo%.git}"

    # Add github remote if origin uses a local proxy
    if [[ ! "$remote_url" =~ github\.com ]]; then
        local github_url="https://github.com/${repo}.git"
        if ! git remote get-url github &>/dev/null; then
            info "Adding 'github' remote: $github_url"
            git remote add github "$github_url"
        fi
        if ! git rev-parse --verify github/main &>/dev/null; then
            info "Fetching main branch from github remote..."
            git fetch github main 2>/dev/null || warn "Failed to fetch github/main"
        fi
    fi

    gh repo set-default "$repo" 2>/dev/null && info "gh default repo set: $repo" || warn "Failed to set default repo"
}

main() {
    echo "========================================"
    echo "  Cloud Environment Initialization"
    echo "========================================"
    echo ""

    # Install tools in parallel
    install_just & PID_JUST=$!
    install_gh & PID_GH=$!

    INSTALL_FAILED=0
    wait $PID_JUST || INSTALL_FAILED=1
    wait $PID_GH   || INSTALL_FAILED=1

    if [[ "$INSTALL_FAILED" -eq 1 ]]; then
        error "One or more tool installs failed"
    fi

    configure_gh_repo
    configure_gh_auth

    echo ""
    info "Cloud environment ready"
    echo ""
    echo "Installed tools:"
    echo "  - just $(just --version 2>/dev/null || echo '(not in PATH)')"
    echo "  - gh $(gh --version 2>/dev/null | head -1 || echo '(not in PATH)')"
    echo ""
    echo "Next steps:"
    echo "  just --list    # See available commands"
    echo "  just build     # Build project"
    echo "  just test      # Run tests"
    echo "========================================"
}

main "$@"
