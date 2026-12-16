# Windows voice controller

Extract the ZIP and double-click **opendyv.exe**. This opens the toolbar without starting a session. Use `opendyv.exe --help` for command-line options.

The toolbar stays at the top of the primary monitor when opened. Drag the logo to move it. Closing it stops the current session.

| Control | What happens |
| --- | --- |
| **Starten** | Connect and speak. The waveform reflects the local input level after the audio stream opens. |
| Microphone icon | Mute or unmute. Muting zeroes newly captured audio before it enters the queue. The device stays open and already queued packets can finish sending. |
| Arrow | Expand the text field, activity log and drawing preview. Choose an input device before starting. |
| **Ctrl+Alt+F9** | Open and focus the prompt. Press Enter to send, including from idle. |
| **Testmodus** | Simulate pointer and keyboard actions. A session still sends media and may consume quota. |
| **Einmal erlauben** / **Ablehnen** | Answer the current confirmation once. Closing the session grants no permission. |
| **Stopp**, **Esc** with focus, or **Ctrl+Alt+F10** | Signal the active session to stop. A shortcut already registered by another application is marked unavailable in the idle panel. |

Start the client manually with `opendyv.exe gui --dry-run` to lock test mode on. The portable launcher uses normal WebRTC discovery. On networks with a working direct route, `opendyv.exe gui --no-ice-servers` skips external STUN discovery. Some networks require it. No VPN is configured by the launcher.

## Share multiple monitors

Open the arrow before starting a session. **Alle Bildschirme** shares every monitor in the Windows extended desktop as one video stream. The default after launching is the primary screen. The selection remains active across sessions until you uncheck it or exit the app. The portable launcher and CLI default to one screen.

Positions match Windows Display Settings, including negative coordinates and vertical offsets. Empty regions render black. Absolute pointer targets in these gaps are rejected. A changed layout invalidates the selection. Stop, uncheck the box, then select it again to bind the new arrangement.

All-screen mode negotiates H.264 Level 5.1 and uses a Catmull–Rom filter to retain fine strokes. A 7040×1440 desktop encodes to 3840×786 at 12 fps with a target bitrate of 8 Mbit/s. The encoder scales to fit 3840×2160 (reversed for portrait), 36,864 macroblocks per frame and 983,040 per second. The bitrate target is capped at 8 Mbit/s. Actual traffic varies. Slow uplinks or software encoding can add latency. If the server declines Level 5.1, the session stops before sending frames. Uncheck **Alle Bildschirme** to use Level 3.1 on the primary display.

All monitors appear together. Very small text can still be difficult to read. Close sensitive windows on all screens before starting, even in test mode.

## Build from source

Use Windows x64, the Rust MSVC toolchain, Visual Studio C++ build tools and the Windows SDK. Run from the root of this branch.

```powershell
cargo build --locked --release --bin opendyv
.\target\release\opendyv.exe doctor
.\target\release\opendyv.exe gui --dry-run
```

## What changed

* The upstream client provides authentication, WebRTC, command execution and the core media pipeline. This fork adds the floating controls, microphone choice and mute, global shortcuts, an explicit confirmation dialog and a readable activity history. Hover over an activity for its technical receipt.
* Inspect responses omit local diagnostics that the server rejected. Declined requests use the stable error code `confirmation_denied`. Missing capture clocks no longer produce epoch-sized latency reports.
* Windows uses Desktop Duplication on supported unrotated monitors. It checks the selected display before and after capture. An unchanged desktop reuses the converted frame. Loss of the duplication session ends capture. Restart after switching displays. When duplication is unavailable at startup, capture uses xcap.
* SIMD bilinear scaling precedes I420 conversion. On supported x64 NVIDIA systems the encoder uses H.264 Constrained Baseline with zero frame reordering. A fresh OpenH264 decoder checks forced IDRs. The software encoder takes over if NVENC cannot initialize, announces an incompatible profile or fails the keyframe check. Other encode errors surface to the session. This is not a zero-copy pipeline.
* Single-screen Windows target is 12 fps with a maximum width of 1280 pixels and H.264 Level 3.1 constraints. The 16:9 test output was 1280×720. The encoder requests a keyframe every two seconds and on recovery. The target bitrate scales with picture size and frame rate.

## Diagnosing a rejected event

