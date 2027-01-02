# Copyright © 2026 - 2027 Lonshaus
# SPDX-License-Identifier: GPL-3.0-only
# Shared helpers for the Note&Pad E2E suites.
# Sourced by every scripts/e2e/*.sh so the OS-specific bits — scratch dir,
# app-data dir, file size, sparse-file creation, renderer process name — live
# in one portable place. OUT now resolves under TMPDIR, so on macOS it moves
# from the old /private/tmp to $TMPDIR/note-n-pad-e2e (the intended portable
# result); every other value resolves exactly as on master.

# Repo root, derived from this file's location (scripts/e2e -> two levels up).
E2E_LIB_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$E2E_LIB_DIR/../.." && pwd)"

# Tauri bundle identifier; the Rust core's app_data_dir() hangs off this.
E2E_APP_IDENTIFIER="net.lonshaus.note-n-pad"

# Throwaway scratch base for fixtures and dev logs. Honors TMPDIR (set on
# macOS, usually unset on Linux). On Windows, Git Bash's own TMPDIR resolves to
# an MSYS path that native tools (python, the app) cannot see, so cygpath -m
# is used instead to get the mixed form (C:/Users/...) that every consumer
# accepts. The basename stays note-n-pad-e2e so the snapshot-cleanup guards can
# match fixture paths by substring.
case "$(uname -s)" in
  MINGW64_NT* | MSYS_NT*)
    E2E_TMP_BASE="$(cygpath -m "${TEMP:-$LOCALAPPDATA/Temp}")"
    ;;
  *)
    E2E_TMP_BASE="${TMPDIR:-/tmp}"
    ;;
esac
OUT="${NOTE_N_PAD_E2E_OUT:-${E2E_TMP_BASE%/}/note-n-pad-e2e}"
OUT="${OUT%/}"
# Echoed to stderr, not stdout: the workflow captures this file's OUT by
# running `bash -c '. scripts/e2e/lib.sh; printf %s "$OUT"'`, and an extra
# stdout line here would corrupt that captured path. Each suite's own log
# still tees stderr, so this line lands there.
echo "e2e: OUT=$OUT" >&2

# Tauri v2 app_data_dir() for E2E_APP_IDENTIFIER:
#   macOS   -> ~/Library/Application Support/<id>
#   Linux   -> $XDG_DATA_HOME/<id>  (default ~/.local/share/<id>)
#   Windows -> %APPDATA%\<id>  (the Roaming folder)
app_data_dir() {
  case "$(uname -s)" in
    Darwin)
      printf '%s\n' "$HOME/Library/Application Support/$E2E_APP_IDENTIFIER"
      ;;
    MINGW64_NT* | MSYS_NT*)
      # $APPDATA is a Windows path with backslashes; cygpath -m gives the
      # mixed form (C:/Users/...) that shell built-ins, jq, rm and ls all
      # accept, and that matches the OUT convention above. The tr/sed pair is
      # only a fallback for images that lack cygpath.
      if command -v cygpath >/dev/null 2>&1; then
        printf '%s/%s\n' "$(cygpath -m "$APPDATA")" "$E2E_APP_IDENTIFIER"
      else
        printf '%s/%s\n' "$(printf '%s' "$APPDATA" | sed 's#^\([A-Za-z]\):#/\L\1#; s#\\#/#g')" "$E2E_APP_IDENTIFIER"
      fi
      ;;
    *)
      printf '%s\n' "${XDG_DATA_HOME:-$HOME/.local/share}/$E2E_APP_IDENTIFIER"
      ;;
  esac
}
APPDIR="$(app_data_dir)"
STORE="$APPDIR/snapshots"

# Byte size of a file. BSD stat (-f %z) and GNU stat (-c %s) disagree on flags,
# so use wc -c, which is portable and needs no platform branch.
file_size() {
  wc -c <"$1" | tr -d ' '
}

# Create a sparse file of <megabytes> MiB at <path>. Prefer GNU truncate, fall
# back to macOS mkfile, then a zero-count dd seek that works anywhere.
make_sparse_file() {
  local path="$1" mb="$2"
  if command -v truncate >/dev/null 2>&1; then
    truncate -s "${mb}M" "$path"
  elif command -v mkfile >/dev/null 2>&1; then
    mkfile -n "${mb}m" "$path"
  else
    dd if=/dev/zero of="$path" bs=1048576 count=0 seek="$mb" 2>/dev/null
  fi
}

