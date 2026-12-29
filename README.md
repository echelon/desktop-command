# Desktop Command

A macOS switcher for apps, windows, browser tabs, terminals and tmux panes across Spaces. An Axum server collects the inventory. Two GPUI clients share that inventory over a private Unix socket. The second client briefly lists apps when you change Spaces. No AI service is involved.

## Start

Use a recent Rust toolchain and full Xcode with the Metal compiler. Built and tested on Apple Silicon with macOS 15.6. ScreenCaptureKit screenshots require macOS 14 or newer. Use tmux if you want pane discovery.

```sh
make run
```

Press **Control–Option–Space** to summon or hide Desktop Command. The switcher starts hidden. Click the desktop name in the top right to see permission notices and shortcuts.

- Type a few letters, such as `chr prj`, to search across fields. Each word matches within a single field. Try `Desktop 3`, a hostname, a command or a directory.
- Press **Return**, double-click a row or click **Focus** to switch. The panel stays above the destination and hands keyboard input to it. The footer confirms the focused item after the server observes it. Click the search bar to type in the panel again. Drag it to move the panel.
- To clean up, mark rows with **Control–Space** or the checkboxes. **Command–Delete** opens a review of all marked items, including marks from other views. Without marks it reviews the current row. Confirm with **Command–Return** or cancel with **Escape**.
- Normal quit allows applications to show save prompts. **Switch to force quit** is available only when every reviewed item is an app. Force quit discards unsaved work. Closing terminals and killing tmux panes can stop running jobs.

Stop all three processes with **Control–C** in the launching terminal or **Command–Q** while the switcher has keyboard focus. The launcher does not install a login item. To change the shortcut, set `DESKTOP_COMMAND_HOTKEY` before starting.

```sh
DESKTOP_COMMAND_HOTKEY='Control+Shift+Space' make run
make build                          # release executables under target/release
./scripts/run.sh                    # launch the existing release build
./scripts/run.sh --no-capture       # skip new previews and hide cached ones
./scripts/run.sh --no-automation    # skip scripted app collectors
```

## Views and shortcuts

| Keys | Result |
| --- | --- |
| ↑ / ↓, Page Up / Page Down | Move through the results |
| Tab / Shift–Tab | Cycle through views |
| ⌘1 / ⌘2 | Recent or least recently used. Unobserved items sort first in the latter |
| ⌘3 / ⌘4 | Current Space or running apps |
| ⌘5 | Tabs. Filter by browser using the buttons above the results |
| ⌘6 | Terminals and tmux panes. Search for a pane number such as `%12` |
| ⌘7 | Duplicate candidates grouped by URL, terminal command and directory, or same-app window title |
| ⌘8 | Related to the current row, ranked by hostname, working directory, shared words, app and Space |
| ⌘9 | Trail of recently departed contexts that are still open |
| ⌘A | Mark all closable results in the current filter |
| ⌘R | Fetch a fresh inventory. Opening the switcher also fetches it |
| Escape | Cancel review, clear marks, clear the query, then dismiss |

The list stays stable while you browse. Focusing updates the observed state and desktop without reordering the list. Use ⌘R to incorporate newly opened or closed contexts. URL duplicate matching ignores fragments and preserves query strings. Nothing closes automatically.

## Permissions and coverage

The server can run without optional permissions. macOS may assign permissions to the app that launched the executable. Check **System Settings → Privacy & Security** if the inventory is incomplete. Restart the launcher after granting access.

| Source | What it provides |
| --- | --- |
| AppKit and WindowServer | Regular running apps, even with no windows, and other owners of normal windows. Includes minimized and multi-Space windows. Small utility surfaces and background daemons are excluded. |
| Screen & System Audio Recording | Window titles and scaled window images. Run `make screen-access` to request this permission. |
| Accessibility | Raise or close a specific window by its WindowServer ID. App activation and normal quit also work independently of these controls. |
| Automation | Chrome tab IDs, titles, active tabs and URLs. Includes adapters for Safari, Chromium, Brave, Edge and Vivaldi, subject to their scripting support. Safari actions recheck window, tab position and URL. |
| Ghostty, Terminal and iTerm2 | Scriptable terminal surfaces. Ghostty exposes a stable terminal ID, TTY, working directory and foreground process. Available metadata varies by app and version. |
| tmux | All panes on owned server sockets, including detached sessions. Focus requires a matching attached terminal TTY. The server checks the server PID, pane PID, window and client, selects the pane, then raises the terminal. Set `DESKTOP_COMMAND_TMUX_SOCKETS` to extra colon-separated socket paths for custom servers. |
| Firefox | With Accessibility, Focus and Close use Firefox’s live tab strip. The server reads titles and URLs from the active profile’s recovery file, which can lag behind new tabs and excludes private windows. The optional extension supplies live tab IDs and background previews. |