On `invalid_event` the launcher shows the last successful DataChannel send, including the number of successful and failed results for a command batch. The server can respond asynchronously. This line is timing context, not proof of which event was rejected. The summary retains no command IDs, key names, prompt content or output and is replaced on the next successful send. Input error details stay local. The generic `execution_failed` fallback has been checked with the local test peer only.

### Automatic reading magnifier

When **Alle Bildschirme** is on and the monitor layout leaves a free strip
above or below a display, Skydive can choose a detail to read. An absolute
pointer move selects the position. An **inspect** command then shows a live
2× copy of the native pixels in the largest available strip. The activity
log calls this **Detailansicht**. A 1047 × 192 strip fits 523 × 96 source
pixels. The crop shifts inward at monitor edges and stays on the selected
display. The next action clears the copy. Waiting and repeated inspections
keep it open, with no timer.

The copy is only in the shared video. All original screens and their input
coordinates stay in place. The desktop itself does not zoom. In test mode a
simulated pointer move selects the detail without moving the physical mouse.
The model decides when to use the magnifier. If there is no suitable gap,
the session uses the ordinary overview.

## Pointer targets

In Windows video sessions, absolute pixel targets refer to the encoded video.
The client maps them to the shared desktop, including negative monitor origins.
Targets outside the frame are rejected. The outer edge maps to the last desktop
pixel. Unit coordinates and relative movement retain their original semantics.
Local CLI input and sessions without video continue to use native display units.

Move and click commands accept either separate axes or a point in `at` or `to`.
Dry runs check the same target format as real input. The activity panel
shows a short reason when a pointer action fails. Ink events appear as
“Markierung” and do not move the Windows cursor.

## Typing and desktop ink

Enter sends a prompt. Shift+Enter inserts a line break. Paste keeps line
breaks and the scrollable draft stays editable if it exceeds the protocol's
65,536-byte limit including JSON framing. Windows text commands emit paired
Unicode events, with CRLF treated as a single line break.

During a connected video session, drawings appear over the shared desktop.
The transparent window passes clicks through to the underlying apps. The
eraser removes whole objects touched by the stroke. Use “Markierungen” →
“Löschen” to clear everything. The desktop overlay closes when disconnected.
Text answers stay in the toolbar so they do not cover each other on the desktop.

## Answers and screenshots

Ask for a visible answer to see the latest text annotation below the bar.
Use “Kopieren” to copy the full answer or “Ausblenden” to hide the card.
Open the arrow and select “Markierungen” for the scrollable list, newest first.
Drawings appear separately with dots at text anchors. Clearing annotations
or starting a new session clears these cards.

Inspect reads the live video and does not create a file. With control enabled,
ask for a specific region, a destination and verification of the saved file.
Win+Shift+S opens Snipping Tool and still requires a selection. A successful
keystroke does not confirm that Windows saved a file. Test mode blocks input.
For a manual screenshot of **all** monitors, including any you are not sharing,
press Win+Print Screen yourself.

## Measurements

Run `cargo run --release --locked -p opendyv-platform --example frame_cost` on a non-sensitive desktop. It captures the primary display locally and prints summary statistics. Each setting uses one warm-up frame and four seconds worth of frames. No network or model is involved.

| Windows capture through encode at 12 fps | Median | p95 |
| --- | ---: | ---: |
| Earlier v0.14 Windows build, scalar resize | 63.8 ms | 84.0 ms |
| Same build with SIMD scaling | 39.6 ms | 52.8 ms |
| v0.17 Windows preview, DXGI + SIMD + NVENC | 8.6 ms | 16.2 ms |

Single runs on one Windows PC, 2560×1440 input, 1280×720 output. The last run achieved 11.65 fps. Desktop content, concurrent load and upstream version varied. These measurements do not establish end-to-end latency, equivalent image quality or parity with macOS. Linux and macOS were not tested for this fork.

The [demo](https://github.com/Dolcruz/opendyv/releases/download/windows-preview.1/OpenDyv-Windows.mp4) shows a real session on a synthetic desktop with the microphone muted and input simulated. An idle section after the response was removed.

Based on Paul Otto's Apache-2.0 OpenDyv. Windows changes by Dolcruz with Codex assistance. This fork is independent of OpenAI and the upstream maintainers.