# Name of the WebView renderer process, for RSS attribution in the memory
# checks. macOS shares a system WebContent process; Linux uses WebKitGTK;
# Windows uses WebView2, backed by msedgewebview2.exe.
webcontent_pattern() {
  case "$(uname -s)" in
    Darwin)
      printf '%s\n' "com.apple.WebKit.WebContent"
      ;;
    MINGW64_NT* | MSYS_NT*)
      printf '%s\n' "msedgewebview2.exe"
      ;;
    *)
      printf '%s\n' "WebKitWebProcess"
      ;;
  esac
}

# How long the wait helpers below poll before giving up, in seconds. Generous
# on purpose: every one of these waits is for something the app is expected to
# finish, so the bound only decides how long a genuine failure takes to report,
# never how long a passing run takes. The old hand-copied `tries > 30` bounds
# were tuned on a fast desktop and were not enough to unlock a 240 MB file into
# windowed editing on a 2-core VM. Override with
# NOTE_N_PAD_E2E_WAIT_SECS for a very slow or very fast machine.
E2E_WAIT_SECS="${NOTE_N_PAD_E2E_WAIT_SECS:-180}"

# Poll until <command...> succeeds, up to E2E_WAIT_SECS (or $1 seconds if the
# first argument is a bare integer). Returns 0 as soon as it succeeds, 1 on
# timeout — callers assert the real condition afterwards, so a timeout shows up
# as the assertion's own FAIL with its own message rather than a bare abort.
# The limit is wall-clock time, not a count of polls: a command that itself
# takes seconds (an eval that times out after 3 s) would otherwise stretch the
# wait to a multiple of it.
#
# Replaces ~60 hand-copied `until … tries=$((tries+1)) … break` blocks whose
# bounds were each written out separately.
e2e_wait_until() {
  local timeout="$E2E_WAIT_SECS"
  case "$1" in
    '' | *[!0-9]*) ;;
    *)
      timeout="$1"
      shift
      ;;
  esac
  local started what
  started="$(date +%s)"
  while ! "$@"; do
    if [ "$(($(date +%s) - started))" -ge "$timeout" ]; then
      # stderr only: callers capture stdout, so no compared value changes.
      what="$*"
      printf 'wait: gave up after %s s: %s\n' "$timeout" "${what:0:200}" >&2
      return 1
    fi
    sleep 1
  done
  return 0
}
# How often settle and select_all check. A check through the client is cheap.
POLL_SECS=0.1
# e2e_wait_until checking every $POLL_SECS seconds: with the client, a check
# right after a key often comes before the editor has settled, and a whole
# second until the next one adds up over the rows.
poll_until() {
  local timeout="$1" started=$SECONDS what
  shift
  while ! "$@"; do
    if [ $((SECONDS - started)) -ge "$timeout" ]; then
      what="$*"
      printf 'wait: gave up after %s s: %s\n' "$timeout" "${what:0:200}" >&2
      return 1
    fi
    sleep "$POLL_SECS"
  done
  return 0
}
# <value> as the logs show it: itself, or for a value over 2,000 characters its
# length, SHA-256 and first 200 characters. A comparison of a whole file's text
# would otherwise put megabytes of it in a log line.
e2e_show() {
  local value="$1" sum
  if [ "${#value}" -le 2000 ]; then
    printf '%s' "$value"
    return 0
  fi
  if command -v sha256sum >/dev/null 2>&1; then
    sum="$(printf '%s' "$value" | sha256sum | cut -d ' ' -f 1)"
  else
    sum="$(printf '%s' "$value" | shasum -a 256 | cut -d ' ' -f 1)"
  fi
  printf 'len=%s sha256=%s head=%s' "${#value}" "$sum" "${value:0:200}"
}
# Put <text> on the system clipboard, for the platforms that have one
# (macOS pbcopy, Windows Set-Clipboard). Returns 1 on Linux, which has none.
e2e_paste_os() {
  case "$(uname -s)" in
    Darwin)
      printf '%s' "$1" | LANG=en_US.UTF-8 pbcopy
      ;;
    MINGW64_NT* | MSYS_NT*)
      E2E_CLIP_TEXT="$1" powershell -NoProfile -Command 'Set-Clipboard -Value $env:E2E_CLIP_TEXT'
      ;;
    *)
      return 1
      ;;
  esac
}
# Next eval request id, unique across the whole suite run. The 3 s
# EVAL_TIMEOUT lets an eval's JS keep running after wait() gives up on it; a
# late automation_result() then fills whatever slot currently carries that
# id, corrupting an unrelated later eval, if every request reuses the same
# literal id. The counter is a file under $OUT rather than a shell variable
# because nearly every `evl` call runs inside `$( )`, and a variable
# incremented in a subshell is lost the moment it exits. Seeded at 1000 so it
# never collides with the small literal ids the non-eval commands use. The
# suites are single-threaded, so no locking is needed.
E2E_ID_FILE="$OUT/req-id"
e2e_next_id() {
  local next
  # A write that fails leaves the counter at its seed, which is the very bug
  # this replaces, so make sure the directory exists rather than trusting the
  # caller to have created it.
  mkdir -p "$OUT" 2>/dev/null
  next="$(cat "$E2E_ID_FILE" 2>/dev/null || echo 1000)"
  echo "$((next + 1))" >"$E2E_ID_FILE"
  printf '%s\n' "$next"
}

