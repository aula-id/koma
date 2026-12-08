#!/bin/sh
# koma installer — https://koma.run
# Usage:
#   curl -fsSL https://koma.run/install.sh | sh
#   curl -fsSL https://koma.run/install.sh | sh -s -- --with-research
#   curl -fsSL https://koma.run/install.sh | sh -s -- --with-lsp
#   curl -fsSL https://koma.run/install.sh | sh -s -- --gui-window=opaque
#   curl -fsSL https://koma.run/install.sh | sh -s -- --headless
#
# --headless (or KOMA_HEADLESS=1) installs the Linux build without the desktop
# client: no GTK or WebKit, no sudo, no app-list entry. Use it on servers that
# you reach with `koma remote`. It has no effect on macOS.
#
# Environment overrides:
#   KOMA_RELEASE_BASE   override the base download URL
#   KOMA_INSTALL_DIR    override the install directory (default ~/.local/bin)
#   KOMA_SKIP_CHECKSUM  set to 1 to install without checking the download's SHA-256

set -e

# Base download URL (GitHub latest release). Override with KOMA_RELEASE_BASE=...
KOMA_RELEASE_BASE="${KOMA_RELEASE_BASE:-https://github.com/aula-id/koma/releases/latest/download}"

INSTALL_DIR="${KOMA_INSTALL_DIR:-$HOME/.local/bin}"
# A relative install dir would be written verbatim into the shell rc PATH line
# and break outside this cwd. Absolute values pass through unchanged.
case "$INSTALL_DIR" in
    /*) ;;
    [A-Za-z]:[\\/]*) ;;   # Windows drive path under Git Bash / MSYS: leave as is
    *)  INSTALL_DIR="$(pwd)/${INSTALL_DIR#./}" ;;
esac

WITH_RESEARCH=0
WITH_LSP=0
GUI_WINDOW=""
HEADLESS="${KOMA_HEADLESS:-0}"
for arg in "$@"; do
    case "$arg" in
        --with-research) WITH_RESEARCH=1 ;;
        --with-lsp) WITH_LSP=1 ;;
        --headless) HEADLESS=1 ;;
        --gui-window=transparent|--gui-window=opaque) GUI_WINDOW="${arg#--gui-window=}" ;;
        --gui-window=*)
            echo "ERROR: --gui-window takes transparent or opaque, not '${arg#--gui-window=}'." >&2
            exit 1
            ;;
    esac
done

# ---------------------------------------------------------------------------
# UI — progress on a TTY, quiet-safe in CI. ASCII fallback when not a terminal.
# ---------------------------------------------------------------------------
_KOMA_TTY=0
if [ -t 2 ]; then
    _KOMA_TTY=1
fi
if [ "$_KOMA_TTY" = 1 ] && [ -z "${NO_COLOR:-}" ]; then
    _c_bold=$(printf '\033[1m')
    _c_dim=$(printf '\033[2m')
    _c_green=$(printf '\033[32m')
    _c_reset=$(printf '\033[0m')
else
    _c_bold=
    _c_dim=
    _c_green=
    _c_reset=
fi
if [ "$_KOMA_TTY" = 1 ]; then
    _s_step="▸"
    _s_ok="✓"
else
    _s_step=">"
    _s_ok="+"
fi
_step() { printf '%s\n' "${_c_bold}${_s_step} $*${_c_reset}" >&2; }
_ok() { printf '%s\n' "  ${_c_green}${_s_ok}${_c_reset} $*" >&2; }
_info() { printf '%s\n' "  ${_c_dim}$*${_c_reset}" >&2; }
_koma_bytes() {
    _n=$1
    if [ "$_n" -ge 1073741824 ]; then
        printf '%s GB' $((_n / 1073741824))
    elif [ "$_n" -ge 1048576 ]; then
        printf '%s MB' $((_n / 1048576))
    elif [ "$_n" -ge 1024 ]; then
        printf '%s KB' $((_n / 1024))
    else
        printf '%s B' "$_n"
    fi
}
_koma_download() {
    _url=$1
    _dest=$2
    _label=$3
    _step "Downloading ${_label}"
    _info "$_url"
    _t0=$(date +%s 2>/dev/null || echo 0)
    if command -v curl >/dev/null 2>&1; then
        if [ "$_KOMA_TTY" = 1 ]; then
            curl -fL --progress-bar -o "$_dest" "$_url" || {
                echo "ERROR: download failed from $_url" >&2
                exit 1
            }
        else
            curl -fsSL -o "$_dest" "$_url" || {
                echo "ERROR: download failed from $_url" >&2
                exit 1
            }
        fi
    elif command -v wget >/dev/null 2>&1; then
        if [ "$_KOMA_TTY" = 1 ]; then
            if wget --help 2>&1 | grep -q -- '--show-progress'; then
                wget -q --show-progress -O "$_dest" "$_url" || {
                    echo "ERROR: download failed from $_url" >&2
                    exit 1
                }
            else
                wget -O "$_dest" "$_url" || {
                    echo "ERROR: download failed from $_url" >&2
                    exit 1
                }
            fi
        else
            wget -qO "$_dest" "$_url" || {
                echo "ERROR: download failed from $_url" >&2
                exit 1
            }
        fi
    else
        echo "ERROR: neither curl nor wget found; please install one and retry." >&2
        exit 1
    fi
    if [ ! -s "$_dest" ]; then
        echo "ERROR: download produced an empty file from $_url" >&2
        exit 1
    fi
    _n=$(wc -c < "$_dest" | tr -d ' ')
    _human=$(_koma_bytes "$_n")
    _t1=$(date +%s 2>/dev/null || echo 0)
    if [ "$_t0" -gt 0 ] 2>/dev/null && [ "$_t1" -ge "$_t0" ] 2>/dev/null; then
        _dt=$((_t1 - _t0))
        if [ "$_dt" -le 0 ]; then
            _dt=1
        fi
        _ok "${_human} in ${_dt}s"
    else
        _ok "$_human"
    fi
}

# ---------------------------------------------------------------------------
# Checksum — the release publishes SHA256SUMS next to the binaries.
# ---------------------------------------------------------------------------
# Quiet fetch for a small file. Returns non-zero instead of exiting, so the
# caller decides what a missing file means.
_koma_fetch_quiet() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL -o "$2" "$1" 2>/dev/null
    else
        wget -qO "$2" "$1" 2>/dev/null
    fi
}
# Whether a release file exists, without downloading it.
_koma_exists() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsIL -o /dev/null "$1" 2>/dev/null
    else
        wget -q --spider "$1" 2>/dev/null
    fi
}
_koma_sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    elif command -v openssl >/dev/null 2>&1; then
        openssl dgst -sha256 "$1" | awk '{print $NF}'
    else
        return 1
    fi
}
# _koma_verify <file> <asset name>. Stops the install unless the file's SHA-256
# is the one the release lists for that asset.
_koma_verify() {
    _file=$1
    _name=$2
    if [ "${KOMA_SKIP_CHECKSUM:-0}" = 1 ]; then
        _info "checksum check skipped (KOMA_SKIP_CHECKSUM=1)"
        return 0
    fi
    _step "Verifying ${_name}"
    _sums=$(mktemp)
    if ! _koma_fetch_quiet "${KOMA_RELEASE_BASE}/SHA256SUMS" "$_sums" || [ ! -s "$_sums" ]; then
        rm -f "$_sums"
        # Releases before SHA256SUMS existed have nothing to check against. Once
        # every supported release publishes it, this should stop the install too.
        echo "  WARNING: this release publishes no SHA256SUMS; installing unverified." >&2
        return 0
    fi
    # Lines are "<hex>  <name>" (sha256sum) or "<hex> *<name>" (binary mode).
    _want=$(awk -v n="$_name" '{ f = $2; sub(/^\*/, "", f); if (f == n) { print $1; exit } }' "$_sums")
    rm -f "$_sums"
    if [ -z "$_want" ]; then
        echo "ERROR: SHA256SUMS does not list ${_name}; refusing to install it." >&2
        exit 1
    fi
    if ! _got=$(_koma_sha256 "$_file") || [ -z "$_got" ]; then
        echo "ERROR: no sha256sum, shasum or openssl found, so the download cannot be checked." >&2
        echo "Install one of them, or set KOMA_SKIP_CHECKSUM=1 to install without the check." >&2
        exit 1
    fi
    _want=$(printf '%s' "$_want" | tr 'A-F' 'a-f')
    _got=$(printf '%s' "$_got" | tr 'A-F' 'a-f')
    if [ "$_got" != "$_want" ]; then
        echo "ERROR: checksum mismatch for ${_name}; nothing was installed." >&2
        echo "  expected $_want" >&2
        echo "  got      $_got" >&2
        echo "The download is corrupt or is not the file the release published. Try again;" >&2
        echo "if it keeps failing, report it at https://github.com/aula-id/koma/issues" >&2
        exit 1
    fi
    _ok "sha256 $_got"
}

