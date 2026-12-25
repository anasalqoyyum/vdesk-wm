# Windows validation

Test machine on December 25, 2026: Windows 11 x64 build 26300.10251, a 2560 by 1440 primary screen and a 1080 by 1920 portrait screen to its left. Tests used separate Win32 processes with disposable top-level windows. The daemon tests excluded all other applications.

## Reproduce

Run these checks on a Windows desktop with no other instance running and launch at login disabled. Use PowerShell 7. The daemon test changes focus, briefly registers a startup value, and removes it. It uses a temporary profile under the build directory. The native probe switches the entire session to a temporary desktop and back. Do not interact with the temporary desktop during the test.

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --release --locked --bins --examples
.\target\release\examples\probe.exe
.\target\release\examples\probe.exe native
pwsh -NoProfile -File examples/check.ps1 -Border
pwsh -NoProfile -File examples/check.ps1
pwsh -NoProfile -File examples/check.ps1 -Native
```

## Findings

Cross-process DWM cloaking returned access denied, HRESULT `0x80070005`, on both monitors. The daemon uses `ShowWindowAsync` with `SW_HIDE` and `SW_SHOWNA`. The probe observed the visibility bit change, verified minimized and maximized state, skipped an unmarked hidden window and recovered a marked window after its controller aborted. The daemon test also killed the actual manager and invoked the standalone recovery command.

The native probe enumerated desktops, created one, moved a window, switched desktops, moved it back and removed the temporary desktop. It verified creation, membership, switch and destruction events, the original GUID and the original desktop count. The switch call and GUID observation took 4.73 ms in one run. Windows continued its own visual transition.

Release build observations with three test windows follow. The CLI measurement includes process startup, IPC and PowerShell JSON parsing. It excludes compositor presentation. The visibility probe used 50 hide and restore cycles per display. The CLI test alternated workspaces 20 times on display 1.

| Measurement | Observed |
| --- | --- |
| Hide and restore on the first display | 2.83 ms median, 3.54 ms p95 |
| Hide and restore on the second display | 2.73 ms median, 3.92 ms p95 |
| Per-monitor workspace command | 22.60 ms median, 24.34 ms p95 |
| Animated 40 px resize, first observation of target | 120 ms per-monitor, 114 ms native |
| Working set | 13.6 MB per-monitor, 21.3 MB native |
| Process CPU time over three idle seconds | No measurable increase in either run |

Short samples cannot establish long-term idle cost or gaming performance. Both daemon runs checked actual frame gaps, a resize with an intermediate frame, swaps, focus cycling, hotkey release and re-registration, automatic and manual Game Mode, single-instance enforcement, tray changes, startup registration and invalid config rollback. The per-monitor test also covered floating, fullscreen state, workspace migration, focus on reveal, display isolation and shutdown restoration.

## Active border

Four layered windows with per-pixel alpha surround the focused window. The top and bottom ones contain the corners. No overlay covers the client area. Each keeps its bitmap and draws again only when its size, corner radius or color changes. A move changes only the window positions.

`check.ps1 -Border` runs only the overlay checks. It changes the focus and resizes, swaps and toggles fullscreen on its own windows. It does not switch workspaces, use the tray or change the Run key. It checks these points at 96 DPI.

* The four parts surround the DWM frame on both displays after a focus change, a resize, a swap and fullscreen.
* Default, small and square corners produce radii of 8, 4 and 0 pixels. Both contours of a round corner contain partial pixels. Straight and square edges have the exact configured color.
* The parts are topmost, let clicks through and do not take the focus. They are hidden in fullscreen and Game Mode.

Unit tests cover coverage, symmetry, premultiplied color and geometry from 96 to 192 DPI. Overlays on a scaled display remain untested.

In a separate measurement at 2560 by 1440, resizing one overlay of the full window size took 5.4 ms median. Updating the four parts took 0.76 ms. The parts update one after another, so a frame during a resize can show one edge at its previous position.

## Reliability scenarios

[examples/reliability.rs](examples/reliability.rs) drives a debug build of the daemon with disposable windows, a temporary profile and rules that ignore every other application. Debug builds accept two test variables. `VDESK_WM_TEST_MONITORS` names a JSON file with simulated displays. `VDESK_WM_TEST_ABORT` ends the daemon at a numbered hide or reveal step. Release builds contain neither. The program stops if another tiling manager runs. It changes the focus, so do not use the desktop during the 75 second run.

```powershell
cargo build --locked --bins --examples
.\target\debug\examples\reliability.exe
.\target\debug\examples\reliability.exe hung
.\target\debug\examples\reliability.exe lifecycle spaces
```

The default run skips `crash` and `desktop`. Both coincided with Explorer crashes on the test machine. Run those scenarios only in a disposable Windows VM. Inside the VM, set `$env:VDESK_WM_ISOLATED_DESKTOP = '1'` and pass the scenario name explicitly. This flag acknowledges the risk. It does not isolate the process. The `desktop` scenario may create a temporary virtual desktop without switching to it.

| Scenario | Observed on December 25, 2026 |
| --- | --- |
| `crash` | The daemon ended at each of 36 steps during four rapid switches. Startup recovery and `recover` alternated. Normal, minimized and maximized windows returned with their state. App-hidden and app-cloaked windows were left alone. A window that did not respond was named by `quit`, `recover` and `status`, then returned. |
| `reuse` | A destroyed window lost its marker. Windows returned the same handle slot 2000 times without one. An identical handle value did not occur in an earlier run of 105,396 windows. |
| `hung` | A client stalled for 7 s inside `WM_WINDOWPOSCHANGING`. Other clients kept working and the stalled client was placed after it answered. |
| `removal` | A simulated display disappeared with active, inactive, minimized, floating and fullscreen windows, during Game Mode and before a switch. It returned in another order. Shutdown and `recover` also ran without it. |
| `lifecycle` | Focused insertion, sibling promotion, reinsertion, manual maximize, a 900 ms startup restore, fixed-size windows, title rules and a workspace too small for its clients. |
| `spaces` | Independent trees, both follow settings, moves of tiled and floating windows, focus and ratios after returning, explicit monitors and a locked foreground. |
| `controls` | Shortcut conflicts with the CLI as fallback, a rejected config while windows were hidden, focus across both displays, width steps on both sides of a split, and close requests that were accepted, refused or stalled. |
| `offscreen` | `recover` brought normal and maximized windows back from outside the real displays. Windows itself corrected the minimized window during setup. |

Response times while one client was stalled, measured from the test program over the named pipe. The hotkey rows post `WM_HOTKEY` to the daemon and wait for the window to change visibility.

| Command | Longest observed |
| --- | --- |
| Resize next to the stalled client | 4 ms |
| `status` | 28 ms |
| Hotkey switch and return | 6 ms and 27 ms |
| Workspace switch and return | 28 ms and 18 ms |
| First command after four clients stall together | 116 ms |
| `quit` with a hidden stalled window, including process exit | 549 ms |

Several stalled clients add up to 60 ms of waiting per refresh for minimum sizes and up to 60 ms for reveals. Shutdown waits up to 500 ms.

## Explorer crashes during testing

Explorer crashed at 14:20:04 in `CoreMessaging.dll` with exception `0xc000027b`. The first `crash` run had started 13 seconds earlier while another tiling manager was running. The results in the table above were first collected without Explorer.

With Explorer restored and Astur stopped, the `desktop` scenario returned `WindowNotFound` once and passed once. During a repeat at 14:34:42, Explorer crashed in `Taskbar.View.dll` with exception `0xc0000409` and the desktop query lost its COM connection. Neither crash has a confirmed cause.

Both release runs of `check.ps1` passed with Explorer running, including the tray checks. After the second shell restart, `lifecycle` and `spaces` also passed with Explorer running.

## Remaining checks

Treat per-monitor mode as experimental. These checks are open.

* **Shell stability.** Investigate the two crashes in isolation. Repeat shell-cloaked window recovery, forced termination, handle reuse, hung clients, display removal and off-screen recovery with Explorer running in a disposable VM.
* **Real applications.** Taskbar entries, Alt+Tab and rendering for a browser, Electron, a UWP app and a game on two displays. Transient shell windows and rules against real apps.
* **Real displays.** Physical disconnect and reconnect, different scaling, and Explorer restart. The simulation cannot show how Windows moves windows by itself.
* **Elevated windows.** The daemon skips processes it cannot query or that are elevated. No elevated window was tested because that needs a UAC prompt.
* **Physical hotkeys.** The latency test posts the message and does not press keys.
* **Daily window management.** Unit tests cover the logic of milestone 2, and the `controls` scenario covers part of it in a running daemon. Mouse input, held keys and program launches have not been tested. The next section lists the open checks.

### Daily window management

Unit tests cover shortcut parsing, duplicate bindings, repeat defaults, launch arguments, direction choice in nested and uneven trees, display adjacency with negative and offset coordinates, split limits, repeated resizing, edge drags, animation overrides and the mouse button state machine. They use rectangles and do not create windows.

The `controls` scenario reserves shortcuts in the test process and covers conflicts, a rejected config while windows are hidden, cross-display focus, width steps and close requests. These checks need a person at the desktop.

* Hold Alt+= and Alt+- on both sides of a split, and with an application that rounds its size to character cells.
* Drag edges and corners with the mouse. Press Escape during a drag. Pause and enter Game Mode during a drag. Repeat on displays with different scaling.
* Move and resize tiled and floating windows with both gestures, including across displays. Check that releasing Alt opens no menu, that Alt+click works in an editor, and that the window under the pointer gets the focus.
* Lock the session or open a UAC prompt during a gesture. The gesture must end.
* Measure drag latency, and idle CPU with gestures enabled and disabled.
* Close an application with unsaved work and cancel its prompt. Try an elevated window.
* Launch Windows Terminal and a missing program from shortcuts. Check that the new window gets the focus.
* Use every tray command. Restart Explorer. Sign in with startup enabled, then disabled.
* Check each animation override with a real browser and terminal.

Recovery cannot infer a new application hide request while the window is already hidden by the manager. An application that calls `SW_HIDE` in the instant between the visibility check and the marker can be shown by recovery.

The program uses a single Cargo package. Platform-independent geometry, border pixels and configuration live in [layout](src/layout.rs), [border](src/border.rs) and [config](src/config.rs). [Manager](src/manager.rs) applies state changes to windows. [Platform](src/platform.rs) handles Win32 placement, overlays and shell integration. [Visibility](src/visibility.rs) owns the recovery marker. [State](src/state.rs) holds workspace membership without system calls. [Screen](src/screen.rs) queries displays and queues window moves. The pinned dependency graph uses permissive licenses. Review the lockfile before distributing binaries and include applicable third-party notices.