# Poll until settings.json's <key> equals <value>. A window created after a
# setting changes reads it while mounting, so asserting on a window opened right
# after the change is a race: on a slow machine it mounts with the old value and
# a 'view'/'edit' open still raises the 'ask' confirm. The on-disk
# file is the same source that window reads, so waiting for it is a real signal
# rather than a guessed number of seconds.
e2e_wait_setting() {
  e2e_wait_until _e2e_setting_equals "$1" "$2"
}
_e2e_setting_equals() {
  [ "$(jq -r --arg k "$1" '.[$k] // empty' "$APPDIR/settings.json" 2>/dev/null)" = "$2" ]
}

# Poll until the JS expression <expr> evaluated in window <label> equals
# <expected>. Needs the sourcing script's own `evl` helper, which every E2E
# script defines identically (it carries that script's automation id).
e2e_wait_eval() {
  local label="$1" expr="$2" expected="$3"
  if e2e_wait_until _e2e_eval_equals "$label" "$expr" "$expected"; then
    return 0
  fi
  # A page that answers simply never reached the value: the caller asserts it.
  e2e_require_alive "$label"
  return 1
}
_e2e_eval_equals() {
  [ "$(evl "$1" "$2")" = "$3" ]
}
# Whether window <label> answers an eval. Needs the sourcing script's `evl`.
e2e_app_answers() {
  [ "$(evl "$1" "'alive'")" = "alive" ]
}
# End the suite with a FAIL line. A caller in $( ) is a subshell, whose own
# `exit` does not end the script, so the script is sent TERM first (every suite
# traps it into `exit 1`, which runs its cleanup once).
e2e_abort() {
  echo "FAIL: $1" >&2
  kill -TERM $$
  exit 1
}
# End the suite unless window <label> answers: the app either stopped answering
# or is gone.
e2e_require_alive() {
  if e2e_app_answers "$1"; then
    return 0
  fi
  e2e_note_app_gone
  if e2e_app_running; then
    e2e_abort "the app stopped answering"
  fi
  e2e_abort "the app is gone"
}
# One-line record of whether the app is still there, written when a read came
# back with nothing to read. Everything goes to stderr: `e2e_read`'s stdout is
# the value the caller captures. A gone app leaves nothing else behind — the
# process exits without reaching Tauri's logged exit path — so a crash report is
# the only thing that separates a native crash from a kill, and it is copied
# under a `dev-*.log` name because that glob is the only thing the workflow
# lifts out of $OUT.
e2e_note_app_gone() {
  if e2e_app_running; then
    echo "e2e_read: giving up while the app is still running" >&2
    return 0
  fi
  echo "e2e_read: the app is GONE at $(date -u '+%Y-%m-%dT%H:%M:%SZ')" >&2
  case "$(uname -s)" in
    Darwin) ;;
    *) return 0 ;;
  esac
  # $0 is the suite script, not this file: BASH_SOURCE inside a sourced
  # function names lib.sh and would label every report the same.
  local suite cutoff n=0 ips name
  suite="$(basename "$0" .sh)"
  mkdir -p "$OUT" 2>/dev/null
  # $OUT is both the cutoff and the destination, and a copy into it bumps its
  # own mtime, so the cutoff is read once before anything is written: comparing
  # against the live directory would drop every report after the first, and an
  # app that takes its WebContent process down with it produces two.
  cutoff="$(stat -f %m "$OUT" 2>/dev/null || echo 0)"
  for ips in "$HOME/Library/Logs/DiagnosticReports"/*.ips; do
    [ -e "$ips" ] || continue
    # -ge, not -gt: the cutoff is whole seconds where the old -nt test compared
    # sub-second, so a report written inside the same second as the cutoff would
    # otherwise be dropped. Re-collecting one costs a duplicate of a file that
    # already carries its own name.
    [ "$(stat -f %m "$ips" 2>/dev/null || echo 0)" -ge "$cutoff" ] || continue
    # Named after the report, not a counter: a later call collecting a newer
    # report must not overwrite what an earlier one already saved.
    name="$(basename "$ips" .ips)"
    if cp "$ips" "$OUT/dev-$suite-crash-$name.log" 2>/dev/null; then
      n=$((n + 1))
      echo "e2e_read: collected crash report $name" >&2
    else
      echo "e2e_read: could not copy crash report $name" >&2
    fi
  done
  [ "$n" -gt 0 ] || echo "e2e_read: no crash report newer than $OUT" >&2
}

# Read the JS expression <js> in window <label> through the suite-local `evl`,
# retrying only while the result is exactly `null`: automation.rs times an
# eval out after 3 s and a timed-out request comes back as an error, which
# `jq -r '.data'` renders as the literal string `null` — indistinguishable
# from a real value unless the caller knows a null there can only be a failed
# measurement. A null is checked by asking the window whether it answers at
# all: if it does, the expression is read once more and that result is returned,
# a null included. If it does not, the expression is not run again: the window is
# polled five more times 1 s apart, the first answer is followed by one more read
# of the expression (returned like the answering case), and no answer ends the
# suite. A thrown eval is retried, six attempts 1 s apart, and then returned as
# `EVAL-ERROR: <message>`. One line per retry or poll goes to stderr, never
# stdout, which is the captured value.
e2e_read() {
  local label="$1" js="$2" attempt=1 result err poll
  while [ "$attempt" -le 6 ]; do
    result="$(evl "$label" "$js")"
    # A thrown eval comes back as the object automation.rs answers on its catch
    # path, which jq prints over four lines and `check` then compares as if it
    # were a value: a read that never ran reads exactly like one that did. Reads
    # that legitimately return objects (largeInfo, rangeBoxInfo, windowedInfo) carry
    # no `error` key, so keying on it leaves them alone.
    err="$(printf '%s' "$result" | jq -r 'select(type == "object" and has("error")) | .error' 2>/dev/null)"
    if [ -n "$err" ]; then
      echo "e2e_read: retry $attempt after eval error: $err" >&2
    elif [ "$result" != "null" ]; then
      # An empty result is what a gone app looks like: auto.mjs prints nothing
      # and exits 1, so `jq -r '.data'` yields "". It is also a legitimate value
      # for a few reads, so this records what happened and returns it either way.
      if [ -z "$result" ]; then
        e2e_note_app_gone
      fi
      printf '%s\n' "$result"
      return 0
    elif e2e_app_answers "$label"; then
      # The null may be an eval that timed out while the page was busy, which is
      # free now: read once more, and a null again is the value.
      _e2e_read_again "$label" "$js"
      return 0
    else
      for poll in 1 2 3 4 5; do
        sleep 1
        if e2e_app_answers "$label"; then
          _e2e_read_again "$label" "$js"
          return 0
        fi
        echo "e2e_read: poll $poll after null, the app does not answer" >&2
      done
      e2e_note_app_gone
      if e2e_app_running; then
        e2e_abort "the app stopped answering"
      fi
      e2e_abort "the app is gone"
    fi
    sleep 1
    attempt=$((attempt + 1))
  done
  printf 'EVAL-ERROR: %s\n' "$err"
}
# The final read of e2e_read: whatever comes back is the value.
_e2e_read_again() {
  local result err
  result="$(evl "$1" "$2")"
  err="$(printf '%s' "$result" | jq -r 'select(type == "object" and has("error")) | .error' 2>/dev/null)"
  if [ -n "$err" ]; then
    printf 'EVAL-ERROR: %s\n' "$err"
    return 0
  fi
  if [ -z "$result" ]; then
    e2e_note_app_gone
  fi
  printf '%s\n' "$result"
}

# The automation socket the app listens on. Outside every platform's ephemeral
# range on purpose: Linux hands out 32768-60999 as source ports, macOS and
# Windows 49152-65535, and a port inside that range can be taken as some other
# process's client-side source port. Such a socket is not a listener, so the
# LISTEN-only check below cannot see it, yet it still makes the app's bind fail
# with EADDRINUSE; and a loopback connect to a port in that range can even
# connect to itself. 45678 was inside the Linux range and did all three.
E2E_AUTOMATION_PORT=21456
# Ports this project's own E2E run is allowed to reclaim: 1420 is the Vite dev
# server `tauri dev` spawns, the other is the automation socket above.
# Never add 5173 here (or anywhere else in these scripts) — it is the user's
# own dev server, not ours, and must never be touched.
E2E_OWNED_PORTS="1420 $E2E_AUTOMATION_PORT"

# PIDs listening on <port>, one per line, empty when nothing is bound. The
# one place a listener is identified, so the kill path and the port-free check
# can never disagree about what counts as bound.
e2e_port_listeners() {
  case "$(uname -s)" in
    MINGW64_NT* | MSYS_NT*)
      # netstat -ano columns: Proto  Local  Foreign  State  PID. No -p filter:
      # on Windows the address family is part of that filter, so `-p tcp`
      # drops every IPv6 row — and Node resolves `localhost` to ::1, so vite
      # binds [::1]:1420 and was invisible here while the app's own IPv4
      # automation socket was not.
      netstat -ano | awk -v p=":$1\$" '$1 == "TCP" && $2 ~ p && $4 == "LISTENING" {print $5}' | sort -u
      ;;
    *)
      lsof -ti "tcp:$1" -sTCP:LISTEN 2>/dev/null
      ;;
  esac
}
_e2e_kill_pid() {
  case "$(uname -s)" in
    MINGW64_NT* | MSYS_NT*)
      taskkill //PID "$1" >/dev/null 2>&1
      ;;
    *)
      kill "$1" 2>/dev/null
      ;;
  esac
}
_e2e_force_kill_pid() {
  case "$(uname -s)" in
    MINGW64_NT* | MSYS_NT*)
      taskkill //F //PID "$1" >/dev/null 2>&1
      ;;
    *)
      kill -9 "$1" 2>/dev/null
      ;;
  esac
}
# Stop whatever is listening on our owned ports. Processes are
# identified by listening port via e2e_port_listeners, never by command-line
# pattern —
# `pkill -f vite` or `pkill -f "tauri dev"` also matches any other project's
# unrelated dev session, which is the bug this replaces. For each owned port:
# send SIGTERM, wait up to <timeout_s> seconds (default 3) for the port to
# free up, then SIGKILL anything still listening. A port with no listener
# (the common case) is skipped without error; always returns 0 so `set -e`
# callers are unaffected.
#
# Caveat: a process that has already stopped listening but is still alive
# (e.g. the app binary mid-shutdown, past the point it closed its socket) is
# invisible to a port-based check and won't be reached here. Left as a known
# gap rather than reintroducing a broad process-name pattern to cover it.
e2e_kill_owned_ports() {
  local timeout_s="${1:-3}" port pid pids waited
  for port in $E2E_OWNED_PORTS; do
    pids="$(e2e_port_listeners "$port")"
    if [ -z "$pids" ]; then
      continue
    fi
    for pid in $pids; do
      _e2e_kill_pid "$pid"
    done
    waited=0
    while [ "$waited" -lt "$timeout_s" ] && [ -n "$pids" ]; do
      sleep 1
      waited=$((waited + 1))
      pids="$(e2e_port_listeners "$port")"
    done
    for pid in $pids; do
      _e2e_force_kill_pid "$pid"
    done
  done
  return 0
}

# Prints one line per owned port naming who holds it, or that it is free.
# Detection goes through e2e_port_listeners so this can never disagree with
# the kill path about what counts as bound; on Windows each pid is also
# resolved to an image name via tasklist, since a bare pid means nothing to a
# human reading the log. Writes to stdout so the line lands in the suite log.
e2e_report_port_holders() {   # prints one line per owned port: pid(s) + image, or free
  local port pids pid image images
  for port in $E2E_OWNED_PORTS; do
    pids="$(e2e_port_listeners "$port")"
    if [ -z "$pids" ]; then
      echo "port $port: free"
      continue
    fi
    case "$(uname -s)" in
      MINGW64_NT* | MSYS_NT*)
        images=""
        for pid in $pids; do
          image="$(tasklist //FI "PID eq $pid" 2>/dev/null | awk -v p="$pid" '$2 == p {print $1}')"
          images="$images $pid(${image:-unknown})"
        done
        echo "port $port: held by${images}"
        ;;
      *)
        echo "port $port: held by pid(s) $pids"
        ;;
    esac
  done
}

# Whether the app's own process is running, by exact release process name.
# Used by every suite's quit_app to wait for a real exit.
e2e_app_running() {
  case "$(uname -s)" in
    MINGW64_NT* | MSYS_NT*)
      tasklist //FI "IMAGENAME eq note-n-pad.exe" | grep -q note-n-pad.exe
      ;;
    *)
      pgrep -x note-n-pad >/dev/null 2>&1
      ;;
  esac
}
e2e_app_gone() {
  ! e2e_app_running
}
# PID of the app's own process, empty when there is none.
e2e_app_pid() {
  case "$(uname -s)" in
    MINGW64_NT* | MSYS_NT*)
      tasklist //FI "IMAGENAME eq note-n-pad.exe" //FO CSV //NH 2>/dev/null | tr -d '\r' | awk -F'","' 'NF > 1 {print $2; exit}'
      ;;
    *)
      pgrep -x note-n-pad | head -1
      ;;
  esac
}
# Whether process <pid> is alive.
e2e_pid_alive() {
  case "$(uname -s)" in
    MINGW64_NT* | MSYS_NT*)
      tasklist //FI "PID eq $1" //FO CSV //NH 2>/dev/null | tr -d '\r' | awk -F'","' -v p="$1" '$2 == p {found = 1} END {exit !found}'
      ;;
    *)
      kill -0 "$1" 2>/dev/null
      ;;
  esac
}

# Whether the dev binary (cargo run's debug build, matched by path) is
# running. Narrower than e2e_app_running on purpose: the RSS attribution and
# the exit-after-discard checks must not start matching an installed build.
e2e_dev_app_running() {
  case "$(uname -s)" in
    MINGW64_NT* | MSYS_NT*)
      powershell -NoProfile -Command \
        "if (Get-Process | Where-Object { \$_.Path -like '*\\target\\debug\\note-n-pad.exe' }) { exit 0 } else { exit 1 }"
      ;;
    *)
      pgrep -f 'target/debug/note-n-pad' >/dev/null 2>&1
      ;;
  esac
}

# Prints "pid rss_kib" per process matching <pattern>, one line per match,
# nothing when there is none. POSIX keeps the existing pgrep -f + ps -o rss=,
# which sees the pattern as a command-line substring. Git Bash's pgrep/ps
# cannot see a native Windows process at all, so both mem_capture loops would
# read empty there without this. Get-Process exposes no command-line-substring
# match, so the same one-argument call needs two different strategies on
# Windows depending on what kind of pattern it was given: a pattern with a
# slash is the main process's executable path fragment (as
# e2e_dev_app_running matches it at :291-292 above), matched via
# $_.Path -like after the fragment's forward slashes become the backslashes a
# Windows path actually has; anything else is a renderer name from
# webcontent_pattern() (e.g. msedgewebview2.exe), matched via ProcessName —
# which never carries the trailing .exe an image-name filter would need, so it
# is stripped before the comparison. WorkingSet64 is bytes; dividing by 1024
# matches ps -o rss='s KiB.
e2e_process_rss() {
  local pattern="$1"
  case "$(uname -s)" in
    MINGW64_NT* | MSYS_NT*)
      case "$pattern" in
        */*)
          local winpat="${pattern//\//\\}"
          case "$winpat" in
            *.exe) ;;
            *) winpat="$winpat.exe" ;;
          esac
          powershell -NoProfile -Command \
            "Get-Process | Where-Object { \$_.Path -like '*\\$winpat' } | ForEach-Object { \"\$(\$_.Id) \$([int64](\$_.WorkingSet64 / 1024))\" }"
          ;;
        *)
          local name="${pattern%.exe}"
          powershell -NoProfile -Command \
            "Get-Process | Where-Object { \$_.ProcessName -eq '$name' } | ForEach-Object { \"\$(\$_.Id) \$([int64](\$_.WorkingSet64 / 1024))\" }"
          ;;
      esac
      ;;
    *)
      local pid rss
      for pid in $(pgrep -f "$pattern" 2>/dev/null); do
        rss="$(ps -o rss= -p "$pid" 2>/dev/null | tr -d ' ')"
        if [ -n "$rss" ]; then
          echo "$pid $rss"
        fi
      done
      ;;
  esac
}

