English · [简体中文](README.zh-CN.md) · [改进汇总](docs/changes.zh-CN.md) · [Windows x64 portable ZIP](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Windows-x64.zip) · [Release notes](docs/release-v50.3.0.md)

# MacDock for Windows · v50.3.0

A native Rust Dock for Windows. Choose when to hide the Dock on the desktop and whether to reveal it at the screen edge during full-screen video, presentations and games. Built with Win32, tiny-skia and Direct3D 11, with glass, hover magnification, media controls, multi-monitor layouts and desktop widgets.

![The real Dock renderer with demo apps and a synthetic backdrop](docs/preview/dock.png)

**[Download Windows x64](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Windows-x64.zip)** · [SHA-256](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Windows-x64.zip.sha256) · [Quick start](docs/quick-start.en.txt) · [使用说明](docs/quick-start.zh-CN.txt) · [Test report in Chinese](docs/QA.zh-CN.md)

Quit older versions, extract the entire ZIP into a new writable folder, keep `fonts` alongside `macdock.exe` and launch the executable as a regular user. By default MacDock hides the Windows taskbar while running. You can turn this off in **Menu Bar**. Choose **Quit Dock** in the top-left menu or right-click an empty area of the Dock to exit.

Window and rendering tests ran on a private Windows 11 x64 desktop. The Windows 10 22H2 x64 compatibility path still needs testing on real Windows 10 hardware. Binaries are unsigned. Compare the ZIP digest with the release asset before running it.

## Reorder Background Apps

Open Background Apps in the menu bar. Drag an icon across rows and release at the blue outline. The panel stays open. Press Esc or release outside to cancel. A regular click still opens the app and a right-click still shows its menu.

| Pick up Calculator | Drag to the second slot | Release to save |
|:---:|:---:|:---:|
| ![Calculator in row three](docs/preview/tray-before.png) | ![Blue drop outline in row one](docs/preview/tray-drag.png) | ![Calculator in slot two](docs/preview/tray-after.png) |

Identifiable icons keep their order across panel closes, restarts and logins. Offline apps retain a preference without taking up space indefinitely. An app with a changed identity or multiple indistinguishable icons may need to be reordered. The Dock and Windows notification area keep their own orders.

**Leaving a full-screen game** no longer starts MacDock's minimize animation. Only clicking a Dock icon to minimize the active window starts it. Alt+Tab, title-bar buttons, menu commands and automatic minimization no longer trigger it. Click-to-restore and the soft fade into the icon are unchanged.

## Drag apps into place

[Watch the 6-second demo](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Drag.mp4). Hold a visible icon, drag left or right and release at the outlined slot. Pinned apps, unpinned background windows, minimized groups and utility tiles can share the same order. Drag vertically on a side Dock. The saved order follows recognized apps across refreshes and restarts.

This changes only MacDock. Tray-only apps remain in Background Apps. Dropping a pinned icon far outside the Dock still unpins it. Dragging an unpinned icon out cancels the move.

**Background Apps** groups replies during opening. Delayed icons from Steam and Wallpaper Engine can fill reserved, initially inactive cells. Multiple registrations from one main process of either app share one visible menu. Other apps can still show more than one account or service. If an app replies after the two-second reservation, its icon may appear later.

## Make it yours

