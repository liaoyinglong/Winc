#!/usr/bin/env bash
# Capture the real AppKit project tab strip from a locally built Winc, with no
# access to the user's editor state or projects. Run in a macOS GUI session.
set -euo pipefail
binary=$(cd "$(dirname "${1:-target/debug/winc}")" && pwd)/$(basename "${1:-target/debug/winc}")
out=${2:-native-tabs-screenshots}
mkdir -p "$out"
out=$(cd "$out" && pwd)
scratch=$(mktemp -d)
pid=
cleanup() {
  if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  rm -rf "$scratch"
}
trap cleanup EXIT
[[ "$(uname -s)" == Darwin ]] || { echo "Native tab screenshots require macOS" >&2; exit 1; }
[[ -x "$binary" ]] || { echo "Build Winc first: cargo build -p winc" >&2; exit 1; }
cat > "$scratch/window.swift" <<'SWIFT'
import CoreGraphics
import Foundation

guard CommandLine.arguments.count == 2,
      let pid = Int(CommandLine.arguments[1]),
      let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
    exit(1)
}
let matches = windows.compactMap { window -> (Int, Double)? in
    guard (window[kCGWindowOwnerPID as String] as? Int) == pid,
          (window[kCGWindowLayer as String] as? Int) == 0,
          let id = window[kCGWindowNumber as String] as? Int,
          let bounds = window[kCGWindowBounds as String] as? [String: Any],
          let width = bounds["Width"] as? Double,
          let height = bounds["Height"] as? Double,
          width >= 500, height >= 300 else { return nil }
    return (id, width * height)
}
guard let window = matches.max(by: { $0.1 < $1.1 }) else { exit(1) }
print(window.0)
SWIFT
swiftc "$scratch/window.swift" -o "$scratch/find-window"
for selected in Alpha Beta; do
  home="$scratch/$selected"
  data="$home/Library/Application Support/winc"
  mkdir -p "$data"
  python3 - "$home" "$selected" <<'PY'
import json, pathlib, sys
home = pathlib.Path(sys.argv[1])
selected = sys.argv[2]
data = home / "Library/Application Support/winc"
projects = []
sessions = []
for name in ("Alpha", "Beta", "Gamma"):
    folder = home / "projects" / name
    folder.mkdir(parents=True)
    filename = folder / (name.lower() + ".ts")
    filename.write_text(f"// {name} workspace — each project keeps its own editor state.\n\nexport const project = '{name}';\n\nexport function greet(name: string) {{\n  return `Hello, ${{name}}!`;\n}}\n")
    projects.append(str(folder))
    sessions.append({"folder": str(folder), "files": [str(filename)], "active": 0})
last = next(path for path in projects if pathlib.Path(path).name == selected)
state = {
    "last": last, "otherWindows": [p for p in projects if p != last],
    "sessions": sessions, "tabGroups": [projects], "setupPending": False,
}
(data / "state.json").write_text(json.dumps(state))
(data / "config.json").write_text(json.dumps({"editor": {"restoreFolder": True}}))
PY
  HOME="$home" "$binary" --new-instance > "$out/$selected.log" 2>&1 &
  pid=$!
  # Wait for an actual onscreen window and give native layout time to settle.
  # The persisted demo group is checked immediately before capture.
  id=""
  for _ in {1..40}; do
    kill -0 "$pid" 2>/dev/null || { cat "$out/$selected.log"; exit 1; }
    id=$("$scratch/find-window" "$pid" 2>/dev/null || true)
    [[ -n "$id" ]] && break
    sleep 1
  done
  [[ -n "$id" ]] || { echo "No visible Winc window; a macOS desktop session is required." >&2; exit 1; }
  sleep 5
  id=$("$scratch/find-window" "$pid")
  python3 - "$data/state.json" <<'PY_CHECK'
import json, pathlib, sys
state = json.loads(pathlib.Path(sys.argv[1]).read_text())
groups = [[pathlib.Path(p).name for p in group] for group in state.get("tabGroups", [])]
assert ["Alpha", "Beta", "Gamma"] in groups, f"Native tab group was not preserved: {groups}"
PY_CHECK
  screencapture -x -o -l "$id" "$out/native-tabs-$selected.png"
  sips -g pixelWidth -g pixelHeight "$out/native-tabs-$selected.png"
  # The artifact must be a real nonempty image. No simulated fallback.
  [[ -s "$out/native-tabs-$selected.png" ]]
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  pid=
done