# Whether the automation socket answers at all, regardless of whose process it
# is. Bounded by NOTE_N_PAD_AUTO_TIMEOUT_MS so a socket that accepts but never
# answers cannot hang this check.
e2e_automation_up() {
  NOTE_N_PAD_AUTO_TIMEOUT_MS=5000 node "$REPO/scripts/auto.mjs" \
    '{"id":0,"cmd":"list_windows"}' >/dev/null 2>&1
}
_e2e_automation_down() {
  ! e2e_automation_up
}
# One automation request per node start is slow where starting a process is
# (Windows), so the requests go to one `auto.mjs --repl` kept on descriptors 7
# (requests) and 8 (responses): a coproc on bash 4 or later, a pair of named
# pipes on bash 3.2.
AUTO_PID=
auto_alive() {
  [ -n "$AUTO_PID" ] && kill -0 "$AUTO_PID" 2>/dev/null
}
# Only from the top-level shell: a client started in a subshell ends with it.
auto_start() {
  exec 7>&- 8<&-
  if [ "${BASH_VERSINFO[0]}" -ge 4 ]; then
    # A string, so that bash 3.2 never parses the coproc. The coproc's own
    # descriptors are closed once copied, or the client never sees end of file.
    eval 'coproc AUTO_CLIENT { exec node scripts/auto.mjs --repl; }
      exec 7>&"${AUTO_CLIENT[1]}" 8<&"${AUTO_CLIENT[0]}"
      AUTO_PID=$AUTO_CLIENT_PID
      eval "exec ${AUTO_CLIENT[1]}>&- ${AUTO_CLIENT[0]}<&-"'
  else
    local dir
    dir=$(mktemp -d "$OUT/auto.XXXXXX")
    mkfifo "$dir/in" "$dir/out"
    # Opened in the same order on both sides; the open descriptors keep the
    # pipes after the directory is gone. node on macOS never sees end of file
    # on a named pipe, so cat hands it a plain pipe.
    cat <"$dir/in" 7>&- 8<&- | node scripts/auto.mjs --repl >"$dir/out" 7>&- 8<&- &
    AUTO_PID=$!
    exec 7>"$dir/in" 8<"$dir/out"
    rm -rf "$dir"
  fi
}
# Most requests come from subshells (`evl` is a pipeline), so the top-level
# shell starts the client where it can: in `auto` and after each launch.
auto_ensure() {
  if [ "$BASH_SUBSHELL" -eq 0 ] && ! auto_alive; then
    auto_start
  fi
}
auto_stop() {
  exec 7>&- 8<&-
  if [ -n "$AUTO_PID" ]; then
    wait "$AUTO_PID" 2>/dev/null
    AUTO_PID=
  fi
  return 0
}
auto() {
  local line
  auto_ensure
  if ! auto_alive || ! (trap '' PIPE; printf '%s\n' "$1" >&7) 2>/dev/null; then
    node scripts/auto.mjs "$1" </dev/null
    return
  fi
  # End of file: the client ended on this request, which may have reached the
  # app, so it is not sent again.
  IFS= read -r line <&8 || return 1
  printf '%s\n' "$line"
}

