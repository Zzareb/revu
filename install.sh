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

Builds and installs revu with cargo, then registers the revu plugin
with Claude Code if the \`claude\` command is available.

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
if [ "$WITH_PLUGIN" = 1 ]; then
  if command -v claude >/dev/null; then
    say "Adding the revu plugin to Claude Code"
    if claude plugin marketplace list 2>/dev/null | grep -qw revu; then
      claude plugin marketplace update revu || warn "could not update the revu marketplace"
    else
      claude plugin marketplace add "$SRC" || warn "could not add the revu marketplace"
    fi
    claude plugin install revu@revu || warn "could not install the plugin; in Claude Code run: /plugin install revu@revu"
  else
    warn "Claude Code (\`claude\`) not found, so the plugin was skipped. Later, in Claude Code:
    /plugin marketplace add $SRC
    /plugin install revu@revu"
  fi
fi

say "Done. Run \`revu\` in any git repository with changes; then \`/revu:feedback\` in Claude Code."