# ---------------------------------------------------------------------------
# OS detection
# ---------------------------------------------------------------------------
_os=$(uname -s)
case "$_os" in
    Linux)  os="linux"  ;;
    Darwin) os="darwin" ;;
    MINGW*|MSYS*|CYGWIN*)
        echo "Windows releases use the WiX MSI installer." >&2
        echo "Run this command in PowerShell:" >&2
        echo "  irm https://koma.run/install.ps1 | iex" >&2
        echo "Or download and install: ${KOMA_RELEASE_BASE}/koma-x64.msi" >&2
        exit 1
        ;;
    *)
        echo "ERROR: unsupported operating system: $_os" >&2
        echo "This shell installer supports Linux and macOS. Windows uses install.ps1 or the MSI installer." >&2
        exit 1
        ;;
esac

# ---------------------------------------------------------------------------
# Architecture detection
# ---------------------------------------------------------------------------
_arch=$(uname -m)
case "$_arch" in
    x86_64|amd64)   arch="x86_64" ;;
    aarch64|arm64)  arch="arm64"  ;;
    *)
        echo "ERROR: unsupported architecture: $_arch" >&2
        echo "koma currently supports x86_64 and arm64." >&2
        exit 1
        ;;
esac
# A shell under Rosetta on Apple Silicon reports x86_64; the Mac is still arm64.
if [ "$os" = "darwin" ] && [ "$arch" = "x86_64" ] \
    && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = "1" ]; then
    arch="arm64"
fi

# ---------------------------------------------------------------------------
# Build asset URL
# ---------------------------------------------------------------------------
# Release artifacts (see .github/workflows/release.yml) are published per
# platform with these names; install them as "koma" at $INSTALL_DIR:
#   linux   x86_64 -> koma-linux-x64
#   linux   arm64  -> koma-linux-arm64
#   darwin  arm64  -> koma-darwin-arm64   (Apple Silicon)
# Intel Macs are not supported.
case "${os}/${arch}" in
    linux/x86_64)   asset="koma-linux-x64"       ;;
    linux/arm64)    asset="koma-linux-arm64"     ;;
    darwin/arm64)   asset="koma-darwin-arm64"    ;;
    darwin/x86_64)
        echo "ERROR: koma no longer supports Intel Macs; it needs Apple Silicon (arm64)." >&2
        exit 1
        ;;
    *)
        echo "ERROR: no prebuilt koma binary for ${os}/${arch}." >&2
        echo "Supported: linux x86_64, linux arm64, macOS arm64 (Apple Silicon)." >&2
        exit 1
        ;;
esac
if [ "$os" != "linux" ]; then
    HEADLESS=0
fi
if [ "$HEADLESS" = "1" ]; then
    if _koma_exists "${KOMA_RELEASE_BASE}/${asset}-headless"; then
        asset="${asset}-headless"
    else
        echo "WARNING: this release has no headless Linux build; installing the desktop build." >&2
        echo "  It needs WebKitGTK 4.1 and GTK 3 to start, even for 'koma server'." >&2
        HEADLESS=0
    fi
fi
url="${KOMA_RELEASE_BASE}/${asset}"

# Linux and macOS install as extensionless "koma".
bin_name="koma"

echo "" >&2
printf '%s\n' "${_c_bold}koma installer${_c_reset}" >&2
_info "platform  ${os}/${arch}"
_info "into      $INSTALL_DIR/$bin_name"
echo "" >&2

# ---------------------------------------------------------------------------
# Temp file + cleanup trap
# ---------------------------------------------------------------------------
tmp=$(mktemp)
cleanup() {
    rm -f "$tmp"
}
trap cleanup EXIT

# ---------------------------------------------------------------------------
# Download
# ---------------------------------------------------------------------------
_koma_download "$url" "$tmp" "$asset"
# Check before the file becomes executable or leaves the temp path.
_koma_verify "$tmp" "$asset"

chmod +x "$tmp"

# ---------------------------------------------------------------------------
# Install — fall back to sudo if the directory is not user-writable
#
# On Linux: install the real ELF as koma.bin and a shell launcher as koma.
# The launcher preflights shared-library availability (missing webkit/gtk,
# too-old glibc) before the dynamic linker crashes. macOS: single binary named koma.
# ---------------------------------------------------------------------------
_step "Installing"
mkdir -p "$INSTALL_DIR" 2>/dev/null || true

