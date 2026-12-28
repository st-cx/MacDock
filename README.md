# MacDock for Windows · v50.4.8

**English** | [简体中文](./README.zh-CN.md)

Keep favorite apps, running windows, and music controls together in a **glass Dock for Windows**. Drag icons to rearrange them. Click an icon to minimize or restore its window. You can leave the Dock visible on the desktop and keep it out of the way in full-screen games.

**[Download the Windows x64 ZIP](https://github.com/st-cx/MacDock/releases/download/v50.4.8/MacDock-V50.4.8-Windows-x64.zip)** · [SHA-256](https://github.com/st-cx/MacDock/releases/download/v50.4.8/MacDock-V50.4.8-Windows-x64.zip.sha256) · [Reorder apps · 6s](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Drag.mp4) · [Genie animation · 7s](https://github.com/st-cx/MacDock/releases/download/v50.3.0/MacDock-V50.3.0-Genie.mp4)

![MacDock showing hover magnification, music controls on the left and shortcuts on the right, rendered with demo apps](docs/preview/dock.png)

[Quick start](docs/quick-start.en.txt) · [中文指南](docs/quick-start.zh-CN.txt) · [Changes (Chinese)](docs/changes.zh-CN.md) · [Release notes](docs/release-v50.4.8.md) · [Tests and known limits (Chinese)](docs/QA.zh-CN.md)

**New in v50.4.8** · Reverse Show Desktop without continuing the previous fade. Window animations reuse a bounded upload pool across sizes while keeping their original resolution and timing. [Performance and limitations](docs/performance-v50.4.8.zh-CN.md)

## First launch

Window and rendering tests ran on an isolated Windows 11 x64 desktop. The Windows 10 22H2 x64 compatibility path still needs testing on real hardware. The binaries are unsigned. Compare the ZIP's SHA-256 digest with the checksum above before running it.

1. Quit any previous version from the top-left menu. Only one copy can run at a time. If switching versions at login, disable login startup in the old version first.
2. **Extract the entire ZIP into a new writable folder.** Keep `fonts` next to `macdock.exe` and double-click the executable as a standard user.
3. **MacDock hides the Windows taskbar by default.** To keep it visible, turn off **Hide Windows taskbar** in **Settings → Menu Bar**. To start automatically, choose **Open Dock at Login** in the top-left menu.

**To quit and bring back the taskbar**, open the top-left menu or right-click an empty spot on the Dock and choose **Quit Dock**. If the taskbar is still missing after a crash, quit all copies, open PowerShell in the extracted folder and run `.\macdock.exe --restore`.

## Put frequently used icons first

**Menu bar materials**　Choose **Settings → Menu Bar → Menu appearance → Menu background**. Original keeps the existing look. Frosted glass softens the wallpaper colours, Sheer lets the window underneath show through, and Solid follows the system theme. Turn off **Solid bar over maximized windows** to keep the chosen material over maximized apps.

![The four menu bar finishes over light and dark sample wallpapers](docs/preview/menu-materials.png)

**Menu bar.** Open **Background apps**. Drag an icon across rows and release at the blue outline to save. The panel stays open. Press Esc or release outside to cancel. A click still opens the app and a right-click shows its menu.

| Pick up Calculator in row three | Drag to the second slot | Release to save |
|:---:|:---:|:---:|
| ![Calculator in slot fourteen](docs/preview/tray-before.png) | ![Blue outline in slot two](docs/preview/tray-drag.png) | ![Calculator in slot two](docs/preview/tray-after.png) |

**Dock.** Drag left or right, or vertically on a side Dock. Release when the other icons make room. Pins, unpinned windows, minimized groups, recent apps, and the Recycle Bin can share the same order. Dropping a pin far outside the Dock unpins it. Dragging an unpinned app out cancels the move. Tray-only apps stay in **Background apps**.

The two areas save their orders independently and leave the Windows notification area unchanged. Recognized apps return to their positions when you reopen the panel, restart MacDock, or sign in again.

<details>
<summary>Why do some icons appear late or need reordering?</summary>

The panel batches initial replies and reserves empty slots for Steam and Wallpaper Engine for about two seconds. A slot becomes clickable when the icon arrives. Slower apps may appear later. Offline apps retain their preferences without occupying the grid indefinitely.

Multiple entries from the same main process of either app share one menu. Other apps can still show multiple accounts or services. If an upgrade changes the app's identity, or several icons look identical to the system, you may need to reorder them.

</details>

## Move files between windows

1. Enable **Settings → Drag and drop → Choose a window while dragging files**. Drag a file to an app on the Dock. After about 0.8 seconds, move over the preview you want. Hold over an arrow to see more windows.
2. Keep holding the mouse button as the window comes forward. Release inside the application's drop area. Dragging uses a row of previews regardless of your usual hover style.
3. For a temporary split, enable Stage Manager under **Desktop**. Move to the middle of the left edge and Ctrl-click the destination card. Ctrl-click the same card again to undo. Shift-click groups the windows and lets you use Windows Snap.

| Task | Where to look |
|---|---|
| Collect files over several trips | Right-click a Dock gap and choose **File shelf**. Drop local files there, then drag the entire selection out. The shelf holds paths in memory until exit. |
| Drag a recent download out | Drag a file from the Downloads or folder menu. Disable this in **Drag and drop**. |
| Pin an app folder | Right-click a **My Apps** folder in Launchpad. Renames follow the pin. |
| Keep four tray icons handy | In **Background Apps**, choose **Pin to menu bar**, pick up to four, then finish pinning. Search the grid by name or pinyin. |
| Find an open window | Use the switcher's search button, or type `/` and part of a title, pinyin or initials in Spotlight. |
| Play on one monitor | **Dock** can pause effects on the full-screen monitor. Losing focus or minimizing outside the Dock cannot start a Genie minimize. |
| Reduce animation or clutter | Choose simple zoom or follow Windows under **Motion**. Optional overlap hiding supersedes desktop auto-hide. |
| Protect pins | **Drag and drop** offers paging, Shift to unpin, and a context menu action to undo removal. |

[Restoring the desktop and frame times](docs/performance-v50.4.8.zh-CN.md) · [Close behavior and performance](docs/performance-v50.4.4.zh-CN.md) · [Rapid switching and memory tests](docs/performance-v50.4.3.zh-CN.md) · [Comparison with upstream v49.8](docs/performance-v50.4.2.zh-CN.md)

<details>
<summary>Drag and drop settings</summary>

![Preview, file shelf and drag-out options](docs/preview/drag-settings-en.png)

</details>

## Preview an app's windows

Enable **Dock Settings → Window switching → Preview windows on hover**. Open two windows in one app and rest the pointer on its Dock icon for about 0.4 seconds. Click a preview to switch to it. Choose a layout under **Dock Settings → Apps & pins → Window previews**.

| Layout | What you see | How to request a close |
| --- | --- | --- |
| [**Tilted**](docs/preview/preview-tilted.png) (default) | Snapshots rotate with the cards and fill them from the top. Very wide or tall windows may be cropped. | Right-click a card. |
| [**Framed**](docs/preview/preview-framed.png) | Upright previews fit within a border, with a separate title underneath. | Right-click a card. |
| **Row view** | Thumbnails sit side by side with titles above them. Use the wheel or arrows to change pages when space runs out. | Click × or middle-click a preview. |

Both fan styles show up to nine cards. If a preview is available only as a Windows thumbnail that cannot rotate, the whole fan may appear upright for that visit. Your preference stays the same. You can also right-click a Dock icon and choose a window by title. With more than 12 windows and the row picker available, the menu offers **All windows**.

Mission Control and Dock previews can show the last frame Windows retained for a minimized window without restoring it. Protected content or a missing thumbnail and snapshot can leave only an icon or title.

## Switch between windows

**Click a Dock icon.** Only clicking an icon to minimize the active window triggers MacDock's Genie animation. Switching away from a full-screen game, pressing Alt+Tab, using the title bar or a menu, and automatic minimization all skip it. Exclusive full-screen games and anti-cheat environments still need individual testing.

The animation follows the center of the icon as it moves, bounces, or grows, accounting for display scaling and Dock position. Only the area near the icon softens and fades. Clicking again restores detail along the same path, even mid-animation. MacDock checks the previous window placement and saved state before restoring apps such as Chrome to avoid duplicate requests. [Inspect a single frame](docs/preview/genie.png). The seven-second demo above shows the renderer at normal and quarter speed.

**Use the keyboard.** Tap Alt+Tab and release both keys to switch between your last two apps. After you move from Chrome to ChatGPT, the next panel starts with ChatGPT first and Chrome already selected in second place. Release Alt to return to Chrome. With Stage Manager enabled, Alt+Tab and Dock selections keep the previous window visible while the next one opens. Click a card on the left for the full unfolding animation.

Keep Alt down for about 68 ms after pressing Tab to see the panel. The order stays fixed until you release Alt. Press Esc to stay in the original app.

![Window switcher with individual close buttons](docs/preview/switcher.png)

| Action | Keys or mouse |
| --- | --- |
| Move forward or back | Hold Alt and press Tab or Shift+Tab |
| Activate or cancel | Release Alt to activate, or press Esc to cancel |
| Request a window close | Click ×, middle-click, or press Delete, W, or F4. This targets the front window of a group. Apps can still ask you to save. |
| Close a whole group | Press Q with the panel visible. Distinct browser profiles form separate groups when identifiable. |
| Restore the Windows switcher | Turn off **Mac-style Alt+Tab** in **Settings → Window switching** |

**Show Desktop** waits for a rendered surface before asking Windows to minimize the group. On return, the cover fades after the front window is ready or a timeout expires.

**To skip MacDock's confirmation**, turn off **Settings → Apps & pins → Confirm before closing or quitting apps**. The same preference controls Alt+Tab, the Dock, previews, fan cards, recognized menu bar close commands, tab closing, and manual MacDock exit. With confirmation enabled, a group gets one prompt. Apps can still ask you to save.

<details>
<summary>Administrator windows, shortcut conflicts, and diagnostics</summary>

A dedicated keyboard thread keeps icon loading, window enumeration, background capture, and animation out of the key callback. MacDock tracks Alt and Tab in order independently of drawing. It queues commands received while the shell lists windows. Secure desktops, other global switchers, and remote sessions can still intercept shortcuts.

If the Windows switcher appears over an elevated window, open **Settings → Window switching** and enable **Support administrator windows**. This option is off by default. When enabled, a separate Alt+Tab component requests administrator rights each time MacDock starts. Windows decides whether to prompt. Declining leaves normal switching available. Toggle the option off and on to retry. The component exits when you disable this option, turn off Mac-style Alt+Tab, or quit MacDock. Keep the main app at standard privilege. It may be unable to close elevated windows.

On first use MacDock places the bundled Rust component in `%LOCALAPPDATA%\MacDock-StCX\Components`. It compares the file byte for byte with the bundled copy before launch and accepts only the process it started. The component sends predefined switcher commands without logging input or adding services, scheduled tasks, or extra login entries. Both executables are unsigned.

Settings shows the connection status. Run `macdock.exe --switcher-status` for session totals covering handled Tabs, quick switches, visible panels, and Windows switch events. Native shortcuts can also produce switch events. Check `assist_requested` for the preference and `assisted` for the actual connection.

</details>

## Organize windows with Stage Manager

Enable Stage Manager under **Settings → Desktop**. Pause at the middle of the left screen edge, scroll through thumbnails, and click to switch. The optional persistent sidebar moves out of the way when a window overlaps it.

- **Drag a file between windows.** Bring the source forward and Ctrl-click the destination card. Drag the file, then Ctrl-click that same card in the left strip again. If you prefer Windows Snap, Shift-click the card and arrange the windows with Win + Left or Win + Right.
- **Set a group aside or bring it back.** Click an empty patch of wallpaper, away from icons and widgets. Click again to restore the group.
- **Combine or separate groups.** Shift-click another group or drag its thumbnail out to the right to combine it with the current group. Right-click a multi-window thumbnail to separate a window.

[Download the offline guide (Chinese)](https://github.com/st-cx/MacDock/releases/download/v50.4.8/MacDock-V50.4.8-Guide-zh-CN.html). Open it in your browser and choose **练习台前调度** to practice grouping, hiding, and restoring sample windows without moving your own.

[![Download the interactive guide. The white dot marks an empty spot on the desktop.](docs/preview/stage-guide.png)](https://github.com/st-cx/MacDock/releases/download/v50.4.8/MacDock-V50.4.8-Guide-zh-CN.html)

### Recover from live preview problems

Landscape previews slide and scale using continuous thumbnails from the public DWM API. The private perspective transform has been removed. MacDock falls back to title cards for closed windows, reused handles, or unavailable thumbnails.

If reaching the left edge causes a crash, enable **Use icons and titles instead of live previews**. An interrupted first live draw leaves a one-time recovery marker. On the next launch MacDock tries to enable this mode automatically.

![Stage Manager compatibility mode and widget frost settings](docs/preview/stage.png)

If you cannot open Settings, quit all copies of MacDock. Open PowerShell in the extracted directory and **choose one command**.

```powershell
# Start Stage Manager with title cards
.\macdock.exe --stage-icons

# Start with Stage Manager disabled
.\macdock.exe --no-stage

# Recover the taskbar, animations, and parked windows after a crash, then exit
.\macdock.exe --restore
```

## Make it yours

| What to change | Where to find it |
| --- | --- |
| Size and position | Hold Ctrl and scroll over the Dock. In **Appearance**, set a base size of 16–128 logical pixels, 1–3× magnification, 50–200% icon spacing, an inset of 0–24 logical pixels, and the Dock position. Long Docks shrink to fit. |
| Full-screen behavior | In **Dock**, auto-hide outside full screen and full-screen edge reveal are both off by default. Ordinary maximized windows keep the Dock visible. Upgrades retain your preferences. |
| Side controls and volume | Under **Dock**, toggle the music controls on the left and shortcuts on the right independently. You can also use plain scrolling to adjust volume. |
| Icons and materials | Right-click an app to replace, resize, or reset its icon. **Material** offers Glass, Frosted, Solid, and background opacity. Turn on icon reflections in **Appearance**. |
| Import pins | **Apps & pins → Import taskbar pins** lists apps in Windows order. Select across pages or select all. Append skips duplicates, replacement requires confirmation, and you can undo while Settings stays open. Windows pins stay unchanged. |
| Recycle Bin and close prompts | Right-click the Recycle Bin and choose **Remove from Dock** to hide its icon. **Apps & pins** can bring it back and toggle confirmation before closing windows or quitting apps. |
| Multiple displays | **Window switching** offers grouping by app, one entry per window, current-screen filtering, and shortcut settings. The right-click menu also offers current-screen filtering. |
| Alerts and calendar | A pinned executable can use its window’s unambiguous app ID for notification badges. A flashing dialog can light up its owner without adding fake unread counts. The Chinese calendar shows festivals and countdowns. Lunar dates cover 2020–2050, independently of official days off. |
| Motion | Set minimize and restore times separately from 0.15 to 1.50 seconds. On upgrade both inherit the original duration. **Reduce motion** takes precedence. |
| Desktop and widgets | Set widget frost from 0 to 100 in **Desktop**. This also affects the editor. In Notes and Tasks, press Ctrl+S to save or Esc to exit. Rain and snow effects are also available. |

| Appearance and live preview | Import Windows taskbar pins |
|:---:|:---:|
| ![Appearance settings](docs/preview/appearance-en.png) | ![Selecting pins](docs/preview/pins-en.png) |

<details>
<summary>Menu bar, clock, input methods, network, and notifications</summary>

- **Menu bar.** Pick a Windows logo, an Apple logo, or a custom image for the top-left corner. With auto-hide on, pause at the top of the primary display to reveal the bar over your windows. It stays visible while a menu is open and hides when you move away. This behavior is disabled in exclusive full screen.
- **Portable apps.** Choose **Windows notification area** at the bottom of Background apps. If the taskbar is hidden, it appears for about 20 seconds. If the tray does not expand, move to the bottom edge and click the up arrow at the right of the taskbar.
- **Clock.** Under **Clock & input**, choose 12- or 24-hour time, seconds, a date, or a custom pattern. Available tokens include `yyyy MM dd ddd HH hh mm ss tt`. Use `ddd` for the weekday and `tt` for AM or PM. Try `yyyy-MM-dd ddd HH:mm:ss` or `MM月dd日 ddd HH:mm:ss`. Preview the result, then press Enter to save or Esc to cancel.
- **Input methods.** Toggle the foreground input method and its mode separately. If Windows cannot report the mode, MacDock shows only the known name or language. Launchpad, Spotlight, and the clock field report the caret position to Windows for IME composition and candidate placement.
- **Network and battery.** Enable speed, volume, and battery readings under **Clock & input**. Open the network panel for upload and download speeds, physical adapter totals, and addresses. The battery panel can include the computer and Bluetooth devices that report charge levels, depending on hardware and drivers.
- **Notifications.** A new flash sequence, a higher unread count, or a newer system notification can trigger another bounce. With badges enabled, a request without a count shows a red dot. **Motion** can keep the icon bouncing until you open the app. Alerts depend on events supplied by Windows and the app.

| Minimize and restore times | Custom clock preview |
|:---:|:---:|
| ![Motion settings](docs/preview/motion-en.png) | ![Clock and input](docs/preview/clock-en.png) |

</details>

<details>
<summary>Organize apps, folders, and portable programs in Launchpad</summary>

![Folders in My Apps](docs/preview/apps-en.png)

Launchpad refreshes installed apps in the background each time it opens. Right-click an app to add it to **My Apps** or use + to select a portable EXE or LNK shortcut. Drop one app onto another, type a folder name, and press Enter. Drag apps into existing folders or back to the My Apps tab to move them out. Right-click a folder to rename it, or press Esc to go back. Once customized, Launchpad opens on My Apps and search still covers the full catalog.

</details>

## Animation and memory

- **After a pause.** Pressing the icon of a single minimized window can start loading its saved image in the background. The Dock checks the target again on release. Repeated missed refreshes now adjust animation timing. A late window list update won't replay an entrance after the window has settled.
- **Minimize and restore.** Moving to the screen edge alone no longer warms up the graphics device for these animations. The Dock waits for the pointer to reach an eligible app. Before capturing another frame, MacDock can release an expired large image while keeping a recent one for a quick reversal.
- **Open a new window.** The expansion uses a Windows compositor thumbnail, saving one transparent bitmap.
- **Switch and preview.** Alt+Tab reuses its background buffer and signals the worker to stop on timeout or dismissal. Row view releases the previous app's background before building the next one and can reuse a drawing surface of the same size.

Peak memory depends on window size, graphics drivers and overlapping animations. [See the test scenarios, metrics and limitations (Chinese)](docs/performance-v50.4.8.zh-CN.md).

## Updates, data, and privacy

- **Migration.** First launch can import pins, language, and other basic preferences from `%APPDATA%\MacDock-Preview-V2\config.json`. The old directory stays in place. This fork uses `%APPDATA%\MacDock-StCX`. Custom images, account permissions, and update preferences stay with the old version. To migrate notes and tasks, quit both versions and review `notes.txt` and `tasks.txt` in both folders before copying them.
- **Updates.** In **General**, select **Check for updates** for a manual installation. **Automatically check GitHub for updates** enables notifications. **Install updates automatically** also enables checks. Both switches are off on a new profile. The only release feed is [st-cx/MacDock](https://github.com/st-cx/MacDock/releases/latest). A background installation waits for at least 90 seconds without input and defers while a game, the file shelf, an editor or settings are active. It tests the new build and checks again before restarting.
- **Rollback.** The updater checks the stable release, package URL, SHA-256 digest, file list and offline self-test. If replacement or launch fails, it attempts to restore the previous files. Keep an independent copy for later rollback. Quit normally before changing versions.
- **Diagnostics.** Animation snapshots under `%LOCALAPPDATA%\MacDock-StCX\snaps` may contain private images. For Stage Manager issues, review `stage-start.log` in the data directory. Share only the build, scaling, renderer, and error location. Keep configuration folders, window titles, paths, usage history, screenshots, and login details private.
- **Local data.** Network totals come from local physical adapter counters since reset. **Menu Bar** can show up to four background app shortcuts. Open Background apps once to refresh the available tray entries. Automatic mode may use running apps. A missing manual pin never acts on a different application.
- **Network requests.** Only an explicit public IP lookup contacts ipify.org. Weather uses Open-Meteo and web searches open in your browser. AI usage tracking and Claude quota queries are off by default. When enabled, the former reads local tool logs and the latter uses existing authorization to request quota information from Anthropic.

## Build and test

MacDock uses Rust, Win32, tiny-skia, and Direct3D 11. Install stable Rust for x64 MSVC, Visual Studio C++ Build Tools, and the Windows SDK on Windows x64. Shaders compile locally. Run these commands from the repository root.

```powershell
cargo test --locked -- --test-threads=1
.\scripts\build-portable.ps1
```

The script builds the hotkey component first, embeds it in the main executable, and checks it. A developer build of the main executable alone supports normal switching only. The Rust packager uses the updater's file list to write the ZIP and checksum to `dist`. To run the build directly, copy `fonts` next to the executable. Tests involving isolated desktops, hardware, or network access are opt-in. See the [test report (Chinese)](docs/QA.zh-CN.md).

## Credits and licenses

This fork builds on [Yuniuy/MacDock v49.7.1](https://github.com/Yuniuy/MacDock/tree/4b445d2b7874570b6efb25913cc87c865deb9e97), including its localization, glass rendering, widgets, and multi-display support. The original [MacDock](https://github.com/GodrezJr2/MacDock/tree/22c6498d3637e7d3de081573e7df2db1c25d77f4) is by Jayson Christopher Lim. The [MIT license and copyright](LICENSE) are retained. [Inter and its Plate derivatives](fonts/Inter-OFL.txt) and [Source Han Sans CN](fonts/SourceHanSans-OFL.txt) ship with their SIL Open Font Licenses. Screenshots use MacDock's Rust renderer with synthetic backgrounds and a fixed set of demo apps.