| Setting | What it does |
|---|---|
| Appearance | Hold Ctrl and scroll over the Dock or drag the size slider. Choose 16–128 logical pixels, 1–3× magnification and 0–24 logical pixels of inset. Long Docks fit the available space. Right-click an app for per-icon controls. |
| Dock | Leave auto-hide and full-screen edge reveal off to keep the Dock visible with ordinary maximized apps. Show or hide left-side music controls and right-side shortcuts independently. Plain wheel events can adjust volume. |
| Menu Bar | Select the Windows mark, Apple or a personal image. Turn on auto-hide to reveal the bar at the top edge of the primary display without moving windows. The background apps panel can also open the Windows notification area for portable apps. When the taskbar is hidden, this makes it available for about 20 seconds. |
| Clock & input | Pick a clock preset or type a pattern such as `yyyy-MM-dd ddd HH:mm:ss`. Preview the result, then press Enter to apply or Esc to cancel. Enable the foreground input method and mode, volume, network speed or battery readings here. |
| Motion | Adjust minimize and restore separately from 0.15 to 1.50 seconds. Existing profiles inherit the original duration for both directions. Reduce Motion takes precedence. |
| Material | Select Glass, Frosted or Solid. Opacity affects the background. Icon reflections are in Appearance. |
| Apps & pins | Hide or restore the Recycle Bin and choose whether to confirm closing or quitting from the Dock. Read Windows pins in order, select across pages, append or confirm replacement. Undo the import while the Settings window is open. Windows pins stay untouched. |
| Desktop | Set widget frost from 0 to 100. Edit notes and tasks with the built-in editor. Ctrl+S saves. |
| General | Choose app grouping or individual windows, current-screen filtering, keyboard shortcuts and optional update checks. |

| Appearance | Import Windows pins |
|:---:|:---:|
| ![Appearance panel](docs/preview/appearance-en.png) | ![Import dialog](docs/preview/pins-en.png) |

| Motion | Custom time preview |
|:---:|:---:|
| ![Motion](docs/preview/motion-en.png) | ![Clock and input](docs/preview/clock-en.png) |

The Dock can alert again when unread counts grow, a newer notification arrives or an app starts another flash sequence. With badges enabled, a request without a count shows a dot. The Dock relies on events exposed by Windows and the app. Search fields supply their caret position to Windows for IME composition and candidates. Mode reporting varies across input methods.

## Switch and organize windows

![Switcher showing the close buttons](docs/preview/switcher.png)

Hold Alt and press Tab. Shift+Tab moves back. Release Alt to activate, or Esc to cancel. With the panel visible, use ×, the middle button, Delete, W or F4 to request a normal close. Apps can still prompt to save. The first window in a group is targeted. Q asks before closing a group.

A dedicated keyboard thread keeps enumeration, icon loading, background capture and animation out of the key callback. Tap and release to switch directly. Hold Alt after pressing Tab to bring up the panel (68 ms delay). The hook tracks the sequence of Alt and Tab independently of drawing. The panel queues commands received while the shell is listing windows. Run `macdock.exe --switcher-status` to check local counters for handled Tabs, visible panels, quick switches and reported Windows switch events. Other switchers, secure desktops and remote sessions can still affect global shortcuts. Turn off Mac-style Alt+Tab under General to restore the Windows shortcut.

If the Windows switcher still appears over an elevated window, open Settings → General → Window switching and enable Support administrator windows. It is off by default. When enabled, the bundled Alt+Tab component requests administrator rights each time MacDock starts. Windows controls whether a prompt appears. If you decline, normal switching remains available. Toggle the option off and on to retry. The component exits when you disable this option, disable Mac-style Alt+Tab or quit MacDock. Keep MacDock itself at normal privilege. It may be unable to close elevated windows.

On first use the app places the bundled Rust component in `%LOCALAPPDATA%\MacDock-StCX\Components`. MacDock compares the file with the bundled bytes before launch and accepts only the process it started. The component sends predefined switcher commands to the normal app. It does not log input or add a service, task or second logon entry. Settings shows its status. In `macdock.exe --switcher-status`, `assist_requested` indicates the preference and `assisted` shows the actual connection. Both executables are unsigned.

The minimize animation tracks the live icon as it moves, scales or bounces. The moving window softens and fades locally as it reaches the icon, then regains detail along the same path when restored. MacDock checks the previous window placement before restoring and avoids sending two restore requests for a single operation.

[Watch the 7-second comparison](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Genie.mp4) · [Zoom in on a single frame](docs/preview/genie.png). The renderer draws a sample window at normal speed and in quarter-speed replay.

![Launchpad and a sample folder](docs/preview/apps-en.png)