if [ "$os" = "linux" ]; then
    # Linux: two-file layout — koma (launcher) + koma.bin (real ELF).
    _install_linux_binary() {
        mv "$tmp" "$INSTALL_DIR/koma.bin"
        # --- embedded launcher — keep in sync with packaging/linux/koma-launcher.sh ---
        # Write to a temp file and rename over koma: an old single-binary koma may be
        # the running process (ETXTBSY on a direct write), and a rename never is.
        _launcher_tmp="$INSTALL_DIR/.koma.launcher.$$"
        cat > "$_launcher_tmp" << 'KOMA_LAUNCHER'
#!/bin/sh
# koma launcher — preflight shared libs before the dynamic linker crashes.
# Keep in sync with packaging/linux/koma-launcher.sh
set -e
resolve_dir() {
    _src="$0"
    while [ -L "$_src" ]; do
        _dir="$(cd -P "$(dirname -- "$_src")" && pwd)"
        _src="$(readlink -- "$_src")"
        case "$_src" in
            /*) ;;
            *)  _src="$_dir/$_src" ;;
        esac
    done
    cd -P "$(dirname -- "$_src")" && pwd
}
DIR="$(resolve_dir)"
BIN="$DIR/koma.bin"
if [ ! -f "$BIN" ]; then
    echo "koma: $BIN not found." >&2
    echo "The koma launcher expects the real binary alongside itself as koma.bin." >&2
    exit 1
fi
if [ ! -x "$BIN" ]; then
    echo "koma: $BIN is not executable." >&2
    echo "Run: chmod +x $BIN" >&2
    exit 1
fi
ldd_out=""
ldd_ok=0
if command -v ldd >/dev/null 2>&1; then
    ldd_out="$(ldd "$BIN" 2>&1)" && ldd_ok=1 || ldd_ok=0
fi
if [ "$ldd_ok" = "1" ] && echo "$ldd_out" | grep -q "not a dynamic executable"; then
    exec "$BIN" "$@"
fi
if [ "$ldd_ok" = "1" ] && ! echo "$ldd_out" | grep -q "not found"; then
    exec "$BIN" "$@"
fi
glibc_needed=""
missing_libs=""
if [ "$ldd_out" != "" ]; then
    glibc_needed=$(echo "$ldd_out" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -uV | tr '\n' ' ')
    missing_libs=$(echo "$ldd_out" | grep "not found" | grep -v 'GLIBC_' | awk '{print $1}' | sort -u)
fi
if [ -n "$glibc_needed" ]; then
    echo "" >&2
    echo "koma: prebuilt binary requires a newer glibc than this system provides." >&2
    echo "" >&2
    if ldd --version >/dev/null 2>&1; then
        _glibcv="$(ldd --version 2>&1 | head -1)"
        echo "  Host:    $_glibcv" >&2
    fi
    echo "  Need:    glibc $glibc_needed" >&2
    echo "" >&2
    echo "You have two options:" >&2
    echo "" >&2
    echo "  1. Build from source on this machine (links against your local glibc):" >&2
    echo "     git clone https://github.com/aula-id/koma.git && cd koma" >&2
    echo "     ./build.sh" >&2
    echo "" >&2
    echo "  2. Use Ubuntu 22.04 LTS or newer (ships glibc 2.35+)." >&2
    echo "" >&2
    if [ -n "$missing_libs" ]; then
        echo "Additional missing libraries:" >&2
        echo "$missing_libs" | sed 's/^/  /' >&2
        echo "" >&2
    fi
    exit 127
fi
if [ -n "$missing_libs" ]; then
    has_webkit=0
    has_gtk=0
    echo "$missing_libs" | grep -q 'libwebkit2gtk' && has_webkit=1
    echo "$missing_libs" | grep -q 'libgtk-3' && has_gtk=1
    if [ "$has_webkit" = "1" ] || [ "$has_gtk" = "1" ]; then
        echo "" >&2
        echo "koma: missing system libraries required for the GUI." >&2
        echo "" >&2
        echo "Install them with your package manager:" >&2
        echo "" >&2
        if command -v apt-get >/dev/null 2>&1; then
            echo "  sudo apt-get install -y libwebkit2gtk-4.1-0 libxtst6" >&2
        elif command -v dnf >/dev/null 2>&1; then
            echo "  sudo dnf install webkit2gtk4.1 gtk3" >&2
        elif command -v pacman >/dev/null 2>&1; then
            echo "  sudo pacman -S webkit2gtk-4.1 gtk3" >&2
        elif command -v zypper >/dev/null 2>&1; then
            echo "  sudo zypper install libwebkit2gtk-4_1-0 libgtk-3-0" >&2
        else
            echo "  # Debian/Ubuntu:" >&2
            echo "  sudo apt-get install -y libwebkit2gtk-4.1-0 libxtst6" >&2
            echo "  # Fedora:" >&2
            echo "  sudo dnf install webkit2gtk4.1 gtk3" >&2
            echo "  # Arch:" >&2
            echo "  sudo pacman -S webkit2gtk-4.1 gtk3" >&2
        fi
        echo "" >&2
        echo "(Package names may vary by distro/version.)" >&2
        echo "" >&2
    else
        echo "" >&2
        echo "koma: missing shared libraries:" >&2
        echo "$ldd_out" | grep "not found" | sed 's/^/  /' >&2
        echo "" >&2
        echo "Install the missing libraries via your package manager." >&2
        echo "" >&2
    fi
    exit 127
fi
exec "$BIN" "$@"
KOMA_LAUNCHER
        chmod +x "$_launcher_tmp"
        mv -f "$_launcher_tmp" "$INSTALL_DIR/koma"
    }

    if [ -w "$INSTALL_DIR" ]; then
        _install_linux_binary
    else
        if [ "$(id -u)" = "0" ]; then
            _install_linux_binary
        else
            echo "  $INSTALL_DIR is not writable; using sudo for install step." >&2
            _tmp_launcher=$(mktemp)
            cat > "$_tmp_launcher" << 'KOMA_LAUNCHER'
#!/bin/sh
# koma launcher — preflight shared libs before the dynamic linker crashes.
# Keep in sync with packaging/linux/koma-launcher.sh
set -e
resolve_dir() {
    _src="$0"
    while [ -L "$_src" ]; do
        _dir="$(cd -P "$(dirname -- "$_src")" && pwd)"
        _src="$(readlink -- "$_src")"
        case "$_src" in
            /*) ;;
            *)  _src="$_dir/$_src" ;;
        esac
    done
    cd -P "$(dirname -- "$_src")" && pwd
}
DIR="$(resolve_dir)"
BIN="$DIR/koma.bin"
if [ ! -f "$BIN" ]; then
    echo "koma: $BIN not found." >&2
    echo "The koma launcher expects the real binary alongside itself as koma.bin." >&2
    exit 1
fi
if [ ! -x "$BIN" ]; then
    echo "koma: $BIN is not executable." >&2
    echo "Run: chmod +x $BIN" >&2
    exit 1
fi
ldd_out=""
ldd_ok=0
if command -v ldd >/dev/null 2>&1; then
    ldd_out="$(ldd "$BIN" 2>&1)" && ldd_ok=1 || ldd_ok=0
fi
if [ "$ldd_ok" = "1" ] && echo "$ldd_out" | grep -q "not a dynamic executable"; then
    exec "$BIN" "$@"
fi
if [ "$ldd_ok" = "1" ] && ! echo "$ldd_out" | grep -q "not found"; then
    exec "$BIN" "$@"
fi
glibc_needed=""
missing_libs=""
if [ "$ldd_out" != "" ]; then
    glibc_needed=$(echo "$ldd_out" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -uV | tr '\n' ' ')
    missing_libs=$(echo "$ldd_out" | grep "not found" | grep -v 'GLIBC_' | awk '{print $1}' | sort -u)
fi
if [ -n "$glibc_needed" ]; then
    echo "" >&2
    echo "koma: prebuilt binary requires a newer glibc than this system provides." >&2
    echo "" >&2
    if ldd --version >/dev/null 2>&1; then
        _glibcv="$(ldd --version 2>&1 | head -1)"
        echo "  Host:    $_glibcv" >&2
    fi
    echo "  Need:    glibc $glibc_needed" >&2
    echo "" >&2
    echo "You have two options:" >&2
    echo "" >&2
    echo "  1. Build from source on this machine (links against your local glibc):" >&2
    echo "     git clone https://github.com/aula-id/koma.git && cd koma" >&2
    echo "     ./build.sh" >&2
    echo "" >&2
    echo "  2. Use Ubuntu 22.04 LTS or newer (ships glibc 2.35+)." >&2
    echo "" >&2
    if [ -n "$missing_libs" ]; then
        echo "Additional missing libraries:" >&2
        echo "$missing_libs" | sed 's/^/  /' >&2
        echo "" >&2
    fi
    exit 127
fi
if [ -n "$missing_libs" ]; then
    has_webkit=0
    has_gtk=0
    echo "$missing_libs" | grep -q 'libwebkit2gtk' && has_webkit=1
    echo "$missing_libs" | grep -q 'libgtk-3' && has_gtk=1
    if [ "$has_webkit" = "1" ] || [ "$has_gtk" = "1" ]; then
        echo "" >&2
        echo "koma: missing system libraries required for the GUI." >&2
        echo "" >&2
        echo "Install them with your package manager:" >&2
        echo "" >&2
        if command -v apt-get >/dev/null 2>&1; then
            echo "  sudo apt-get install -y libwebkit2gtk-4.1-0 libxtst6" >&2
        elif command -v dnf >/dev/null 2>&1; then
            echo "  sudo dnf install webkit2gtk4.1 gtk3" >&2
        elif command -v pacman >/dev/null 2>&1; then
            echo "  sudo pacman -S webkit2gtk-4.1 gtk3" >&2
        elif command -v zypper >/dev/null 2>&1; then
            echo "  sudo zypper install libwebkit2gtk-4_1-0 libgtk-3-0" >&2
        else
            echo "  # Debian/Ubuntu:" >&2
            echo "  sudo apt-get install -y libwebkit2gtk-4.1-0 libxtst6" >&2
            echo "  # Fedora:" >&2
            echo "  sudo dnf install webkit2gtk4.1 gtk3" >&2
            echo "  # Arch:" >&2
            echo "  sudo pacman -S webkit2gtk-4.1 gtk3" >&2
        fi
        echo "" >&2
        echo "(Package names may vary by distro/version.)" >&2
        echo "" >&2
    else
        echo "" >&2
        echo "koma: missing shared libraries:" >&2
        echo "$ldd_out" | grep "not found" | sed 's/^/  /' >&2
        echo "" >&2
        echo "Install the missing libraries via your package manager." >&2
        echo "" >&2
    fi
    exit 127
fi
exec "$BIN" "$@"
KOMA_LAUNCHER
            sudo mv "$_tmp_launcher" "$INSTALL_DIR/koma"
            sudo chmod +x "$INSTALL_DIR/koma"
        fi
    fi
else
    # macOS: single binary, no launcher needed.
    if [ -w "$INSTALL_DIR" ]; then
        mv "$tmp" "$INSTALL_DIR/$bin_name"
    else
        if [ "$(id -u)" = "0" ]; then
            mv "$tmp" "$INSTALL_DIR/$bin_name"
        else
            echo "  $INSTALL_DIR is not writable; using sudo for install step." >&2
            sudo mv "$tmp" "$INSTALL_DIR/$bin_name"
            sudo chmod +x "$INSTALL_DIR/$bin_name"
        fi
    fi
fi

if [ "$os" = "linux" ]; then
    _ok "$INSTALL_DIR/koma.bin"
    _ok "$INSTALL_DIR/koma  (launcher)"
else
    _ok "$INSTALL_DIR/$bin_name"
fi

# ---------------------------------------------------------------------------
# macOS: clear the Gatekeeper quarantine flag on the downloaded binary so it
# runs without the "unidentified developer" prompt. Best-effort — ignore if
# xattr is unavailable or the attribute was never set.
# ---------------------------------------------------------------------------
if [ "$os" = "darwin" ] && command -v xattr > /dev/null 2>&1; then
    if [ -w "$INSTALL_DIR/$bin_name" ]; then
        xattr -d com.apple.quarantine "$INSTALL_DIR/$bin_name" 2>/dev/null || true
    else
        sudo xattr -d com.apple.quarantine "$INSTALL_DIR/$bin_name" 2>/dev/null || true
    fi
fi

# ---------------------------------------------------------------------------
# Linux: install GUI shared libraries before anything execs koma.
# The dynamic linker reports one missing .so at a time. On a clean server
# that is libwebkit2gtk-4.1.so.0, then libgtk-3.so.0, then libsoup-3.0.so.0.
# ldd lists all of them, and each missing soname is turned into a package:
#   apt     Debian 13 / Ubuntu 24.04 renamed libgtk-3-0 to libgtk-3-0t64, so a
#           hard-coded name makes apt abort the whole transaction. Ask apt
#           which name exists.
#   dnf     RPM provides every library as `soname()(64bit)`, so dnf resolves
#           the package itself and no names are needed.
#   pacman  No soname lookup without a synced file database, so map each
#           soname to its package. Never -Sy here: syncing without upgrading
#           is a partial upgrade, which Arch does not support.
# libXtst is dlopen'd (not NEEDED). Other package managers get a printed
# hint. A failed install does not abort.
# ---------------------------------------------------------------------------
_pkg_mgr=""
if command -v apt-get >/dev/null 2>&1; then
    _pkg_mgr="apt"
elif command -v dnf >/dev/null 2>&1; then
    _pkg_mgr="dnf"
elif command -v pacman >/dev/null 2>&1; then
    _pkg_mgr="pacman"
fi
_as_root() {
    if [ "$(id -u)" = "0" ]; then
        "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo "$@"
    else
        echo "koma: need root or sudo to install shared libraries." >&2
        return 1
    fi
}
_apt_cache_refreshed=0
_run_apt() {
    _as_root env DEBIAN_FRONTEND=noninteractive apt-get "$@"
}
_apt_known() {
    apt-cache show "$1" 2>/dev/null | grep -q '^Package:'
}
_apt_refresh_lists() {
    if [ "$_apt_cache_refreshed" = "1" ]; then
        return 0
    fi
    echo "  Refreshing package lists..." >&2
    _apt_cache_refreshed=1
    _run_apt update || return 1
}
# Print the first package name apt knows. Refresh the lists once if none match.
_apt_pick() {
    _pick_name=""
    for _pick_name in "$@"; do
        if _apt_known "$_pick_name"; then
            printf '%s\n' "$_pick_name"
            return 0
        fi
    done
    if _apt_refresh_lists; then
        for _pick_name in "$@"; do
            if _apt_known "$_pick_name"; then
                printf '%s\n' "$_pick_name"
                return 0
            fi
        done
    fi
    return 1
}
_pkg_add() {
    case " $_pkgs " in
        *" $1 "*) ;;
        *) _pkgs="${_pkgs:+$_pkgs }$1" ;;
    esac
}
_apt_add() {
    _added=$(_apt_pick "$@") || return 0
    _pkg_add "$_added"
}
_soname_apt() {
    case "$1" in
        libwebkit2gtk-4.1.so.*)
            _apt_add libwebkit2gtk-4.1-0 libwebkit2gtk-4.1-0t64 ;;
        libgtk-3.so.*|libgdk-3.so.*)
            _apt_add libgtk-3-0t64 libgtk-3-0 ;;
        libjavascriptcoregtk-4.1.so.*)
            _apt_add libjavascriptcoregtk-4.1-0 libjavascriptcoregtk-4.1-0t64 ;;
        libsoup-3.0.so.*)
            _apt_add libsoup-3.0-0 libsoup-3.0-0t64 ;;
        libwayland-client.so.*)
            _apt_add libwayland-client0 ;;
        libgdk_pixbuf-2.0.so.*)
            _apt_add libgdk-pixbuf-2.0-0 libgdk-pixbuf-2.0-0t64 ;;
        libcairo.so.*)
            _apt_add libcairo2 libcairo2t64 ;;
        libglib-2.0.so.*|libgobject-2.0.so.*|libgio-2.0.so.*)
            _apt_add libglib2.0-0t64 libglib2.0-0 ;;
        libdbus-1.so.*)
            _apt_add libdbus-1-3 libdbus-1-3t64 ;;
        libXtst.so.*)
            _apt_add libxtst6 libxtst6t64 ;;
        *)
            return 1 ;;
    esac
}
_soname_dnf() {
    case "$1" in
        *.so.*) _pkg_add "$1()(64bit)" ;;
        *) return 1 ;;
    esac
}
_soname_pacman() {
    case "$1" in
        libwebkit2gtk-4.1.so.*|libjavascriptcoregtk-4.1.so.*)
            _pkg_add webkit2gtk-4.1 ;;
        libgtk-3.so.*|libgdk-3.so.*)
            _pkg_add gtk3 ;;
        libsoup-3.0.so.*)
            _pkg_add libsoup3 ;;
        libwayland-client.so.*)
            _pkg_add wayland ;;
        libgdk_pixbuf-2.0.so.*)
            _pkg_add gdk-pixbuf2 ;;
        libcairo.so.*)
            _pkg_add cairo ;;
        libglib-2.0.so.*|libgobject-2.0.so.*|libgio-2.0.so.*)
            _pkg_add glib2 ;;
        libdbus-1.so.*)
            _pkg_add dbus ;;
        libXtst.so.*)
            _pkg_add libxtst ;;
        *)
            return 1 ;;
    esac
}
_soname_pkg() {
    case "$_pkg_mgr" in
        apt) _soname_apt "$1" ;;
        dnf) _soname_dnf "$1" ;;
        pacman) _soname_pacman "$1" ;;
        *) return 1 ;;
    esac
}
_pkg_install() {
    case "$_pkg_mgr" in
        apt) _run_apt install -y "$@" ;;
        dnf) _as_root dnf install -y "$@" ;;
        pacman) _as_root pacman -S --needed --noconfirm "$@" ;;
    esac
}
# The command a user can run by hand, with the packages already resolved.
_pkg_hint() {
    case "$_pkg_mgr" in
        apt) echo "  sudo apt-get update && sudo apt-get install -y $*" >&2 ;;
        dnf) echo "  sudo dnf install $(printf "'%s' " "$@")" >&2 ;;
        pacman) echo "  sudo pacman -Syu --needed $*" >&2 ;;
    esac
}
_install_linux_shared_libs() {
    _elf="$INSTALL_DIR/koma.bin"
    if [ ! -f "$_elf" ]; then
        _elf="$INSTALL_DIR/koma"
    fi
    if [ ! -f "$_elf" ]; then
        return 0
    fi
    _step "Libraries"
    _ldd_check=""
    if command -v ldd >/dev/null 2>&1; then
        _ldd_check="$(ldd "$_elf" 2>&1)" || true
    fi
    if echo "$_ldd_check" | grep -qE 'GLIBC_[0-9]'; then
        _glibc_needed="$(echo "$_ldd_check" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sed 's/GLIBC_//' | sort -uV | tr '\n' ' ')"
        echo ""
        echo "WARNING: this binary requires glibc $_glibc_needed" >&2
        echo "  If koma fails to start, build from source: ./build.sh" >&2
        return 0
    fi
    _missing=""
    if [ -n "$_ldd_check" ]; then
        _missing="$(echo "$_ldd_check" | grep 'not found' | awk '{print $1}' | sort -u || true)"
    fi
    _need_xtst=0
    if command -v ldconfig >/dev/null 2>&1; then
        if ! ldconfig -p 2>/dev/null | grep -q 'libXtst\.so\.6'; then
            _need_xtst=1
        fi
    fi
    if [ -z "$_missing" ] && [ "$_need_xtst" = "0" ]; then
        _ok "ok"
        return 0
    fi
    if [ -z "$_pkg_mgr" ]; then
        echo ""
        echo "WARNING: some shared libraries are missing — koma may not start." >&2
        if [ -n "$_missing" ]; then
            echo "$_missing" | sed 's/^/  /' >&2
        fi
        echo "  Install WebKitGTK 4.1, GTK 3 and libXtst with your package manager." >&2
        echo "  openSUSE: sudo zypper install libwebkit2gtk-4_1-0 libgtk-3-0 libXtst6" >&2
        return 0
    fi
    _pkgs=""
    if [ -z "$_ldd_check" ]; then
        # No ldd: install the GUI stack anyway so a clean server can load koma.
        _soname_pkg libwebkit2gtk-4.1.so.0 || true
        _soname_pkg libgtk-3.so.0 || true
        _soname_pkg libsoup-3.0.so.0 || true
        _need_xtst=1
    else
        _son=""
        for _son in $_missing; do
            _soname_pkg "$_son" || true
        done
    fi
    if [ "$_need_xtst" = "1" ]; then
        _soname_pkg libXtst.so.6 || true
    fi
    if [ -z "$_pkgs" ]; then
        echo ""
        echo "WARNING: shared libraries are missing and $_pkg_mgr has no matching packages." >&2
        if [ -n "$_missing" ]; then
            echo "$_missing" | sed 's/^/  /' >&2
        fi
        return 0
    fi
    echo ""
    _step "Installing libraries"
    _info "$_pkgs"
    # shellcheck disable=SC2086 # one word per package
    if _pkg_install $_pkgs; then
        _ok "$_pkgs"
        if command -v ldd >/dev/null 2>&1; then
            _ldd_after="$(ldd "$_elf" 2>&1)" || true
            _still="$(echo "$_ldd_after" | grep 'not found' | awk '{print $1}' | sort -u || true)"
            if [ -n "$_still" ]; then
                echo "WARNING: koma still needs:" >&2
                echo "$_still" | sed 's/^/  /' >&2
            fi
        fi
    else
        echo "WARNING: could not install shared libraries. koma will not start until they are installed." >&2
        echo "  On a server without a desktop, re-run with: sh -s -- --headless" >&2
        # shellcheck disable=SC2086
        _pkg_hint $_pkgs
    fi
}
if [ "$os" = "linux" ] && [ "$HEADLESS" != "1" ]; then
    _install_linux_shared_libs || true
fi

# ---------------------------------------------------------------------------
# Linux: choose the GUI window mode for every user of this machine.
# WebKitGTK 2.54 on a compositing desktop paints a transparent window only
# under the cursor (#242). Debian and Ubuntu keep the transparent window with
# rounded corners; every other distro gets an opaque one. koma reads
# /etc/koma/gui.conf at GUI start and treats a missing file as transparent.
# --gui-window=transparent|opaque overrides the detection.
# ---------------------------------------------------------------------------
_gui_conf="/etc/koma/gui.conf"
_detect_gui_window() {
    _ids=""
    _family=""
    if [ -r /etc/os-release ]; then
        _ids="$(sed -n 's/^ID=//p; s/^ID_LIKE=//p' /etc/os-release | tr -d "\"'" | tr '\n' ' ')"
        _family="$(sed -n 's/^ID=//p' /etc/os-release | tr -d "\"'")"
    fi
    case " $_ids " in
        *" debian "*|*" ubuntu "*) _gui_window="transparent" ;;
        *) _gui_window="opaque" ;;
    esac
}
_write_gui_window() {
    if [ -n "$GUI_WINDOW" ]; then
        _gui_window="$GUI_WINDOW"
        _why="--gui-window"
    else
        _detect_gui_window
        _why="${_family:-unknown distro}"
    fi
    _step "GUI window"
    if [ -r "$_gui_conf" ] && grep -qx "window=$_gui_window" "$_gui_conf"; then
        _ok "$_gui_window ($_why)  $_gui_conf"
        return 0
    fi
    # No file already means transparent, so Debian needs no root for this.
    if [ "$_gui_window" = "transparent" ] && [ -z "$GUI_WINDOW" ] && [ ! -e "$_gui_conf" ]; then
        _ok "transparent ($_why)"
        return 0
    fi
    _conf_body="# Written by install.sh. transparent | opaque
window=$_gui_window"
    if _as_root mkdir -p /etc/koma && printf '%s\n' "$_conf_body" | _as_root tee "$_gui_conf" >/dev/null; then
        _ok "$_gui_window ($_why)  $_gui_conf"
    else
        echo "WARNING: could not write $_gui_conf; the GUI window stays transparent." >&2
        echo "  sudo mkdir -p /etc/koma && printf 'window=$_gui_window\\n' | sudo tee $_gui_conf" >&2
    fi
}
if [ "$os" = "linux" ] && [ "$HEADLESS" != "1" ]; then
    _write_gui_window || true
fi

# ---------------------------------------------------------------------------
# Optional: provision Python research environment
# ---------------------------------------------------------------------------
if [ "$WITH_RESEARCH" = "1" ]; then
    echo "" >&2
    _step "Full internet mode"
    _info "downloads ~80MB Firefox"
    "$INSTALL_DIR/$bin_name" --internet-fullmode-install
    _ok "provisioned"
fi

# ---------------------------------------------------------------------------
# Optional: provision language servers (~/.koma/lsp/)
# ---------------------------------------------------------------------------
if [ "$WITH_LSP" = "1" ]; then
    echo "" >&2
    _step "Language servers"
    _info "~/.koma/lsp/  (needs network; some servers need node, python3, or go)"
    "$INSTALL_DIR/$bin_name" lsp install --all || {
        echo "WARNING: some language servers failed to install — run 'koma lsp status' later." >&2
    }
fi

# ---------------------------------------------------------------------------
# App list + icon (Linux desktop entry, macOS ~/Applications/Koma.app).
# The binary embeds the icon and writes the entry (`koma launcher-install`).
# Older binaries fall back to the shell placement below. Best-effort — never
# fails the install. Absolute Exec path avoids PATH shadowing in GUI sessions.
# ---------------------------------------------------------------------------
_launcher_ok=0
_step "App list"
if [ "$HEADLESS" = "1" ]; then
    # Nothing to launch from an app list. Mark it handled so the desktop-entry
    # fallback below is skipped too.
    _launcher_ok=1
    _info "skipped (headless)"
elif [ -x "$INSTALL_DIR/koma" ]; then
    _launcher_log=$(mktemp)
    if "$INSTALL_DIR/koma" launcher-install >"$_launcher_log" 2>&1; then
        _launcher_ok=1
        cat "$_launcher_log"
        _ok "Koma"
    fi
    rm -f "$_launcher_log"
fi

# ---------------------------------------------------------------------------
# Linux fallback: user-level desktop entry + icons (app drawer / Activities).
# Helps curl|sh users on GNOME and on immutable/atomic distros (Bluefin,
# Silverblue, …) where .deb is awkward. Override icon CDN with
# KOMA_ICON_BASE=... (defaults to assets on main).
# ---------------------------------------------------------------------------
# Quote one Desktop Entry Exec argument: wrap in double quotes, backslash-escape
# the characters the spec reserves inside quotes (" ` $ and \). A literal
# backslash needs four (string-escape pass, then quote pass); % is doubled
# because Exec treats it as a field code.
_desktop_quote() {
    printf '"%s"' "$(printf '%s' "$1" | sed -e 's/\\/\\\\\\\\/g' -e 's/["`$]/\\&/g' -e 's/%/%%/g')"
}

if [ "$_launcher_ok" != 1 ] && [ "$os" = "linux" ] && [ -n "${HOME:-}" ]; then
    _koma_bin="$INSTALL_DIR/koma"
    # Resolve to an absolute path for Exec= (required by the FreeDesktop spec
    # when the binary is not guaranteed to be on the desktop session PATH).
    case "$_koma_bin" in
        /*) ;;
        *)  _koma_bin="$(cd -P "$(dirname -- "$_koma_bin")" 2>/dev/null && pwd)/$(basename -- "$_koma_bin")" ;;
    esac
    if [ -x "$_koma_bin" ]; then
        _apps_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
        _icons_base="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
        _desktop="$_apps_dir/koma.desktop"
        _icon_name="koma"
        _icon_ok=0

        mkdir -p "$_apps_dir" 2>/dev/null || true

        # Fetch PNG icons into the hicolor theme. Prefer several sizes so
        # GNOME/KDE pick a crisp one; a single 128px is enough for the drawer.
        _icon_base="${KOMA_ICON_BASE:-https://raw.githubusercontent.com/aula-id/koma/main/assets}"
        _fetch_icon() {
            _size="$1"
            _src_name="$2"
            _dest_dir="$_icons_base/${_size}x${_size}/apps"
            _dest="$_dest_dir/koma.png"
            mkdir -p "$_dest_dir" 2>/dev/null || return 1
            if command -v curl > /dev/null 2>&1; then
                curl -fsSL "${_icon_base}/${_src_name}" -o "$_dest" 2>/dev/null || return 1
            elif command -v wget > /dev/null 2>&1; then
                wget -qO "$_dest" "${_icon_base}/${_src_name}" 2>/dev/null || return 1
            else
                return 1
            fi
            [ -s "$_dest" ] || return 1
            return 0
        }
        # Best-effort per size — partial success is fine.
        _fetch_icon 32  icon-32.png  && _icon_ok=1 || true
        _fetch_icon 48  icon-48.png  && _icon_ok=1 || true
        _fetch_icon 64  icon-64.png  && _icon_ok=1 || true
        _fetch_icon 128 icon-128.png && _icon_ok=1 || true
        _fetch_icon 256 icon-256.png && _icon_ok=1 || true
        _fetch_icon 512 icon-512.png && _icon_ok=1 || true
        # Master fallback name used by some packagers.
        if [ "$_icon_ok" = "0" ]; then
            _fetch_icon 128 icon.png && _icon_ok=1 || true
        fi

        # Icon key: theme name when hicolor install worked; else absolute path
        # to whichever PNG we got; else omit a broken theme name.
        _icon_key="$_icon_name"
        if [ "$_icon_ok" != "1" ]; then
            _icon_key=""
        fi

        if [ -d "$_apps_dir" ] && [ -w "$_apps_dir" ]; then
            {
                printf '%s\n' '[Desktop Entry]'
                printf '%s\n' 'Type=Application'
                printf '%s\n' 'Name=Koma'
                printf '%s\n' 'Comment=Agentic coding desktop client'
                printf '%s\n' "Exec=$(_desktop_quote "$_koma_bin") gui"
                # Prefer the file we just wrote. A bare theme name stays invisible
                # when the user hicolor tree has no icon cache.
                _icon_file=""
                for _cand in \
                    "$_icons_base/256x256/apps/koma.png" \
                    "$_icons_base/128x128/apps/koma.png" \
                    "$_icons_base/512x512/apps/koma.png" \
                    "$_icons_base/64x64/apps/koma.png" \
                    "$_icons_base/48x48/apps/koma.png" \
                    "$_icons_base/32x32/apps/koma.png"
                do
                    if [ -s "$_cand" ]; then
                        _icon_file="$_cand"
                        break
                    fi
                done
                if [ -n "$_icon_file" ]; then
                    printf '%s\n' "Icon=${_icon_file}"
                elif [ -n "$_icon_key" ]; then
                    printf '%s\n' "Icon=${_icon_key}"
                fi
                # The wrapper execs koma.bin, so the window class is koma.bin.
                # A raw ELF named koma (the .deb) uses class koma.
                _wm_class="koma"
                if [ -x "$INSTALL_DIR/koma.bin" ]; then
                    _wm_class="koma.bin"
                fi
                printf '%s\n' 'Terminal=false'
                printf '%s\n' 'Categories=Development;'
                printf '%s\n' 'StartupNotify=true'
                printf '%s\n' "StartupWMClass=${_wm_class}"
                printf '%s\n' 'Keywords=ai;agent;coding;'
            } > "$_desktop" 2>/dev/null || true

            if [ -f "$_desktop" ]; then
                chmod 644 "$_desktop" 2>/dev/null || true
                # Refresh desktop/icon caches when the tools exist (GNOME etc.).
                touch "$_desktop" 2>/dev/null || true
                if command -v update-desktop-database > /dev/null 2>&1; then
                    update-desktop-database "$_apps_dir" 2>/dev/null || true
                fi
                if command -v gtk-update-icon-cache > /dev/null 2>&1 && [ -d "$_icons_base" ]; then
                    gtk-update-icon-cache -f -t "$_icons_base" 2>/dev/null || true
                fi
                if command -v xdg-desktop-menu > /dev/null 2>&1; then
                    xdg-desktop-menu forceupdate 2>/dev/null || true
                fi
                # Stash path for the success banner below.
                KOMA_DESKTOP_ENTRY="$_desktop"
            fi
        fi
    fi
fi

# ---------------------------------------------------------------------------
# macOS fallback: user-level ~/Applications/Koma.app (Finder, Launchpad,
# Spotlight). Used when the installed binary has no `launcher-install`.
# The trampoline execs that binary with `gui`. Override the icon CDN with
# KOMA_ICON_BASE=... (defaults to assets on main).
# ---------------------------------------------------------------------------
if [ "$_launcher_ok" != 1 ] && [ "$os" = "darwin" ] && [ -n "${HOME:-}" ]; then
    _koma_bin="$INSTALL_DIR/$bin_name"
    case "$_koma_bin" in
        /*) ;;
        *)  _koma_bin="$(cd -P "$(dirname -- "$_koma_bin")" 2>/dev/null && pwd)/$(basename -- "$_koma_bin")" ;;
    esac
    _app="$HOME/Applications/Koma.app"
    # Leave a non-directory already at that path alone.
    if [ -x "$_koma_bin" ] && { [ ! -e "$_app" ] || [ -d "$_app" ]; }; then
        mkdir -p "$_app/Contents/MacOS" "$_app/Contents/Resources" 2>/dev/null || true
        if [ -d "$_app/Contents/MacOS" ] && [ -w "$_app/Contents/MacOS" ]; then
            # This fallback only runs for a binary that does not implement
            # `launcher-install`, so it does not know to open the GUI when
            # launched as Koma.app. A shell trampoline passes `gui` explicitly.
            _bin_escaped=$(printf '%s' "$_koma_bin" | sed "s/'/'\\\\''/g")
            {
                printf '%s\n' '#!/bin/sh'
                printf '%s\n' "exec '${_bin_escaped}' gui"
            } > "$_app/Contents/MacOS/koma" 2>/dev/null || true
            chmod 755 "$_app/Contents/MacOS/koma" 2>/dev/null || true

            _icon_base="${KOMA_ICON_BASE:-https://raw.githubusercontent.com/aula-id/koma/main/assets}"
            _icns="$_app/Contents/Resources/AppIcon.icns"
            if command -v curl > /dev/null 2>&1; then
                curl -fsSL "${_icon_base}/icon.icns" -o "$_icns" 2>/dev/null || true
            elif command -v wget > /dev/null 2>&1; then
                wget -qO "$_icns" "${_icon_base}/icon.icns" 2>/dev/null || true
            fi
            if [ ! -s "$_icns" ]; then
                rm -f "$_icns" 2>/dev/null || true
            fi

            {
                printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>'
                printf '%s\n' '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
                printf '%s\n' '<plist version="1.0">'
                printf '%s\n' '<dict>'
                printf '%s\n' '  <key>CFBundleName</key>'
                printf '%s\n' '  <string>Koma</string>'
                printf '%s\n' '  <key>CFBundleDisplayName</key>'
                printf '%s\n' '  <string>Koma</string>'
                printf '%s\n' '  <key>CFBundleIdentifier</key>'
                printf '%s\n' '  <string>run.koma.desktop</string>'
                printf '%s\n' '  <key>CFBundleVersion</key>'
                printf '%s\n' '  <string>1.0</string>'
                printf '%s\n' '  <key>CFBundleShortVersionString</key>'
                printf '%s\n' '  <string>1.0</string>'
                printf '%s\n' '  <key>CFBundlePackageType</key>'
                printf '%s\n' '  <string>APPL</string>'
                printf '%s\n' '  <key>CFBundleExecutable</key>'
                printf '%s\n' '  <string>koma</string>'
                printf '%s\n' '  <key>CFBundleInfoDictionaryVersion</key>'
                printf '%s\n' '  <string>6.0</string>'
                printf '%s\n' '  <key>LSMinimumSystemVersion</key>'
                printf '%s\n' '  <string>11.0</string>'
                printf '%s\n' '  <key>LSApplicationCategoryType</key>'
                printf '%s\n' '  <string>public.app-category.developer-tools</string>'
                printf '%s\n' '  <key>NSHighResolutionCapable</key>'
                printf '%s\n' '  <true/>'
                printf '%s\n' '  <key>NSPrincipalClass</key>'
                printf '%s\n' '  <string>NSApplication</string>'
                if [ -s "$_icns" ]; then
                    printf '%s\n' '  <key>CFBundleIconFile</key>'
                    printf '%s\n' '  <string>AppIcon</string>'
                fi
                printf '%s\n' '</dict>'
                printf '%s\n' '</plist>'
            } > "$_app/Contents/Info.plist" 2>/dev/null || true

            # A curl-downloaded icon picks up Gatekeeper quarantine. Clear it
            # on the whole bundle so Finder can open the app.
            if command -v xattr > /dev/null 2>&1; then
                xattr -dr com.apple.quarantine "$_app" 2>/dev/null || true
            fi
            # Same refresh a DMG copy relies on: bump the bundle mtime, force
            # Launch Services to rescan it, then import it into Spotlight.
            touch "$_app" 2>/dev/null || true
            _lsregister="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
            if [ -x "$_lsregister" ]; then
                "$_lsregister" -f -R -trusted "$_app" 2>/dev/null || true
            fi
            if command -v mdimport > /dev/null 2>&1; then
                mdimport "$_app" 2>/dev/null || true
            fi
            if [ -x "$_app/Contents/MacOS/koma" ] && [ -f "$_app/Contents/Info.plist" ]; then
                KOMA_APP_BUNDLE="$_app"
            fi
        fi
    fi
fi

if [ "$_launcher_ok" != 1 ]; then
    if [ -n "${KOMA_DESKTOP_ENTRY:-}" ]; then
        _ok "$KOMA_DESKTOP_ENTRY"
    elif [ -n "${KOMA_APP_BUNDLE:-}" ]; then
        _ok "$KOMA_APP_BUNDLE"
    else
        _info "skipped"
    fi
fi

# ---------------------------------------------------------------------------
# Success
# ---------------------------------------------------------------------------
echo ""
printf '%s\n' "${_c_green}${_s_ok}${_c_reset} ${_c_bold}koma installed${_c_reset}  $INSTALL_DIR/$bin_name"
echo ""
if [ "$HEADLESS" = "1" ]; then
    echo "  Headless build: run 'koma' for the TUI, or connect from another machine with 'koma remote'."
else
    echo "  Run 'koma' to start the TUI, or 'koma gui' for the desktop client."
fi
if [ "$_launcher_ok" = 1 ] && [ "$HEADLESS" != "1" ]; then
    echo "  App list: search for Koma."
fi
if [ -n "${KOMA_DESKTOP_ENTRY:-}" ]; then
    echo "  Desktop entry: $KOMA_DESKTOP_ENTRY"
    echo "  Open your app grid and search for Koma."
fi
if [ -n "${KOMA_APP_BUNDLE:-}" ]; then
    echo "  App: $KOMA_APP_BUNDLE"
    echo "  Open it from Finder, Launchpad, or Spotlight."
fi
echo "  Re-run this installer with --with-research (or run"
echo "  'koma --internet-fullmode-install') to enable full internet mode."
echo ""

# Ensure INSTALL_DIR is on PATH. If missing, append the export to the user's
# shell rc file and tell them how to refresh THIS shell. (An installer runs in a
# subshell and cannot reload the parent interactive shell itself, so the final
# `source` is a step the user runs.)
case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
        # Pick the rc file for the user's login shell.
        rc=""
        case "$(basename "${SHELL:-}")" in
            zsh)  rc="$HOME/.zshrc"  ;;
            bash)
                # Terminal.app login shells read ~/.bash_profile, not ~/.bashrc.
                if [ "$(uname -s)" = Darwin ]; then rc="$HOME/.bash_profile"; else rc="$HOME/.bashrc"; fi
                ;;
            *)
                if [ -f "$HOME/.zshrc" ]; then rc="$HOME/.zshrc"; else rc="$HOME/.bashrc"; fi
                ;;
        esac
        export_line="export PATH=\"$INSTALL_DIR:\$PATH\""
        if [ -n "$rc" ] && ! grep -qsF "$INSTALL_DIR" "$rc" 2>/dev/null; then
            printf '\n# Added by koma installer\n%s\n' "$export_line" >> "$rc"
            echo "  Added $INSTALL_DIR to your PATH in $rc"
        fi
        echo ""
        echo "  To use 'koma' in your current shell right now, run:"
        echo "    source $rc"
        echo "  (new terminals will pick it up automatically)"
        echo ""
        ;;
esac

echo "  https://koma.run"