# Runs the development app in the foreground until it exits. On Windows `tauri dev`
# ends the dev server by parent ids alone and can stop unrelated processes (tauri-apps/tauri#16707),
# so the server and the app are started without it there.
e2e_run_app() {
  case "$(uname -s)" in
    MINGW64_NT* | MSYS_NT*) ;;
    *)
      npm run tauri dev
      return
      ;;
  esac
  local server pid code
  node scripts/build-cliphelper.mjs || return 1
  node node_modules/vite/bin/vite.js &
  if ! e2e_wait_until 60 _e2e_dev_server_up; then
    echo "FATAL: the dev server never opened port 1420"
    kill "$!" 2>/dev/null
    return 1
  fi
  server="$(e2e_port_listeners 1420)"
  (cd src-tauri && exec cargo run --no-default-features)
  code=$?
  # Only the server started here: a later launch may hold the port by now.
  for pid in $(e2e_port_listeners 1420); do
    case " $(echo $server) " in
      *" $pid "*) _e2e_force_kill_pid "$pid" ;;
    esac
  done
  return "$code"
}
_e2e_dev_server_up() {
  [ -n "$(e2e_port_listeners 1420)" ]
}

# Called by every suite's launch() the moment its readiness loop exits. The loop
# only proves something answered; this proves the app actually holds the port.
# The app's own bind failure goes to its dev log and never to the suite log, so
# a launch onto an occupied port otherwise surfaces as a puzzling failure two
# sections later instead of here. $1 is that dev log.
e2e_require_automation_listener() {
  if [ -n "$(e2e_port_listeners "$E2E_AUTOMATION_PORT")" ]; then
    return 0
  fi
  echo "FATAL: nothing is listening on automation port $E2E_AUTOMATION_PORT after the readiness probe"
  if [ -n "${1:-}" ] && [ -f "${1:-}" ]; then
    echo "--- last 30 lines of $(basename "$1") ---"
    tail -30 "$1"
  fi
  exit 1
}

