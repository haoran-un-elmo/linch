#!/usr/bin/env bash
# Tests for `linch install-browser [--remove]` with stub reg.exe, cmd.exe and wslpath, and a temp HOME.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
fails=0

H="$TMP/home"
BIN="$TMP/bin"
CHROME_LINE='export BROWSER=/mnt/c/Program\ Files/Google/Chrome/Application/chrome.exe'
# shellcheck disable=SC2016 # the rc line keeps $HOME for the shell to expand
LINCH_LINE='export BROWSER="$HOME/.local/bin/linch-open"'
mkdir -p "$BIN"
# reg.exe and cmd.exe stubs log each call as one line, arguments joined by `|`.
for name in reg.exe cmd.exe; do
  cat >"$BIN/$name" <<STUB
#!/usr/bin/env bash
(IFS='|'; echo "\$*") >>"$TMP/$name.log"
STUB
done
# wslpath -w <path> -> W:<path>
# shellcheck disable=SC2016 # stub script text
printf '#!/usr/bin/env bash\necho "W:$2"\n' >"$BIN/wslpath"
touch "$BIN/linch.exe" "$BIN/linchd.exe"
chmod +x "$BIN/"*

fixture() {
  rm -rf "$H" "$TMP"/*.log
  mkdir -p "$H"
  # shellcheck disable=SC2016 # rc file text
  printf '%s\n' '# zshrc' 'export PATH="$HOME/bin:$PATH"' "$CHROME_LINE" 'alias ll="ls -l"' >"$H/.zshrc"
  printf '%s\n' '# bashrc' "  $CHROME_LINE" '# export BROWSER=commented' 'BROWSER=firefox' >"$H/.bashrc"
}

# ib [args...]: runs install-browser; output in $TMP/out, status in $rc.
rc=0
ib() {
  rc=0
  env HOME="$H" PATH="$BIN:$PATH" LINCH_EXE="$BIN/linch.exe" LINCH_REG="$BIN/reg.exe" \
    LINCH_CMD="$BIN/cmd.exe" "$ROOT/scripts/linch" install-browser "$@" >"$TMP/out" 2>&1 || rc=$?
}
backups() { find "$H" -maxdepth 1 -name "$1.linch-backup-*" | wc -l; }
has() { grep -qF -- "$1" "$TMP/out"; }

CMD="W:$BIN/linchd.exe"
EXPECTED_REG="add|HKCU\\Software\\Classes\\linchURL|/ve|/d|Linch Browser Passthrough URL|/f
add|HKCU\\Software\\Classes\\linchURL\\DefaultIcon|/ve|/d|C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe,0|/f
add|HKCU\\Software\\Classes\\linchURL\\shell\\open\\command|/ve|/d|\"$CMD\" open \"%1\"|/f
add|HKCU\\Software\\Clients\\StartMenuInternet\\linch|/ve|/d|Linch Browser Passthrough|/f
add|HKCU\\Software\\Clients\\StartMenuInternet\\linch\\Capabilities|/v|ApplicationName|/d|Linch Browser Passthrough|/f
add|HKCU\\Software\\Clients\\StartMenuInternet\\linch\\Capabilities|/v|ApplicationDescription|/d|Opens links in the current linch workspace's Chrome window|/f
add|HKCU\\Software\\Clients\\StartMenuInternet\\linch\\Capabilities\\URLAssociations|/v|http|/d|linchURL|/f
add|HKCU\\Software\\Clients\\StartMenuInternet\\linch\\Capabilities\\URLAssociations|/v|https|/d|linchURL|/f
add|HKCU\\Software\\Clients\\StartMenuInternet\\linch\\shell\\open\\command|/ve|/d|\"$CMD\"|/f
add|HKCU\\Software\\RegisteredApplications|/v|linch|/d|Software\\Clients\\StartMenuInternet\\linch\\Capabilities|/f"

install_registers_handler() {
  fixture; ib
  [[ $rc == 0 && "$(cat "$TMP/reg.exe.log")" == "$EXPECTED_REG" ]]
}
install_rewrites_browser_lines_with_backup() {
  fixture; cp "$H/.zshrc" "$TMP/zsh.orig"; cp "$H/.bashrc" "$TMP/bash.orig"; ib
  [[ $rc == 0 && "$(backups .zshrc)" == 1 && "$(backups .bashrc)" == 1 ]] || return 1
  cmp -s "$TMP/zsh.orig" "$H"/.zshrc.linch-backup-* && cmp -s "$TMP/bash.orig" "$H"/.bashrc.linch-backup-* || return 1
  [[ "$(sed -n 3p "$H/.zshrc")" == "$LINCH_LINE" ]] \
    && diff <(sed 3d "$H/.zshrc") <(sed 3d "$TMP/zsh.orig") >/dev/null \
    && [[ "$(sed -n 2p "$H/.bashrc")" == "$LINCH_LINE" && "$(sed -n 4p "$H/.bashrc")" == "$LINCH_LINE" ]] \
    && [[ "$(sed -n 3p "$H/.bashrc")" == '# export BROWSER=commented' ]]
}
install_appends_line_when_none() {
  fixture; printf '# nothing\n' >"$H/.zshrc"; ib
  [[ $rc == 0 && "$(cat "$H/.zshrc")" == "# nothing"$'\n'"$LINCH_LINE" ]]
}
install_skips_missing_rc_file() {
  fixture; rm "$H/.bashrc"; ib
  [[ $rc == 0 && ! -e "$H/.bashrc" && "$(grep -c linch-open "$H/.zshrc")" == 1 ]]
}
install_is_idempotent() {
  fixture; ib; cp "$H/.zshrc" "$TMP/zsh.after"; ib
  [[ $rc == 0 && "$(backups .zshrc)" == 1 && "$(backups .bashrc)" == 1 ]] && cmp -s "$H/.zshrc" "$TMP/zsh.after"
}
install_never_overwrites_a_backup() {
  fixture; ib; printf '%s\n' "$CHROME_LINE" >"$H/.zshrc"; ib
  [[ $rc == 0 && "$(backups .zshrc)" == 2 ]]
}
install_opens_default_apps_settings() {
  fixture; ib
  [[ "$(cat "$TMP/cmd.exe.log")" == '/c|start||ms-settings:defaultapps?registeredAppUser=linch' ]] \
    && has 'In Settings, set Linch Browser Passthrough for HTTP and HTTPS. Undo: linch install-browser --remove'
}
install_without_linchd_fails() {
  fixture; cp "$H/.zshrc" "$TMP/zsh.orig"; rm "$BIN/linchd.exe"; ib; touch "$BIN/linchd.exe"
  [[ $rc != 0 && ! -e "$TMP/reg.exe.log" && ! -e "$TMP/cmd.exe.log" ]] && cmp -s "$H/.zshrc" "$TMP/zsh.orig" \
    && has 'scripts/install.sh'
}
remove_deletes_handler_and_restores_chrome() {
  fixture; ib; rm -f "$TMP"/*.log; ib --remove
  [[ $rc == 0 ]] || return 1
  [[ "$(cat "$TMP/reg.exe.log")" == 'delete|HKCU\Software\Classes\linchURL|/f
delete|HKCU\Software\Clients\StartMenuInternet\linch|/f
delete|HKCU\Software\RegisteredApplications|/v|linch|/f' ]] || return 1
  [[ "$(sed -n 3p "$H/.zshrc")" == "$CHROME_LINE" && "$(sed -n 2p "$H/.bashrc")" == "$CHROME_LINE" ]] \
    && ! grep -q linch-open "$H/.zshrc" "$H/.bashrc" && has 'default browser' && [[ ! -e "$TMP/cmd.exe.log" ]]
}
remove_leaves_other_browser_lines() {
  fixture; cp "$H/.zshrc" "$TMP/zsh.orig"; ib --remove
  [[ $rc == 0 && "$(backups .zshrc)" == 0 ]] && cmp -s "$H/.zshrc" "$TMP/zsh.orig"
}
install_rewrites_only_plain_assignments() {
  fixture
  printf '%s\n' 'export BROWSER=a FOO=b' 'BROWSER=x cmd' 'export BROWSER="/x y" # mine' "BROWSER='z'" >"$H/.zshrc"
  ib
  [[ $rc == 0 ]] || return 1
  [[ "$(cat "$H/.zshrc")" == "export BROWSER=a FOO=b"$'\n'"BROWSER=x cmd"$'\n'"$LINCH_LINE"$'\n'"$LINCH_LINE" ]] \
    && has ".zshrc:1: not changing" && has ".zshrc:2: not changing" && ! has ".zshrc:3:"
}
install_appends_when_only_complex_lines() {
  fixture; printf '%s\n' 'export BROWSER=a FOO=b' >"$H/.zshrc"; ib
  [[ $rc == 0 && "$(cat "$H/.zshrc")" == "export BROWSER=a FOO=b"$'\n'"$LINCH_LINE" ]] && has ".zshrc:1: not changing"
}
remove_leaves_complex_linch_lines() {
  # shellcheck disable=SC2016 # rc file text
  local complex='export BROWSER=$HOME/.local/bin/linch-open FOO=b'
  fixture; printf '%s\n' "$LINCH_LINE" "$complex" >"$H/.zshrc"
  ib --remove
  [[ $rc == 0 && "$(sed -n 1p "$H/.zshrc")" == "$CHROME_LINE" ]] \
    && [[ "$(sed -n 2p "$H/.zshrc")" == "$complex" ]] && has ".zshrc:2: not changing"
}
bad_arg_is_usage_error() {
  fixture; ib --bogus
  [[ $rc == 2 && ! -e "$TMP/reg.exe.log" ]] && has 'usage: linch install-browser'
}

check() {
  local name="$1"; shift
  if "$@"; then echo "ok   $name"; else echo "FAIL $name"; sed 's/^/    /' "$TMP/out" 2>/dev/null; fails=$((fails + 1)); fi
}

for t in install_registers_handler install_rewrites_browser_lines_with_backup \
  install_appends_line_when_none install_skips_missing_rc_file install_is_idempotent \
  install_never_overwrites_a_backup install_opens_default_apps_settings install_without_linchd_fails \
  remove_deletes_handler_and_restores_chrome remove_leaves_other_browser_lines bad_arg_is_usage_error \
  install_rewrites_only_plain_assignments install_appends_when_only_complex_lines \
  remove_leaves_complex_linch_lines; do
  check "$t" "$t"
done

((fails == 0)) || { echo "$fails failed"; exit 1; }
