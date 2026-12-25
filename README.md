# vdesk-wm

An experimental tiling window manager for Windows 11 x64. The Rust daemon runs in your user session. It uses Win32 events, a dwindle tree for each monitor and workspace, and a local named pipe. It runs independently of [vdesk-bar](https://github.com/anasalqoyyum/vdesk-bar).

**This is an early build.** The daemon rearranges eligible windows as soon as it starts. Save your work and exit any other tiling manager. The [Windows test report](TESTING.md) covers the checks and remaining risks.

## Build and start

Install stable Rust for the MSVC x64 target and the Visual Studio C++ build tools with a Windows SDK. Run in PowerShell as an ordinary user.

```powershell
cargo build --release --locked
cd target\release
Start-Process .\vdesk-wm.exe
.\vdesk-wmctl.exe doctor
.\vdesk-wmctl.exe clients
.\vdesk-wmctl.exe workspaces
.\vdesk-wmctl.exe quit
```

The daemon creates the default config at `%USERPROFILE%\.config\vdesk-wm\config.json` on first launch. To edit the defaults before starting, run `vdesk-wmctl.exe init-config`. The default `windowRules` list is empty. The manager tiles all eligible windows, including windows already maximized at launch. Minimized, fullscreen and floating windows keep their state. You can still maximize a window after startup.

The daemon has no console, taskbar entry or tray icon by default. Check `startup-error.log` next to the config if startup fails. Quit restores windows hidden by the daemon. Ordinary tiled windows retain their last size and position.

### Emergency recovery

If the daemon crashes while a workspace is hidden, run this command from the release directory.

```powershell
.\vdesk-wmctl.exe recover
```

Recovery requires the daemon to be stopped. Startup runs the same recovery. Each hidden window carries a property with its process ID. Windows discards the property when the window is destroyed. Recovery checks that the PID still matches and leaves unmarked windows alone. The daemon keeps no file of window handles. Workspace assignments last for the daemon session.

A window that does not respond keeps its property and a queued request to show itself. `quit` and `recover` name such windows and return a nonzero exit code. The daemon also writes them to `recovery.log` next to the config. `status` lists them under `unresolved` while the daemon runs. Recovery moves a hidden window to the primary display if no connected display contains it.

### Windows that stop responding

The daemon queues moves on each window's own thread and waits at most 20 ms for an answer from a window, or 60 ms for hidden windows to appear. `status` lists silent windows under `stalled`. They keep their tile, and the daemon places them again once they answer. A window that refuses its size gets three more attempts. The daemon then leaves it alone until its target or its bounds change.

## Workspaces

* `perMonitor` is the default. Each display starts with nine workspaces. The foreground window selects the monitor, with the cursor as a fallback. Use `--monitor 2` to select the second display in `monitors`. A switch hides outgoing windows with `ShowWindowAsync` and restores incoming windows without minimizing them. Other displays keep their own active workspace. After a switch to an empty workspace, commands stay on that display until another window gets the focus.
* `native` uses real Windows virtual desktops through winvd 0.0.49. Windows switches every display together. Desktop GUIDs identify the trees. Windows controls the transition. The daemon suspends placement if it cannot resolve desktop membership. This mode requires Windows 11 build 26100.2605 or later. Windows updates can break the undocumented COM interfaces.

Set `workspaces.mode` and restart the daemon to change modes. Native mode uses the existing Windows desktop count. Creating or removing a native workspace changes your Windows desktops. Removing one moves its windows to the first other desktop. Per-monitor removal accepts only the last empty, inactive workspace. Numbers start at 1. Creation is capped at 64. Set `createOnDemand` to false to prevent a shortcut from creating missing workspaces. Set `followMovedWindow` to true to switch after moving a window.

When a display disconnects, its windows move to the primary display. The visible workspace joins the visible workspace there. Hidden workspaces keep their number and stay hidden. An empty destination workspace takes over the split ratios. Windows stay on the primary display after a reconnect. The daemon identifies displays by device path, so a new display order does not mix up their workspaces. During Game Mode or pause, the move happens on resume.

## Controls

| Default shortcut | Command |
| --- | --- |
| Alt+1 through Alt+9 | `workspace N` |
| Alt+Shift+1 through Alt+Shift+9 | `movetoworkspace N` |
| Alt+Shift+J or K | `focusnext` or `focusprev` |
| Alt+H, J, K, L | `movefocus left`, `down`, `up`, `right` |
| Alt+Q | `closewindow` |
| Alt+= or Alt+- | `resizewindow width 50` or `width -50` |
| Alt+Shift+= or Alt+Shift+- | `resizewindow height 50` or `height -50` |
| Alt+Shift+arrow | `swapwindow DIRECTION` |
| Alt+Ctrl+Left or Right | `focusmonitor DIRECTION` |
| Alt+Ctrl+Shift+Left or Right | `movetomonitor DIRECTION` |
| Alt+F | `togglefloating` |
| Alt+Shift+P | `game-mode toggle` |
| Alt+left drag | Move a window |
| Alt+right drag | Resize a window |

`keybindings` replaces the default map. Keep a binding for `game-mode toggle`. The daemon adds the number shortcuts unless `workspaceShortcuts` is false. An explicit mapping for the same key takes precedence. An existing config file contains its own map, so new default shortcuts do not appear in it. Add them by hand.

A pause or Game Mode releases every shortcut except `game-mode toggle`, `game-mode off` and `resume`. `status` lists shortcuts that another program holds under `hotkeyConflicts`. `resumeShortcut` is false if no resume shortcut is registered. The CLI works in that case, with or without the tray. `reload` and each resume register the shortcuts again. `shortcutError` holds the error of the last shortcut and clears when you press the next one.

### Shortcut syntax

Join `Alt`, `Ctrl`, `Shift` and `Win` with one key, such as `Alt+Shift+H`. Keys are letters, digits, `F1` to `F24`, `Left`, `Right`, `Up`, `Down`, `Space`, `Enter` and these punctuation keys.

| Key | Name |
| --- | --- |
| `=` | `Equal` |
| `-` | `Minus` |
| `[` | `LeftBracket` |
| `]` | `RightBracket` |
| `;` | `Semicolon` |

The symbol and the name mean the same key. Two spellings of one shortcut are rejected as duplicates. Write Shift explicitly. `Alt+Shift+=` is valid, and `Alt++` or `Alt+Plus` is rejected. Brackets and the semicolon refer to the Windows key codes that a US layout uses for them.

Holding a `resizewindow` shortcut repeats it. Other commands run once per press. Set `repeat` to change that for one binding.

```json
"Alt+[": { "command": "resizewindow left 20", "repeat": false }
```

### Launch programs

Bind a program with `launch` and pass each argument as its own string. No program is bound by default.

```json
"Alt+Enter": { "launch": "wt.exe", "args": ["-d", "C:\\My Files"] }
```

`launch` takes a file name that Windows can find or an absolute path. The program starts in your user folder with your rights. The daemon does not use a shell and rejects `.bat` and `.cmd` files, because Windows runs those through `cmd.exe`. A failed launch appears in `shortcutError`. The CLI and the named pipe cannot launch programs.

### Directional focus

`movefocus` picks the nearest window in the direction on the current display. If there is none, it continues on the adjacent display and picks the nearest window of the active workspace there. The focus stays if that workspace has no window. Set `focus.crossMonitor` to false to stop at the display edge. From an empty workspace, `movefocus` starts at the display itself.

### Mouse gestures

Hold Alt and drag with the left button to move a window, or with the right button to resize it. Floating windows follow the pointer. A tile dropped on another tile swaps with it. A tile dropped on another display joins the active workspace there. Dropped anywhere else, it returns to its slot. Resizing moves the edges nearest to the pointer. A tile without a split on that side moves the opposite edge. Press Escape to cancel.

An Alt+click without movement still reaches the application, when you release the button. Maximized, fullscreen and ignored windows receive all mouse input. A pause or Game Mode removes the mouse hook.

```powershell
.\vdesk-wmctl.exe dispatch workspace 3 --monitor 1
.\vdesk-wmctl.exe dispatch movetoworkspace 2
.\vdesk-wmctl.exe workspace create
.\vdesk-wmctl.exe workspace remove 10
.\vdesk-wmctl.exe dispatch movewindow right
.\vdesk-wmctl.exe dispatch resizewindow right 40
.\vdesk-wmctl.exe dispatch resizewindow width -50
.\vdesk-wmctl.exe dispatch closewindow
.\vdesk-wmctl.exe dispatch togglesplit
.\vdesk-wmctl.exe dispatch fullscreen
.\vdesk-wmctl.exe game-mode on
.\vdesk-wmctl.exe game-mode status
.\vdesk-wmctl.exe game-mode off
.\vdesk-wmctl.exe pause
.\vdesk-wmctl.exe resume
.\vdesk-wmctl.exe reload
.\vdesk-wmctl.exe status
.\vdesk-wmctl.exe subscribe
```

`dispatch` is optional. Window commands apply to the foreground client. A terminal can itself be that client. Positive resize distances expand the selected edge in pixels. Negative distances shrink it. `width` and `height` move the nearest split on either side of the window. A resize stops where a tile would get smaller than its minimum size, and a command that cannot move anything returns an error. Floating windows change size directly and stay inside the work area.

Dragging the edge or corner of a tile with the ordinary Windows controls updates the same splits when you release it. Edges at the border of the workspace have no split, so they return.

`closewindow` sends a normal close request. The application can show a save prompt or refuse. The tile stays until the window is gone. The daemon never ends a process.

Fullscreen uses the monitor rectangle and keeps application chrome. It does not enter an application's exclusive display mode. There is no borderless option. The daemon would have to change the window style of another process, and a crash would leave that style behind.

## Configuration

Edit `%USERPROFILE%\.config\vdesk-wm\config.json`. The daemon watches the directory, validates changes and keeps the last valid configuration on errors. `status` reports the error.

* `layout` uses `dwindle`. Gaps accept 0 to 256 physical pixels. The default ratio is 0.5. Set `preserveSplit` to false to recompute orientations when the available rectangle changes.
* `animations` defaults to 120 ms with `easeOutCubic`. Set `enabled` to false to disable it. Workspace changes cancel pending animation frames. Override `enabled` or `durationMs` for one operation with `insert`, `remove`, `move`, `swap`, `resize` or `float`. Missing values come from the defaults. Minimizing, maximizing and fullscreen count as `remove`, and the return as `insert`. Mouse gestures resize without animation. This example stops the animation of keyboard resizing only.

  ```json
  "animations": { "durationMs": 120, "resize": { "enabled": false } }
  ```
* `focus.crossMonitor` lets `movefocus` continue on the adjacent display. It defaults to true.
* `gestures` has `enabled`, `modifier`, `moveButton` and `resizeButton`. The modifier accepts combinations such as `Ctrl+Alt` and must match exactly. Buttons are `left`, `right`, `middle` and `none`. The mouse hook exists only while gestures are enabled and management is active.
* `border` uses a click-through overlay with antialiased, DPI-scaled Windows 11 corners. It uses the window's DWM corner preference and estimates the default radius at 8 DIP. The default width is 2 DIP and the color is `#7AA2F7`.
* `windowRules` uses the first matching rule. All specified fields must match exactly, ignoring ASCII case. Fields are `exe`, `path`, `class` and `title`. Omitted fields match anything. Actions are `ignore`, `float` and `tile`. Unmatched eligible windows tile. Shell exclusions, elevation checks, configured games and fixed-size constraints take priority.
* `gameMode.executables` accepts file names or full paths. Listed games always stay out of tiling. Set `autoDetect` to true to suspend management while a listed game has focus. Set `detectFullscreen` to true for a foreground fullscreen heuristic. Manual Game Mode, automatic detection and pause are independent. Resume clears pause. Game Mode off clears manual Game Mode.
* `showTrayIcon` enables the menu. `launchAtLogin` registers the executable under the current user's Windows Run key. Both default to false.

## IPC and bar support

The CLI sends one newline-delimited JSON request per connection to `\\.\pipe\vdesk-wm-<logon SID suffix>`. The pipe ACL grants access to the current logon SID and rejects remote clients. See [the protocol implementation](src/ipc.rs) for name construction and command validation.

```json
{"command":"workspace 3","monitor":1}
```

The server replies with an `Ok` value or an `Err` message. The CLI prints the value as JSON and returns a nonzero exit code on failure. `subscribe` sends a complete workspace snapshot on connection and on changes. Snapshots include display name, device path as `display`, work area, number, ID, label, active state and occupancy. Slow subscribers can disconnect and should resubscribe.

Native mode shares Windows desktops with vdesk-bar. A per-monitor bar provider is still pending. The daemon has no bar dependency.

## License

MIT. See [LICENSE](LICENSE).