# Refuse to launch onto anything the previous launch left behind. The
# single-instance plugin makes a second app process defer and exit, so
# "something answers on the automation port" is not proof the app under test is the one
# about to start; and a vite still holding 1420 is the dev server the next
# `tauri dev` silently ends up serving from. Both ports must be free, and the
# app gone, before a launch is allowed. Reclaiming is retried because a
# process can outlive the first SIGTERM by more than the kill helper waits.
_e2e_owned_ports_free() {
  local port
  for port in $E2E_OWNED_PORTS; do
    if [ -n "$(e2e_port_listeners "$port")" ]; then
      return 1
    fi
  done
  return 0
}
e2e_require_clean_slate() {
  local round=0
  while [ "$round" -lt 3 ]; do
    e2e_kill_owned_ports
    # Checked twice, one second apart: a leftover mid-rebind can pass a single
    # free check and still take the port before vite binds it, reopening the
    # window this whole function exists to close.
    if e2e_wait_until 20 e2e_app_gone &&
      e2e_wait_until 20 _e2e_automation_down &&
      e2e_wait_until 10 _e2e_owned_ports_free &&
      { sleep 1; _e2e_owned_ports_free; }; then
      return 0
    fi
    round=$((round + 1))
  done
  echo "FATAL: a previous app instance is still alive; refusing to launch"
  exit 1
}
# The file of <n> lines, each '%010d ' and 36 'x' (47 characters) and an LF, none
# after the last line. Generated once into $OUT/fixture-cache and copied to <dest>.
e2e_lines_fixture() {
  local dest="$1" n="$2"
  local dir="$OUT/fixture-cache"
  local cached="$dir/lines-$n.log"
  mkdir -p "$dir"
  if [ ! -f "$cached" ] || [ "$(file_size "$cached")" != "$((n * 48 - 1))" ]; then
    rm -f "$cached.sha256"
    python3 - "$cached.tmp.$$" "$n" <<'PYEOF'
import sys
path, n = sys.argv[1], int(sys.argv[2])
with open(path, 'w', newline='') as f:
    buf = []
    first = True
    for i in range(1, n + 1):
        buf.append(f'{i:010d} ' + 'x' * 36)
        if len(buf) == 20000 or i == n:
            if not first:
                f.write('\n')
            f.write('\n'.join(buf))
            first = False
            buf = []
PYEOF
    [ $? -eq 0 ] || { rm -f "$cached.tmp.$$"; return 1; }
    mv -f "$cached.tmp.$$" "$cached" || return 1
  fi
  if [ ! -f "$cached.sha256" ]; then
    if command -v sha256sum >/dev/null 2>&1; then
      sha256sum "$cached" | cut -d' ' -f1 >"$cached.sha256"
    else
      shasum -a 256 "$cached" | cut -d' ' -f1 >"$cached.sha256"
    fi
  fi
  cp "$cached" "$dest"
}
# The SHA-256 of the file e2e_lines_fixture made for <n> lines.
e2e_lines_sha() {
  cat "$OUT/fixture-cache/lines-$1.log.sha256"
}