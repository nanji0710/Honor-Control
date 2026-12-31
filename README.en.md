# Honor Control — a lightweight open-source alternative to HONOR PC Manager

[![Latest release](https://img.shields.io/github/v/release/nanji0710/Honor-Control?label=Download)](https://github.com/nanji0710/Honor-Control/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/nanji0710/Honor-Control/total)](https://github.com/nanji0710/Honor-Control/releases)
[![Build](https://github.com/nanji0710/Honor-Control/actions/workflows/build.yml/badge.svg)](https://github.com/nanji0710/Honor-Control/actions/workflows/build.yml)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%20%7C%2011%20x64-blue)](#system-requirements)
[![License](https://img.shields.io/badge/license-MIT-green)](LICENSE)

[简体中文](README.md) | **English** | [Русский](README.ru.md)

**Honor Control** (the visible window and product name; the executable, scheduled task, registry keys and data folder keep the legacy `HonorMagicBookHelper` names so upgrades and existing task bindings stay compatible) talks to the laptop's BIOS directly to manage everyday HONOR laptop hardware controls (charge limit, keyboard backlight, smart/performance/HUNTER modes, GPU mode, fan noise mode and fan level, GPU overclock, CPU power limits, refresh rate, eye comfort and colour modes, touchpad, audio, and driver updates). **Basic BIOS/EC controls do not require HONOR PC Manager to be running**; HNSDK-backed features (fan levels, CPU power limits, GPU overclock and custom tuning) read the installed HONOR HunterCamp/HNSDK and configuration, and hide their cards automatically when absent or disabled. This project is based on [Wintego/Honor-PC-Helper](https://github.com/Wintego/Honor-PC-Helper), with its hardware interface and tray foundation from upstream; this version is rewritten as a Rust workspace with a native Win32/GDI+ control panel and no WebView2 dependency.

- **Portable**: a single `HonorMagicBookHelper.exe` with no installer, no .NET runtime and no WebView2 Runtime or bundled DLLs.
- **Lightweight**: one tray process and an on-demand native Win32 control panel; closing the panel destroys the window and releases GDI+ resources, tray idle memory is typically a few MB, and there are no background services or Chromium child processes.
- **Modern native interface**: native Win32 + GDI+ custom-drawn panel with an eight-page sidebar, light/dark themes, Simplified Chinese/English/Russian, and clickable Overview quick tiles.
- **No data collection**: no telemetry. It goes online only to check for updates and look up drivers; see [Network and privacy](#network-and-privacy).

> [!NOTE]
> **Scope & notice**: This is an unofficial open-source tool, not affiliated with HONOR. It has been tested in full on the **HONOR WIN H7 (`NWB2-G`, Core Ultra 7 251HX + RTX 5060, BIOS 3.06)** (performance modes, BIOS capability probing, HNSDK tuning, 2026 33-byte touchpad, display/audio probing); features on other HONOR models are enabled automatically by runtime probing depending on each model's BIOS/EC and installed drivers/HNSDK configuration—please evaluate for your model. Compatibility reports from other models (using the self-test on the Settings page) are welcome via [Issues](https://github.com/nanji0710/Honor-Control/issues).

## Contents

- [Features](#features)
- [Getting started](#getting-started)
- [Function keys](#function-keys)
- [Drivers and BIOS](#drivers-and-bios)
- [Network and privacy](#network-and-privacy)
- [FAQ](#faq)
- [Uninstall](#uninstall)
- [Known limitations](#known-limitations)
- [Advanced](#advanced)
- [Developers and feedback](#developers-and-feedback)
- [License and acknowledgements](#license-and-acknowledgements)

## Features

| Area | What it does | Where |
| --- | --- | --- |
| Battery & performance | Four charge limits (Off / Home 40–70% / Office 70–90% / Travel 95–100%), one-time 100% charge, battery health/cycle count via battery IOCTL and Windows battery report export, power on when lid opens; smart / performance / HUNTER modes; GPU mode (integrated / hybrid / discrete MUX, takes effect after a restart); fan noise mode; fan level (HNSDK); GPU overclock (HNSDK); CPU power and temperature limits (HNSDK through a staged helper); Windows power mode | Panel, command line |
| Keyboard & function keys | Three backlight levels, auto-off timeout and schedule; F1–F12 hotkey mode (Fn lock); function-key remapping (F7/F8/F10/F12/Fn+R/YOYO); firmware `OemWMIEvent` keys, microphone mute/LED and camera switch; Windows key lock (Normal / Block standalone / Block all) and the Ctrl+Win toggle shortcut | Panel, function keys |
| Display & eye care | Discovers all supported refresh rates (AC/battery auto-switch, skip fullscreen, or manual); Keep awake (prevent sleep with a timer); DDC/CI brightness sliders and sync for external monitors; three eye-comfort temperatures, schedule and natural-light rhythm; 3D LUT (IGCL) colour modes and e-book/comfort screen modes; AMD ADL white-point backend for eye-care colour temperature; HDR/automatic colour management detection | Panel |
| Touch | Touchpad gestures (edge swipes for brightness/volume, two-finger panel gesture, corner presses to minimise or close windows, closing only the current tab in tabbed browsers such as Edge and Chrome); pressure sensitivity and vibration strength on older force pads; dedicated touchscreen toggle | Panel |
| Audio | Vendor-based speaker profiles when a backend is detected (Nahimic / HONOR Histen with Awinic / standalone Awinic / DTS:X Ultra) and microphone pickup (Realtek / Senary / ForteMedia); call noise reduction appears only when a supported backend is detected | Panel |
| System status & quick access | CPU temperature/load/power, fan speed, battery temperature and charge/discharge power, memory, GPU VRAM/temperature/utilization/power (NVML read in a short-lived helper so the UI process stays light), network speed, and Overview quick tiles | Overview page |
| HONOR services | Disable or restore HONOR PC Manager background services and QiAnXin protection (risky actions ask for confirmation) | Panel |
| Drivers & BIOS | Look up BIOS/driver updates in HONOR's official catalogue, download with verification; back up/restore third-party drivers (zip or folder; restore from zip/INF/folder) | Drivers & BIOS page |
| Utilities & settings | Hardware compatibility self-test (six-state classification with offline diagnostics), light/dark interface and Windows theme switch, wallpaper sync, three-language UI, always-on-top, start with Windows, Windows power-mode auto-switch and low-battery/low-power-charger alerts, background update checks, application self-update, cleanup and uninstall (revokes camera/ACPI ACL grants and cleans touchscreen state) | Settings page, tray menu |

A feature appears only when runtime probing finds the current hardware, firmware command or vendor backend; capabilities are not hardcoded to a model or fixed device list. Performance modes and the available Smart / Performance / HUNTER subset come from HNSDK capability flags plus a read-only BIOS probe; charge limit, one-time charge, keyboard backlight (and timeout), Fn lock, lid-open power-on and performance mode are gated by read-only WMI probes (`0x1103`, `0x1306`, `0x1206`, `0x0604`, `0x1E06`, `0x0E04`, and so on); refresh rate requires enumerated internal-display modes and external brightness requires a DDC/CI probe; the touchpad is discovered from its HID vendor collection (`FF00:0001`) and HWID at runtime and validated with the `0E F0` capability query/write instead of a fixed VID/PID whitelist, with pressure and vibration shown only for the older 9-byte force pad; audio cards follow detected vendor backends; colour/screen modes follow the IGCL/ADL pipeline and panel data; HNSDK fan levels, CPU limits, GPU overclock and tuning profiles follow the installed SDK capabilities and the enabled HunterCamp XML block matched to the runtime GPU name. When a read-only probe cannot decide (permissions or timeout), the legacy card stays visible and real write results are still reported.

**Open the panel**: the app lives in the system tray. Left-click the tray icon to open the native control panel; the close button destroys the panel window and returns to the tray (it is recreated on the next open). Right-click for the full menu: performance modes, charge limit, keyboard backlight and Fn mode, eye comfort and refresh rate, keep awake, touchscreen, start with Windows, update check, log folder, self-test, clean up and exit, and quit. The panel is a native Win32/GDI+ window (no WebView2) with a sidebar for Overview, Battery & performance, Keyboard & touch, Display & eye care, Audio, HONOR services, Settings, and Drivers & BIOS. The top bar shows the title, battery state and minimise/maximise/close buttons. Cards show operation results, and risky actions open a confirmation dialog first. The interface supports Simplified Chinese, English and Russian, follows the system language by default, and offers light and dark themes.

The **Quick access** section on the Overview page defaults to six tiles: battery protection, performance mode, refresh rate, eye comfort, keyboard backlight and Windows light/dark mode. Click a tile to switch or cycle its setting, or use its arrow to open the corresponding page. Click **Edit** to add or remove tiles, move them with the left/right arrows, or restore the defaults; up to eight tiles are allowed, and `Esc` leaves edit mode. Switching refresh rate from the tile only changes the current rate and does not change the saved AC/battery rules for automatic switching, so the next power transition still follows the saved rule.

## Getting started

### System requirements

- Windows 10 or 11 (x64)
- An HONOR laptop (MagicBook / WIN series; fully tested on the HONOR WIN H7 `NWB2-G`)
- **HONOR PC Manager does not need to be running**: basic BIOS/EC features work without it; if PC Manager is installed, stopping or uninstalling its main program and background services (keeping HONOR drivers) is recommended so both apps do not compete for the same hardware controls. HNSDK features (fan levels, CPU power limits, GPU overclock and custom tuning) require the installed HONOR HunterCamp `HNSDK.dll`, `OS2SOCService.dll` and XML configuration, and their cards hide automatically when missing.

### Install and run

1. Download `HonorMagicBookHelper.exe` from the [latest release](https://github.com/nanji0710/Honor-Control/releases/latest).
2. Double-click it; an icon appears in the system tray.
3. Left-click the tray icon to open the control panel, right-click for the tray menu. **Start with Windows** is enabled by default on first launch and can be turned off on the Settings page.

### SmartScreen and file verification

Release binaries are built from public source (the repository includes a [GitHub Actions](.github/workflows/build.yml) build workflow and can also be compiled locally per [Developers and feedback](#developers-and-feedback)); no commercial code-signing certificate is used, so Windows SmartScreen or antivirus tools may warn on first launch. You can verify the downloaded file's SHA-256 against the digest shown on the GitHub Releases page:

```powershell
Get-FileHash .\HonorMagicBookHelper.exe -Algorithm SHA256
```

### Administrator rights

- **Everyday controls** such as refresh rate, touchpad gestures, external DDC/CI brightness, eye comfort and Windows key lock work without administrator rights. Speaker and microphone backends also write in user mode when available and only escalate if the driver denies access.
- **Elevated operations** such as setting the charge limit may trigger a UAC prompt on first use. After approval, the app tries to register the **Honor MagicBook Helper Privileged Hardware** scheduled task. Later operations prefer that task and may prompt again if it is unavailable or cannot start. Once the task has started, an unknown result is never retried with a second write. Driver import and export each request elevation separately.
- **Task identity** is the full path to the executable. Keep the app in a fixed folder where only you or an administrator can change the files; moving or renaming it may require another UAC prompt to register the new path.

## Function keys

This version implements the firmware `OemWMIEvent` event service: F3 toggles the touchscreen, F7 mutes the microphone and updates its LED, F8 switches the camera, F10/YOYO open the panel, F12 takes a screenshot, Fn+R cycles the refresh rate, Fn+Space cycles keyboard backlight, and media keys plus hotkey remapping are supported (F7/F8/F10/F12/Fn+R/YOYO actions can be changed on the Keyboard page). Remapping is stored in the local `Hotkey.<Key>` setting and takes effect immediately without a restart; the mapping is read on every firmware event, and selecting “None” ignores that key. Fn+P remains handled by firmware/Windows and is not software-remappable. Camera/microphone mute and hotkey cards appear only when the firmware or driver supports them.

Keyboard-related features that still work:

| Feature | Description |
| --- | --- |
| **Fn lock** | Switch F1–F12 between media-key-first and function-key-first on the Keyboard & touch page |
| **Windows key lock** | Normal / Block standalone / Block all; the **Ctrl+Win** toggle shortcut is enabled by default (fires on release and disarms if a third key is pressed, e.g. virtual desktop shortcuts; toggleable on the Keyboard page) |
| **Touchpad gestures** | Edge swipes for brightness/volume, two-finger panel gesture, corner presses to minimise or close windows (only the current tab in Edge and Chrome) |
| **Touchscreen switch** | Disable or re-enable the touchscreen on the Keyboard & touch page |

Touchpad gestures are reported by the touchpad firmware and the app only performs the action. Edge swipes and corner presses require HONOR PC Manager's background services to be stopped so they do not conflict. At startup the app restores eye comfort, refresh-rate rules and GPU overclock from the saved preferences; a one-time full charge restores the previous charge limit after unplugging or a reboot.

## Drivers and BIOS

Open the **Drivers & BIOS** page from the sidebar to view the BIOS version and driver list:

- Looks up BIOS, driver and software updates for this machine in HONOR's official update platform and support site: green means up to date, red means an update is available, grey means the installed version could not be determined.
- Click **Download** to fetch an update. Only official HONOR domains are accepted; SHA-256 is verified when the server provides it, and archives are extracted safely and their `.exe` files have their digital signatures checked.
- **Nothing is installed automatically.** You decide whether to run any downloaded installer.
- Back up third-party system drivers to a zip archive or a new folder, and restore them from a zip, `.inf` file or folder. Each backup or restore requires one UAC confirmation and runs `pnputil`; progress shows the phase, processed count, current file and percentage, and completion reports the processed package count.
- Updates for the app itself live in **Settings → About & updates**; the Drivers & BIOS page does not update the application.

## Network and privacy

The app has no telemetry and never sends serial numbers or unique device IDs. Every network request is listed below (connections to HONOR servers bypass the system proxy; GitHub self-update requests use the system proxy when configured and fall back to a direct connection if unreachable):

| When | Connects to | Why |
| --- | --- | --- |
| When you click **Check for updates** or **Install update** on the Settings page | GitHub Releases | Checks for a new app version and downloads the update; uses the system proxy when configured and falls back to a direct connection if the proxy cannot carry the request |
| About 2 minutes after startup, then every 6 hours for background update checks | GitHub Releases | Only queries the latest version to show a hint in the tray and Settings; does not download or upload device information |
| When you open the Drivers & BIOS page and refresh or check for updates | HONOR update platform `update.platform.hihonorcloud.com`, `update.hihonorcdn.com`, and support sites `selfservice-{ap,eu,cn}.honor.com` | Sends model name, region code, installed driver/BIOS versions, language and OS version to look up updates |
| When you click Download for a driver | The addresses above and official HONOR download domains | Downloads the file |

**Self-updates**: **Settings → About & updates** shows an update button when a newer version is found. The downloaded file is checked for size and SHA-256, and the current exe is backed up as `.old` before replacement. A failed replacement restores the previous file; when the target folder needs elevation, the UAC PowerShell fallback performs the replacement before the new version starts.

## FAQ

<details>
<summary><b>Do I need to keep HONOR PC Manager?</b></summary>
<br>

Basic BIOS/EC features do not need PC Manager running, so its main program and background services can be uninstalled while keeping only the HONOR drivers; running both may cause conflicts over the same hardware controls, breaking function keys or LED states. HUNTER mode, GPU mode and fan noise mode can be switched in this app's Battery & performance page when the model supports them; if the firmware rejects the write, use PC Manager instead.

HNSDK features (fan levels, CPU power limits, GPU overclock and custom tuning) require the installed HONOR HunterCamp/HNSDK (`HNSDK.dll`, `OS2SOCService.dll` and XML configuration), and some models also need `HunterCampService` running; removing or disabling those components hides the corresponding cards via runtime probing or makes the write fail. If you do not want to uninstall PC Manager yet, try disabling its services on the **HONOR services** page first—but keep these HNSDK components in mind. Switch PC Manager back to normal mode beforehand—see the next question.
</details>

<details>
<summary><b>Why does the battery drain faster after disabling PC Manager?</b></summary>
<br>

Two common reasons:

1. **Leftover performance power plan**: PC Manager binds performance mode to its own "Honor Performance" Windows power plan. Once disabled or uninstalled, Windows stays on whichever plan was active last. You can switch back to Balanced with one click on the **Battery & performance** page, or run:
   ```powershell
   powercfg /setactive 381b4222-f694-41f0-9685-ff5bb260df2e
   ```
2. **Software-layer TurboX scheduling stops**: HONOR's **TurboX** (its system power/performance framework) has two layers. The lower BIOS/EC thermal-power baseline and Intel IPF/DTT dynamic tuning keep running after PC Manager is disabled, while PC Manager's upper-layer software plugins (per-scenario dynamic power hints, background process throttling/suspension, conference camera frame-rate reduction, and browser power policies) stop (their kernel drivers remain loaded but idle). Actual battery impact depends on background workload and has not been benchmarked across scenarios.
</details>

<details>
<summary><b>Why are some cards or switches missing?</b></summary>
<br>

Your model, firmware command or audio backend does not support the feature, or it is unavailable on the current GPU/driver, so the UI hides it. Capabilities are decided by runtime probes (read-only BIOS WMI checks, HNSDK capability flags and SDK queries, HID/DDC/display enumeration, audio backend probes and HunterCamp XML parsing). If a read-only probe cannot decide due to permissions or timeout the legacy card remains visible, and rejected operations still report the failure with the reason in the log. See [Known limitations](#known-limitations).
</details>

<details>
<summary><b>Why did a setting not take effect?</b></summary>
<br>

Open the log from the Settings page (`%LocalAppData%\HonorMagicBookHelper\HonorMagicBookHelper.log`); hardware rejections are logged there with error codes. If you moved the exe file, seeing one more UAC prompt on the next hardware change is expected.
</details>

<details>
<summary><b>Why does exporting the battery report say the Diagnostic Policy Service is disabled?</b></summary>
<br>

Windows battery reports require the **Diagnostic Policy Service**, which some system optimizers disable. Run `HonorMagicBookHelper.exe --enable-diagnostic-policy` from an elevated terminal to enable only that service, or set it to Automatic and start it manually in `services.msc`.
</details>

<details>
<summary><b>Why do F10, F7, F8 and other function keys do nothing?</b></summary>
<br>

Check that Windows exposes the `OemWMIEvent` class and that hotkey remapping on the Keyboard & touch page is not set to “None”. If HONOR PC Manager background services are still running they may consume the firmware event first. Fn lock (F1–F12 mode) and Windows key lock are on the same page.
</details>

<details>
<summary><b>Why do corner presses or the two-finger swipe not open the panel?</b></summary>
<br>

Those touchpad gestures require HONOR PC Manager's background services to be stopped so they do not conflict. Uninstall PC Manager or disable its services on the **HONOR services** page.
</details>

<details>
<summary><b>Why is the driver list empty?</b></summary>
<br>

Check whether a firewall blocks `hihonorcloud.com`, `hihonorcdn.com`, `hihonor.com`, or `honor.com`. Note that driver lookups do not use the system proxy.
</details>

## Uninstall

1. If you want the battery to charge to 100% again, set **Charge limit** to **Off** first (the limit is stored in hardware and persists after deleting the app).
2. In the control panel, open **Settings → Cleanup & exit** and click **Clean up and exit**. After confirmation, the app removes the scheduled task through the privileged task, then removes its autostart entry, the current user's registry settings and `%LocalAppData%\HonorMagicBookHelper`, and exits.
3. Delete `HonorMagicBookHelper.exe`.

To remove only the **privileged task**, run `HonorMagicBookHelper.exe --uninstall-privileged-tasks` from an elevated terminal. It removes `Honor MagicBook Helper Privileged Hardware` and legacy task names while preserving autostart and user settings. Both methods leave the BIOS/EC charge limit unchanged.

## Known limitations

- **Limited tested models**: tested in full on the HONOR WIN H7 (`NWB2-G`, Core Ultra 7 251HX + RTX 5060, BIOS 3.06) (basic BIOS interfaces were also verified earlier on the MagicBook Pro 14 2026 `ZQC-P`); support on other models depends on each BIOS/EC and installed driver/HNSDK configuration, and the app shows or hides features through runtime probing.
- **Hardware hotkeys and camera/microphone mute**: depends on the firmware `OemWMIEvent` class and HONOR's camera privacy filter driver (`ASvidDMFT`); when the event class, driver or permissions are missing the corresponding cards are hidden, and Fn+P is not software-remappable. Fn lock, touchpad gestures and Windows key lock are unaffected.
- **Colour modes, screen modes and natural light**: 3D LUT colour modes and e-book/comfort screen modes need the Intel IGCL 3D LUT pipeline (`ControlLib.dll`) and are hidden when unavailable (for example on NVIDIA discrete-only setups); AMD machines use the ADL white-point backend for eye-care colour temperature; natural light needs readable and writable internal brightness WMI and only runs when the brightness is 53–92% on AC power or with at least 60% battery; when those conditions fail, enabling rolls back to off and reports the reason instead of a false applied state. Eye comfort has no effect while HDR or Windows automatic colour management is on, and the page shows the active state.
- **Power-mode auto-switch and alerts**: auto-switching applies only while Windows uses the Balanced power plan; low-battery and low-power-charger alerts depend on battery/charger readings and do not raise false alarms when charger wattage is unreadable.
- **Screen care & AI defocus eye protection not included**: the first is not shown by PC Manager on the tested model; the second requires a permanent full-screen background process, which goes against this app's no-background-service design.
- **TurboX software layer**: Disabling PC Manager keeps BIOS/EC and Intel IPF/DTT active, but stops PC Manager's software-layer power policies—see [FAQ](#faq).
- **Audio limits**: speaker profiles support Nahimic, HONOR Histen (paired with Awinic), standalone Awinic, and DTS:X Ultra (`DtsApo4Service` local RPC), and may require restarting playback in some players to take effect; microphone pickup supports Realtek, Senary (Elevoc local RPC / native `IPropertyStore`), and ForteMedia (`FMAPOService` local RPC); call noise reduction appears only when a supported backend is detected, and some backends still need wider hardware verification. Unsupported models hide these cards automatically.
- **GPU mode**: shown only on HONOR dual-graphics models that expose `\\.\MNDevice`; the write stores the target for the next boot (the current boot mode stays unchanged until a restart). The interface is called through a helper staged under a `HnPerfPowerNexus.exe` path (a link/copy of this executable in the local data directory). Some display and eye-care features may be unavailable in integrated/hybrid mode.
- **Fan noise mode**: the firmware command has no verified read counterpart, so the choice is kept locally; some models may reject the command. Models whose HNSDK reports smart fan-level support or identifies itself as a Hunter/custom platform hide the environment noise-mode card (new firmware rejects `0x0C07`); on other models a rejected write is reported as a failure.
- **Fan level**: uses HONOR HNSDK smart fan levels (`HNSDK_AdjustSmartFan`). The card appears whenever the installed HNSDK exposes the fan-level API on a supported platform; the level maximum is detected from the SDK and the last observed maximum is remembered (a common fallback is used before the first read). Some models only accept level writes in HUNTER performance mode; switching to HUNTER applies them, and other modes report a clear message.
- **GPU overclock**: requires the installed HONOR HunterCamp `HNSDK.dll`, and the installed `HunterCampCustomMode.xml` must enable both `IsEnable` and `Overclocking` on `GPUAdvanced`; core 0–200 MHz and memory 0–400 MHz are adjustable, defaults are read from that XML (for example +150 / +300 MHz), and writes go through the privileged task; offsets reset on reboot or driver reset and are re-applied at startup. Hidden when unsupported, missing or disabled in the profile.
- **CPU power limits**: adjusts CPU long/short-term power (PL1/PL2), PL2 hold time (Tau) and temperature limit (TCC) through HONOR HNSDK. Ranges and defaults come from the installed `HunterCampCustomMode.xml`, selecting the enabled `CPUBase`/`GPUBase` block that matches the runtime GPU name instead of a fixed 5070Ti/non-Ti choice. HNSDK looks for `OS2SOCService.dll` beside the running executable, so the app stages a helper copy plus the system-installed DLL under LocalAppData and runs the write there; no third-party file is bundled. Hidden and rejected when HNSDK exports, the installed DLL or a parsable profile is missing. The SDK status reports the write result; actual power remains subject to firmware thermal and supply policies.
- **Power limits (GPU side)**: Dynamic Boost, TGP, GPU temperature limit and total CPU power target use the custom-mode WMI command `0x1703`; the WIN H7 / NWB2-G BIOS rejects that command with error 238, so this machine shows only the CPU limits. Models whose SDK supports custom mode can use all ten `HNSDK_SetBasicOptimizeItems` fields through `--set-performance-tuning`.
- **Touchpad**: no fixed VID/PID whitelist is used; the app discovers the touchpad at runtime from touchpad entries in `HKLM\SOFTWARE\HONOR\HWID` and from HID vendor collections (usage page `FF00`, usage `0001`, with an output report), validating with the `0E F0` capability query or an accepted write. The 2026 33-byte generation exposes gesture settings and does not support press sensitivity/vibration; older 9-byte Goodix force pads keep all options.
- **Performance modes and charge limit**: the available performance modes come from `HNSDK_IsHighPerformanceModAble`/`HNSDK_IsHunterModAble` plus the BIOS `0x0E04` readback, so only firmware-supported modes appear in the panel and tray; charge limit and one-time charge are gated by the `0x1103` read probe, and keyboard backlight, backlight timeout, Fn lock and lid-open power-on by `0x1306`, `0x1206`, `0x0604` and `0x1E06` readbacks. Cards are hidden when there is no battery or no HONOR BIOS interface.
- **Windows key lock scope**: The low-level keyboard hook runs in the unprivileged tray process (no kernel driver or resident elevated service), so Windows bypasses it while Task Manager or an elevated window has focus. `Fn + Win` emits no separate firmware event, so the built-in shortcut uses `Ctrl + Win`.

## Advanced

<details>
<summary><b>Where data is stored (registry, logs, and local cache)</b></summary>
<br>

| What | Where |
| --- | --- |
| Settings & preferences (compatible with older versions) | `HKCU\Software\HonorMagicBookHelper` |
| Start with Windows | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` → `HonorMagicBookHelper` |
| Stored touchscreen controller ID | `HKLM\SOFTWARE\HonorMagicBookHelper` (`TouchscreenControllerId`) |
| Log (up to 1 MB, one old log kept) | `%LocalAppData%\HonorMagicBookHelper\HonorMagicBookHelper.log` |
| Battery report (overwritten each export) | `%LocalAppData%\HonorMagicBookHelper\battery-report.html` |
| Hardware self-test report | `%LocalAppData%\HonorMagicBookHelper\hardware-self-test.txt` |
| Hardware capability snapshot cache | `%LocalAppData%\HonorMagicBookHelper\capability-snapshot.json` |
| Driver transfer results and live progress | `%ProgramData%\HonorMagicBookHelper\driver-transfer-{runId}.json`, `driver-transfer-progress-{runId}.json`, `driver-transfer.json` |
| Driver staging folder | `%ProgramData%\HonorMagicBookHelper\Staging\` |
| PC Manager call noise reduction state | `HKCU\SOFTWARE\HONOR\PCManager\SmartAudio\CallNoiseStatus`, updated only when the subkey already exists and a manual change succeeds |
| Temporary downloads (auto-cleaned) | `%LocalAppData%\HonorMagicBookHelper\DriverUpdates`, `…\AppUpdates` |
| Scheduled task | Task Scheduler → `Honor MagicBook Helper Privileged Hardware` |

The charge limit, backlight timeout, and F1–F12 hotkey mode live in hardware; eye comfort, refresh-rate rules and GPU overclock are restored from saved preferences at startup. The app also stores preferences in `HKCU\Software\HonorMagicBookHelper` so they survive upgrades and startup restores.

</details>

<details>
<summary><b>Command-line arguments (scripting and internal calls)</b></summary>
<br>

For scripted use, run the following commands from an elevated terminal. The `--set-*` commands also try to register the scheduled task even if the hardware rejects the setting.

| Argument | Purpose |
| --- | --- |
| `--set-battery-mode <Disabled\|Home\|Office\|Travel>` | Sets the charge limit |
| `--set-battery-thresholds <start,end>` | Sets the charge range, e.g. `40,80`. Use integers from 0 to 100 with start ≤ end. The pair `0,0` is invalid |
| `--set-keyboard-backlight <Off\|Low\|High>` | Sets the backlight level |
| `--set-keyboard-backlight-timeout <seconds>` | Accepts whole seconds from 0 to 65535. `0` keeps the backlight on. Values above 300 are capped at 300 seconds |
| `--set-fn-lock <Multimedia\|FunctionKeys>` | Switches F1–F12 hotkey mode |
| `--set-power-unlock <true\|false\|Smart\|Performance\|Hunter>` | Sets the performance mode and saves the manual preference (legacy `true` / `false` map to performance / smart) |
| `--set-noise-mode <Quiet\|Standard\|Noisy>` | Sets the fan noise mode |
| `--set-fan-level <level>` | Sets the HNSDK smart fan level (range from the installed SDK, usually 0–4; 0 is Auto) |
| `--set-gpu-overclock <core,memory>` | Sets the GPU overclock offsets in MHz (core 0–200, memory 0–400; `0,0` restores stock) |
| `--set-cpu-power-limits <PL1,PL2,Tau,TCC>` | Sets the CPU power and temperature limits (ranges come from the installed HunterCamp configuration) |
| `--set-performance-tuning <10 values>` | Custom-mode models only: comma-separated power/temperature limits in HNSDK order |
| `--set-lid-open-power-on <true\|false>` | Turns power on when lid opens on or off |
| `--set-touchscreen-off <true\|false>` | `true` disables the touchscreen, `false` enables it |
| `--enable-diagnostic-policy` | Enables the Windows Diagnostic Policy Service to repair battery report export |
| `--install-privileged-tasks` | Registers the privileged scheduled task for the current executable path |
| `--uninstall-privileged-tasks` | Removes the privileged scheduled task (including legacy task names) |
| `--export-drivers <archive.zip\|folder>` | Backs up third-party drivers (zip archive or new folder) |
| `--import-drivers <archive.zip\|folder\|file.inf>` | Imports and installs drivers |

For these commands, `0` means success, `1` means failure and `2` indicates invalid arguments or failed cleanup; `--remove-privileged-task` returns `3` while another hardware command is still active.

The app uses the following arguments internally.

`--set-honor-services`, `--set-honor-security-sdk`, `--set-audio-profile`, `--set-microphone-scene`, `--apply-*`, `--read-sensors`, `--write-battery-report`, `--enable-diagnostic-policy`, `--remove-privileged-task`, `--run-pending-hardware-command`, `--gpu-mode-helper`, `--cpu-power-limits-helper`, `--probe-hnsdk`, `--probe-bios`, `--probe-touchpad`, `--probe-capabilities`, `--read-gpu-sensors`, `--restart-after`

Read-only probe helpers (`--probe-hnsdk`, `--probe-bios`, `--probe-touchpad`, `--probe-capabilities`, `--read-gpu-sensors`) run in short-lived child processes and print JSON to standard output for automatic capability detection; they do not stay resident or load vendor DLLs into the main panel process, and can be run manually for troubleshooting.

</details>

## Developers and feedback

You need a Rust toolchain and PowerShell 7. The Windows GNU toolchain needs WinLibs MinGW on `PATH` (`build.ps1` tries to add `~/.cargo/bin` and `~/.winlibs/mingw64/bin`); an MSVC toolchain with Visual Studio Build Tools also works. The UI is native Win32/GDI+ code under `crates/honor-app/src/native/`; the icon and version resource are embedded by `build.rs` through `windres` (GNU) or `rc.exe` (MSVC). Node.js, npm and a frontend build step are not required.

From the repository root, run:

```powershell
.\build.ps1
```

The output binary is `dist\HonorMagicBookHelper.exe`. Alternatively run `cargo build --release -p honor-app`, which produces `target\release\HonorMagicBookHelper.exe`. Both GNU and MSVC toolchains produce a single exe with no `WebView2Loader.dll` or other bundled DLL. Run `.\verify.ps1` to execute `cargo test --workspace` plus script checks for version consistency, native panel assets and privileged-task/CLI contracts.

The workspace is split into `honor-core` (Windows-free protocol, settings and state), `honor-platform` (Win32/WMI, privileged task, sensors and `OemWMIEvent`), `honor-devices` (display, colour pipeline, eye care, touch, hooks and wallpaper), `honor-audio` (audio backends), `honor-net` (self-update and driver catalogue) and `honor-app` (backend, events/background services, native Win32 tray and GDI+ panel host).

- **Model compatibility & issues**: [Issues](https://github.com/nanji0710/Honor-Control/issues) and Pull Requests are welcome. When reporting compatibility on another MagicBook model, please run the **hardware compatibility self-test** on the Settings page and attach the report.
- Code conventions, architecture rules, and commit workflow: [`AGENTS.md`](AGENTS.md) (in Chinese).
- Version history: [`RELEASE_NOTES.md`](RELEASE_NOTES.md).

## License and acknowledgements

This repository is licensed under the [MIT License](LICENSE). It is based on [Wintego/Honor-PC-Helper](https://github.com/Wintego/Honor-PC-Helper), which is also under the [MIT License](https://github.com/Wintego/Honor-PC-Helper?tab=MIT-1-ov-file); the upstream copyright and permission notice are preserved in [LICENSE](LICENSE).

Thanks to Wintego for open-sourcing [Honor-PC-Helper](https://github.com/Wintego/Honor-PC-Helper). This project's hardware interface and tray foundation come from upstream, and it continues to iterate from there with a control panel as well as additional display, audio, and hotkey features.

This repository does not accept donations. If this tool let you uninstall HONOR PC Manager, please consider donating to support the original author:

[![Support the original author on Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/wintego)

---

This project is not affiliated with, endorsed, or supported by HONOR. HONOR and MagicBook are trademarks of their respective owners.
