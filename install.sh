#!/usr/bin/env bash
# revu installer: builds the `revu` binary and adds the Claude Code plugin.
#
#   ./install.sh              from a clone of the repo
#   ./install.sh --no-plugin  binary only
#
# Run outside a clone, it clones the repo to $REVU_SRC (default ~/.local/share/revu).
set -euo pipefail

REPO_URL="${REVU_REPO:-https://github.com/Zzareb/revu}"
SRC_DIR="${REVU_SRC:-$HOME/.local/share/revu}"
WITH_PLUGIN=1

say()  { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33mwarning:\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[1;31merror:\033[0m %b\n' "$*" >&2; exit 1; }

usage() {
  cat <<USAGE
Usage: install.sh [--no-plugin]

Builds and installs revu with cargo. If Claude Code is found (on PATH or
where its installers put it), installs the revu plugin, updates it when
the installed version is older, or leaves it alone when it is current.

  --no-plugin   install only the revu binary
  -h, --help    show this help

Environment:
  REVU_SRC   where to clone the source when not run from a clone ($SRC_DIR)
  REVU_REPO  repository to clone ($REPO_URL)
USAGE
}

for arg in "$@"; do
  case "$arg" in
    --no-plugin) WITH_PLUGIN=0 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown option: $arg" ;;
  esac
done

# --- requirements -----------------------------------------------------------
command -v git >/dev/null || die "git is required."
if ! command -v cargo >/dev/null; then
  if [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
  else
    die "Rust (cargo) is required. Install it with:\n\n  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh\n\nthen open a new terminal and run this script again."
  fi
fi

# revu needs this Rust version or newer (rust-version in Cargo.toml).
MIN_RUST="1.88"
rust_have="$(rustc --version 2>/dev/null | awk '{print $2}')"
if [ -n "$rust_have" ] && [ "$(printf '%s\n%s\n' "$MIN_RUST" "$rust_have" | sort -V | head -n1)" != "$MIN_RUST" ]; then
  die "revu needs Rust $MIN_RUST or newer; you have $rust_have. Update it with:\n\n  rustup update stable"
fi

# --- source -----------------------------------------------------------------
script_dir=""
if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
  script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fi
if [ -n "$script_dir" ] && grep -qs '^name = "revu"' "$script_dir/Cargo.toml"; then
  SRC="$script_dir"
  say "Using source in $SRC"
elif [ -d "$SRC_DIR/.git" ]; then
  SRC="$SRC_DIR"
  say "Updating source in $SRC"
  git -C "$SRC" pull --ff-only
else
  SRC="$SRC_DIR"
  say "Cloning $REPO_URL into $SRC"
  mkdir -p "$(dirname "$SRC")"
  git clone --depth 1 "$REPO_URL" "$SRC"
fi

# --- binary -----------------------------------------------------------------
say "Building revu (first build takes a minute or two)"
cargo install --path "$SRC" --locked --force

bin_dir="${CARGO_HOME:-$HOME/.cargo}/bin"
case ":$PATH:" in
  *":$bin_dir:"*) ;;
  *) warn "$bin_dir is not on your PATH. Add this to your shell profile:
    export PATH=\"$bin_dir:\$PATH\"" ;;
esac

# --- Claude Code plugin -----------------------------------------------------
# Find the Claude Code CLI: on PATH first, then where its installers put it.
find_claude() {
  if command -v claude >/dev/null 2>&1; then command -v claude; return 0; fi
  local c
  for c in "$HOME/.claude/local/claude" "$HOME/.local/bin/claude" \
           "$HOME/.npm-global/bin/claude" "$HOME/.bun/bin/claude" \
           /opt/homebrew/bin/claude /usr/local/bin/claude; do
    if [ -x "$c" ]; then printf '%s\n' "$c"; return 0; fi
  done
  return 1
}

# Print the installed revu plugin as "<version> <enabled>", or nothing.
installed_plugin() {
  "$CLAUDE" plugin list --json 2>/dev/null | tr -d ' \n\t' |
    grep -o '{"id":"revu@revu"[^}]*}' | head -n1 |
    sed -e 's/.*"version":"\([^"]*\)".*"enabled":\([a-z]*\).*/\1 \2/' -e 't' -e 's/.*/unknown true/'
}

if [ "$WITH_PLUGIN" = 1 ]; then
  want="$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' "$SRC/plugin/.claude-plugin/plugin.json" | head -n1)"
  if CLAUDE="$(find_claude)"; then
    say "Found Claude Code: $CLAUDE ($("$CLAUDE" --version 2>/dev/null | head -n1))"
    read -r have enabled <<<"$(installed_plugin)" || true
    if "$CLAUDE" plugin marketplace list 2>/dev/null | grep -qw revu; then
      "$CLAUDE" plugin marketplace update revu >/dev/null || warn "could not update the revu marketplace"
    else
      "$CLAUDE" plugin marketplace add "$SRC" >/dev/null || warn "could not add the revu marketplace"
    fi
    if [ -z "${have:-}" ]; then
      say "Installing the revu plugin ${want:+$want }in Claude Code"
      "$CLAUDE" plugin install revu@revu || warn "could not install the plugin; in Claude Code run: /plugin install revu@revu"
    elif [ "$have" = "$want" ]; then
      say "The revu plugin $have is already installed"
    else
      say "Updating the revu plugin from $have to $want"
      "$CLAUDE" plugin update revu@revu || warn "could not update the plugin; in Claude Code run: /plugin update revu@revu"
    fi
    if [ "${enabled:-true}" = false ]; then
      say "Enabling the revu plugin"
      "$CLAUDE" plugin enable revu@revu || warn "could not enable the plugin; in Claude Code run: /plugin enable revu@revu"
    fi
  elif [ -d "$HOME/.claude" ]; then
    warn "Claude Code settings were found in ~/.claude, but not the \`claude\` command, so the plugin was skipped.
Put \`claude\` on your PATH and run this script again, or in Claude Code:
    /plugin marketplace add $SRC
    /plugin install revu@revu"
  else
    warn "Claude Code was not found, so the plugin was skipped. Later, in Claude Code:
    /plugin marketplace add $SRC
    /plugin install revu@revu"
  fi
fi

say "Done. Run \`revu\` in any git repository with changes; then \`/revu:feedback\` in Claude Code."
