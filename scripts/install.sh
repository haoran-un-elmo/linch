#!/usr/bin/env bash
# Builds linch.exe, installs it under %LOCALAPPDATA%\linch\bin, installs the Bash front end
# to ~/.local/bin/linch, and starts the daemon. Safe to re-run.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# linch.exe must live on the Windows filesystem; running it from WSL's adds ~2 s per call.
localappdata="$(cmd.exe /c 'echo %LOCALAPPDATA%' 2>/dev/null | tr -d '\r')"
bin_dir="$(wslpath -u "$localappdata")/linch/bin"
exe="$bin_dir/linch.exe"

cd "$REPO"
cargo build --release

# A running daemon locks the installed exe.
[[ -f "$exe" ]] && { "$exe" shutdown || true; }

mkdir -p "$bin_dir" "$HOME/.local/bin"
copy_exe() {
  for _ in $(seq 25); do
    cp "$REPO/target/x86_64-pc-windows-gnu/release/linch.exe" "$exe" 2>/dev/null && return 0
    sleep 0.2
  done
  echo "install: cannot overwrite $exe (is the old daemon still running?)" >&2
  return 1
}
copy_exe

sed "s|@LINCH_EXE@|$exe|" "$REPO/scripts/linch" >"$HOME/.local/bin/linch"
chmod +x "$HOME/.local/bin/linch"

reply="$("$exe" ping)"
[[ "$reply" == *pong* ]] || { echo "install: daemon did not answer ping: $reply" >&2; exit 1; }
echo "installed $exe"
echo "installed $HOME/.local/bin/linch"
echo "daemon: $reply"
