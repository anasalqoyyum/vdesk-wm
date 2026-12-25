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

## Remaining checks

Treat per-monitor mode as experimental. Validate taskbar and Alt+Tab behavior, browser and Electron rendering, UWP, games in each display mode, elevated and hung clients, mixed scaling, display removal, Explorer restart and external Task View changes. Test rapid changes with real applications that manage their own visibility. Windows can deny foreground activation. A client that stops responding during a synchronous position batch can still delay management. Recovery cannot infer a new application hide request while the window is already hidden by the manager.

The program uses a single Cargo package. Platform-independent geometry and configuration live in [layout](src/layout.rs) and [config](src/config.rs). [Manager](src/manager.rs) owns trees and workspace membership. [Platform](src/platform.rs) handles Win32 placement, overlays and shell integration. [Visibility](src/visibility.rs) owns the recovery marker. The pinned dependency graph uses permissive licenses. Review the lockfile before distributing binaries and include applicable third-party notices.
