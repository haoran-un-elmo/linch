#!/usr/bin/env bash
# Tests for scripts/linch-open ($BROWSER in WSL) with stub linchd.exe and chrome.exe.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
fails=0

mkdir -p "$TMP/bin"
# Each stub logs its arguments, then sleeps, so a caller that waited for it would be slow.
for name in linchd.exe chrome.exe; do
  cat >"$TMP/bin/$name" <<STUB
#!/usr/bin/env bash
printf '%s\n' "\$@" >>"$TMP/$name.log"
sleep 3
STUB
done
chmod +x "$TMP/bin/"*

# lo [VAR=value...] -- args...: runs linch-open; its output in $TMP/out, status in $rc, run time in $ms.
rc=0 ms=0
now_ms() { local t="${EPOCHREALTIME/./}"; echo $((t / 1000)); }
lo() {
  local -a vars=()
  while [[ "$1" != -- ]]; do vars+=("$1"); shift; done
  shift
  rm -f "$TMP"/*.log
  local start out
  start="$(now_ms)"
  rc=0
  # Command substitution: returns only once nothing holds our stdout.
  out="$(env LINCHD_EXE="$TMP/bin/linchd.exe" LINCH_CHROME="$TMP/bin/chrome.exe" "${vars[@]}" \
    "$ROOT/scripts/linch-open" "$@" 2>&1)" || rc=$?
  ms=$(($(now_ms) - start))
  printf '%s' "$out" >"$TMP/out"
}
# wait_log <name>: waits up to 5 s for $TMP/<name>.log.
wait_log() { for _ in $(seq 50); do [[ -s "$TMP/$1.log" ]] && return 0; sleep 0.1; done; return 1; }

passes_url_to_linchd() {
  lo -- 'https://x.test/?a=1&b=two words'
  [[ $rc == 0 && $ms -lt 2000 && ! -s "$TMP/out" ]] || return 1
  wait_log linchd.exe && sleep 0.2
  [[ "$(cat "$TMP/linchd.exe.log")" == $'open\nhttps://x.test/?a=1&b=two words' && ! -e "$TMP/chrome.exe.log" ]]
}
# WSL escapes a `"` as `\"` on the Windows command line, which linchd.exe reads raw.
encodes_quotes() {
  lo -- 'https://x.test/?q="a"'
  wait_log linchd.exe && sleep 0.2
  [[ "$(cat "$TMP/linchd.exe.log")" == $'open\nhttps://x.test/?q=%22a%22' ]]
}
falls_back_to_chrome_without_linchd() {
  lo LINCHD_EXE="$TMP/bin/missing.exe" -- https://x.test/
  [[ $rc == 0 && $ms -lt 2000 && ! -s "$TMP/out" ]] || return 1
  wait_log chrome.exe && sleep 0.2
  [[ "$(cat "$TMP/chrome.exe.log")" == https://x.test/ && ! -e "$TMP/linchd.exe.log" ]]
}
no_args_is_silent() {
  lo --
  [[ $rc == 0 && ! -s "$TMP/out" ]] && sleep 0.5 && [[ ! -e "$TMP/linchd.exe.log" ]]
}

check() {
  local name="$1"; shift
  if "$@"; then echo "ok   $name"; else echo "FAIL $name"; sed 's/^/    /' "$TMP/out" 2>/dev/null; fails=$((fails + 1)); fi
}

for t in passes_url_to_linchd encodes_quotes falls_back_to_chrome_without_linchd no_args_is_silent; do
  check "$t" "$t"
done

((fails == 0)) || { echo "$fails failed"; exit 1; }
