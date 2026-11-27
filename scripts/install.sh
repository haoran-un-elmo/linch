#!/usr/bin/env bash
# Builds linch.exe and linchd.exe (the GUI-subsystem daemon with the palette), installs both under
# %LOCALAPPDATA%\linch\bin, registers linchd.exe in the per-user Run key, installs the Bash front
# end to ~/.local/bin/linch and the $BROWSER shim to ~/.local/bin/linch-open, and starts the
# daemon. Safe to re-run. Making linch the link handler is separate: linch install-browser.
#   install.sh                  build with cargo, then install
#   install.sh --prebuilt DIR   install linch.exe and linchd.exe from DIR (a WSL path), no build
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
usage() { echo "Usage: install.sh [--prebuilt DIR]" >&2; exit 2; }

prebuilt=""
case "${1:-}" in
  "") ;;
  --prebuilt) [[ $# -eq 2 && -n "$2" ]] || usage; prebuilt="$2" ;;
  *) usage ;;
esac
# Resolve DIR before the cd below, and check it before changing anything.
if [[ -n "$prebuilt" ]]; then
  release="$(cd "$prebuilt" && pwd)" || exit 1
  for name in linch.exe linchd.exe; do
    [[ -f "$release/$name" ]] || { echo "install: $release/$name not found" >&2; exit 1; }
  done
else
  release="$REPO/target/x86_64-pc-windows-gnu/release"
fi

# linch.exe must live on the Windows filesystem; running it from WSL's adds ~2 s per call.
localappdata="$(cmd.exe /c 'echo %LOCALAPPDATA%' 2>/dev/null | tr -d '\r')"
bin_dir="$(wslpath -u "$localappdata")/linch/bin"
exe="$bin_dir/linch.exe"
daemon_exe="$bin_dir/linchd.exe"

cd "$REPO"
[[ -n "$prebuilt" ]] || cargo build --release

# A running daemon locks the installed exe.
[[ -f "$exe" ]] && { "$exe" shutdown || true; }

mkdir -p "$bin_dir" "$HOME/.local/bin"
# Both exes are locked while the daemon runs, so retry briefly after shutdown.
copy_exe() {
  local name="$1"
  for _ in $(seq 25); do
    cp "$release/$name" "$bin_dir/$name" 2>/dev/null && return 0
    sleep 0.2
  done
  echo "install: cannot overwrite $bin_dir/$name (is the old daemon still running?)" >&2
  return 1
}
copy_exe linch.exe
copy_exe linchd.exe

# Start the palette daemon at logon.
reg.exe add 'HKCU\Software\Microsoft\Windows\CurrentVersion\Run' /v linch /t REG_SZ \
  /d "\"$(wslpath -w "$daemon_exe")\"" /f >/dev/null

sed "s|@LINCH_EXE@|$exe|" "$REPO/scripts/linch" >"$HOME/.local/bin/linch"
chmod +x "$HOME/.local/bin/linch"
sed "s|@LINCHD_EXE@|$daemon_exe|" "$REPO/scripts/linch-open" >"$HOME/.local/bin/linch-open"
chmod +x "$HOME/.local/bin/linch-open"

reply="$("$exe" ping)"
[[ "$reply" == *pong* ]] || { echo "install: daemon did not answer ping: $reply" >&2; exit 1; }
echo "installed $exe"
echo "installed $daemon_exe (Run key: linch)"
echo "installed $HOME/.local/bin/linch"
echo "installed $HOME/.local/bin/linch-open"
echo "daemon: $reply"
"$exe" status