Launchpad refreshes installed apps in the background. Right-click to add to My Apps or use + for a portable EXE or shortcut. Drop one app onto another in My Apps, type a folder name and press Enter. Move apps into a folder or drag them back to the My Apps tab. Right-click a folder to rename it, or press Esc to go back. Once customized, Launchpad opens on My Apps and search still covers the entire catalog.

## Stage Manager

**To drag files between windows**, bring the source to the front. Move to the middle of the left edge, Shift-click the destination group, then release Shift. Arrange the windows side by side before dragging the file.

Click an empty patch of wallpaper to put the current group aside. Click again to bring it back. Pause at the middle of the left edge. Scroll and select a thumbnail to switch. Shift-click another group or drag its card out to the right to combine groups. Right-click a multi-window thumbnail to separate a window.

[Download the interactive guide in Chinese](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Guide-zh-CN.html). Open it locally and choose **练习台前调度** to try grouping and restoring sample windows without moving your own.

Enable it in Desktop. Move the pointer to the middle of the left edge to reveal window groups. The optional sidebar gives way to overlapping windows. Landscape previews now use a continuous, public DWM thumbnail. They slide and scale without the private perspective transform. Inaccessible or stale windows fall back to title cards.

If a machine has trouble opening live previews, select **Use icons and titles instead of live previews**. An interrupted first live draw leaves a one-time recovery marker. At the next start MacDock tries to switch to title cards. If the UI is unavailable, quit all copies and run one of these from the extracted directory.

```powershell
# Start Stage Manager with title cards
.\macdock.exe --stage-icons

# Start with Stage Manager disabled
.\macdock.exe --no-stage

# Recover taskbar, animations and parked windows after an abnormal exit
.\macdock.exe --restore
```

## Data and updates

- First launch can import basic preferences such as pins and language from `%APPDATA%\MacDock-Preview-V2\config.json`. The fork uses `%APPDATA%\MacDock-StCX`. Existing notes and tasks stay in their original directory. With both versions closed, review `notes.txt` and `tasks.txt` before copying them.
- Animation snapshots under `%LOCALAPPDATA%\MacDock-StCX\snaps` may contain private content. For support, review `stage-start.log` for build, display scaling and renderer. Avoid sharing full configuration folders, screenshots, app histories, paths or account data.
- Network speed and totals use local physical adapter counters since reset. Public IP lookup contacts ipify.org on demand. Open Background Apps once to refresh the available tray entries. Up to four shortcut icons can include running apps when tray entries are unavailable. Battery reporting depends on the hardware and driver.
- Weather uses Open-Meteo. Web searches open in your browser. Local AI usage tracking and Claude account quota queries are off by default. Account quota requests use existing authorization only after you enable them.
- Automatic update checks are off by default. General can check this fork's stable releases. Download and installation require separate actions. The updater verifies GitHub's asset digest, checks the package layout and runs the new binary's offline self-test. It attempts rollback on replacement failure.

## Build on Windows

Use stable Rust for x64 MSVC, the Visual Studio C++ Build Tools and Windows SDK. The build compiles shaders on Windows.

```powershell
cargo test --locked -- --test-threads=1
.\scripts\build-portable.ps1
```

The script builds the separate component first and includes it in the main executable. A developer build without that step supports normal switching only. The Rust packager writes the ZIP and its checksum to `dist` using the updater's file list. If running the built executable directly, copy `fonts` next to it. Tests involving desktop surfaces, hardware and network access are opt-in.

## Credits

Forked from [Yuniuy/MacDock v49.7.1](https://github.com/Yuniuy/MacDock/tree/4b445d2b7874570b6efb25913cc87c865deb9e97), building on its localization, glass rendering, widget and multi-display work. The original [MacDock](https://github.com/GodrezJr2/MacDock/tree/22c6498d3637e7d3de081573e7df2db1c25d77f4) is by Jayson Christopher Lim. The [MIT license and copyright](LICENSE) are retained. [Inter and its Plate derivatives](fonts/Inter-OFL.txt) and [Source Han Sans CN](fonts/SourceHanSans-OFL.txt) ship with their SIL Open Font Licenses. The screenshots use MacDock's Rust renderer and a fixed set of demo apps on synthetic backgrounds.