### Browser tab controls

Press **⌘5**, choose a browser, then select a tab. **Focus** brings the tab and its window forward. **Close** opens the normal confirmation view. Mark several tabs to close them together. Chrome uses Automation and restores a minimized window on focus.

Firefox works without an extension when Accessibility is enabled. The server checks the window number and the live tab control before acting. It never clicks a saved tab position or sends a window-wide close shortcut. When macOS hides the tab strip on another Space, an explicit Focus or Close request can switch to that Space through Firefox’s Window menu. Collection never switches Spaces.

If a Firefox window title is ambiguous, switch to its Space and refresh with **⌘R**. Use the extension for tabs with the same title and different URLs in one window, hidden controls, or localized Window and Close labels that the native adapter cannot match.

### Optional Firefox extension

1. Run `make firefox-host`. This registers the local native messaging host under `~/Library/Application Support/Mozilla/NativeMessagingHosts/`. Re-run it if you move the workspace or remove the build directory.
2. With Desktop Command running, open `about:debugging#/runtime/this-firefox`, choose **Load Temporary Add-on**, then select [firefox/manifest.json](firefox/manifest.json).
3. Open **Tabs** and refresh. Desktop Command uses the extension automatically when it connects. Repeat the temporary add-on step after restarting Firefox.

The extension uses browser tab IDs scoped to its profile and checks the URL again before focusing or closing. Its site permission is for tab screenshots. It skips private windows and discarded tabs during preview collection.

## How tracking works

- A lightweight check detects app and Space changes. A full inventory normally runs every 2.4 seconds, on switches and when a background collector finishes. Idle scans slow to roughly 12 seconds. The label waits for a Space change over a long-running request and fades out without taking clicks or keyboard focus.
- Automation, tmux, Firefox recovery reads and screenshots each use a bounded worker. Browser queries use bulk property reads where available. Foreground Automation scans are spaced about four seconds apart and background scans about 35 seconds. tmux scans normally run every five seconds.
- ScreenCaptureKit requests one window at a time, at most once per three seconds, bounded to 560 × 360 pixels. Missing previews take priority. Capture pauses after 45 seconds of inactivity. The Firefox extension separately takes at most one small tab image every five seconds, subject to server policy. No tab is selected or reloaded for capture.
- Window previews are also associated with the selected browser tab or terminal surface when identifiable. A pane preview shows the enclosing window. An unseen background Chrome or Safari tab may have no image until selected. The GPUI list renders only visible rows and retains up to 32 decoded previews.
- **Last focused** records entering focus. **Last used** is estimated from focus changes, aggregate system input timing and Firefox's last-accessed field. **Last visible** uses macOS on-screen status and selection, which can include covered windows. **Last change** covers observed metadata changes and tmux window activity. Input contents and terminal scrollback are never collected.
- Space IDs and membership use private SkyLight APIs adapted from `mac-spaces-labels`. Browser windows are associated by process, title and bounds. Ambiguous matches can leave an item without a Space. This works alongside Mission Control and does not replace it.

## Local data and protocol

The server owns `/tmp/desktop-command-<uid>/` with directory mode 0700. It stores `api.sock`, `state.json`, an instance lock and `previews/`. State is checkpointed about every 20 seconds and at graceful shutdown. The history holds up to 150 switches. A periodic sweep removes unreferenced previews and targets a 96 MiB cache. The OS can clear temporary data.

**Private content can appear in titles, full URLs, directory names and screenshots.** Window capture can include content excluded from a browser's tab API. Processes running as your user can read this data and use the control socket. Stop the processes and remove this specific temporary directory to erase the cache.

| Route | Purpose |
| --- | --- |
| `GET /v1/snapshot` | Inventory, parent IDs, Space membership, timestamps in Unix milliseconds, preview filenames, switch history and notices |
| `GET /v1/space?after=<id>` | Wait for a different Space, with a 25-second timeout. Use zero for the initial value |
| `POST /v1/action` | Typed focus, close or force-quit request by live ID. The switcher provides the user confirmation |
| `POST /v1/firefox` | Native bridge inventory, preview, request and acknowledgement exchange |

Both clients use [command-core](crates/core/src/lib.rs). The server binds no TCP port. To inspect just the counts while it runs, use the following command.

```sh
curl -fsS --unix-socket "/tmp/desktop-command-$(id -u)/api.sock" http://localhost/v1/snapshot |
  python3 -c 'import collections,json,sys; s=json.load(sys.stdin); print(len(s["spaces"]), "Spaces", collections.Counter(i["kind"] for i in s["items"]))'
```

Run `make check` for the Rust release tests, formatting, Clippy and the Node-based Firefox adapter test. The tests use synthetic targets. To time local indexing and fuzzy queries over 1,000 synthetic tabs, run `cargo test --release -p command-core thousand_tab_search -- --nocapture`.
