# MyBRIR for macOS

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-blue.svg" alt="License: AGPL-3.0"></a>
  <img src="https://img.shields.io/badge/version-0.4.4b5-pink.svg" alt="Version 0.4.4b5 (beta)">
  <img src="https://img.shields.io/badge/build-cargo%20%2B%20release.sh-dea584.svg" alt="Build: cargo, app.sh, release.sh">
  <img src="https://img.shields.io/badge/platform-macOS%20%C2%B7%20Apple%20silicon-lightgrey.svg" alt="Platform: macOS on Apple silicon">
  <img src="https://img.shields.io/badge/core-Rust%20%28NEON%29-orange.svg" alt="Rust engine with NEON SIMD">
  <img src="https://img.shields.io/badge/drawing-Metal-7c3aed.svg" alt="Drawing with Metal">
  <img src="https://img.shields.io/badge/data-ASH%20Toolset-red.svg" alt="ASH-Toolset data">
</p>

<p align="center"><strong>Measure it. Synthesize it. Blind-test it.</strong><br>
A native macOS app that calibrates your headphones against speaker targets, synthesizes 4ch binaural BRIRs from real room/HRTF data, routes and records the sound of any app, plays object-based surround in a room you choose, and runs loudness-matched MUSHRA listening tests.<br>
<strong>Built on a high-performance Rust engine</strong>: BRIQ DSP processes the audio in real time with NEON SIMD, the window is drawn with Metal, and the whole app uses a few percent of one Apple silicon core.</p>

<p align="center">
  <img src="media/readme/graph.png" alt="MyBRIR's graph on macOS: left and right response with the preset and the Olive speaker target with its ±2.5 dB band, EQ nodes, and the Files panel on the left" width="100%">
</p>
<p align="center"><em>The graph: headphones, preset and BRIR in one picture, target band shaded, every EQ node draggable on the curve.</em></p>

## Why it is fast and light

- **Real-time DSP on Apple silicon:** the engine uses NEON in Rust, the convolution and EQ run on the audio thread with no allocation, locks or waiting, and one hour-long session without dropouts is the bar it is tested against.
- **Light while it plays:** with live sound, the graph and meters open, the app measured **2.0–2.6% CPU and about 45 MB** on an M1 with meters and spectrum moving at the display's full rate (factory preset, simulated sound as restless as music); with the window hidden, **0.5–0.9% CPU** and about 30 MB. Opening every panel once adds about 5 MB; while you drag, switch pages or make a room it needs more for a moment.
- **Quiet when idle:** nothing plays, no audio device is held, and the GPU is released a few seconds after the last frame.
- **Metal drawing:** the page is painted by the GPU in tiles that change only where something moved: dragging an EQ node takes 12 ms a frame instead of 46 with Core Graphics. Lists glide in layers of their own, so that scrolling draws only the strip that comes into view.
- **Room synthesis in a blink:** a new BRIR from 199 measured spaces takes about **16 ms** at high resolution on an M1, using threads, NEON and the GPU together.
- **Sound that is checked, not promised:** every number above is reproduced by the gates in the repository; generated rooms match the upstream ASH-Toolset golden files within −80 dB and the DSP within −100 dB.

Honest status: the CPU targets and the first hour of playback are still open; see [Status](#status).

<h2 id="spatial">Spatial audio in your room</h2>

**Play object-based surround mixes through your headphones, in a room you choose.** MyBRIR decodes E-AC-3 JOC object audio, places every sound on up to 24 virtual speakers around and above you, and renders them for your headphones.

<p align="center">
  <img src="media/readme/spatial.png" alt="Spatial player on macOS: twelve virtual speakers of a 7.1.4 layout around a measurement head, with the playlist and cover art beside them, the BRIR ready and the output meters at the bottom" width="100%">
</p>

- **Hear it in a room you choose:** build the speakers from any of the 199 measured spaces and your listener, not from one fixed virtual room.
- **A meter for each speaker:** level, mute, solo, polarity and delay of every one, in a tab under the graph.
- **Your EQ and effects included:** the headphone correction you already use applies here too.
- **Local and free:** nothing is uploaded; the files stay on your Mac.

## Analyze & calibrate

<p align="center">
  <img src="media/readme/headphones.png" alt="The Headphones tab on macOS: thousands of measured models on the left, the chosen one with its measurement and the diffuse field of its rig, the graph with the equalised response, and Auto EQ with strength and range" width="100%">
</p>

- **One window:** the rail switches **Graph / Capture / Spatial / MUSHRA**; the side panel holds the files, the room and the headphones, and the player bar at the bottom shows the track, transport, meters, DSP and limiter.
- **6,815 headphone measurements** of 4,864 models by 22 reviewers, from [AutoEq](https://github.com/jaakkopasanen/AutoEq), built in and without a network. Each has the diffuse-field response of the very rig it was measured on taken out, so that models measured on different heads can be compared and equalised to the same speaker target.
- **Speaker targets:** Olive et al. (default), Olive trained/untrained, Floyd Toole, Harman, Toole Fig. 13(a), Raw flat, −1 dB/oct tilt, drawn dashed with a shaded **±2.5 dB bounds band**.
- **Draw your EQ** right on the curve (drag · Shift-drag = shelf · right-click a node = filter type or delete · wheel = Q), or let **Auto EQ** do it: from a few broad filters to many narrow ones, and only between the frequencies you choose.
- **15-band PEQ workbench**, Effects menu (add, change and move any effect, in sections), Summing for BRIR channels, and undo and redo.
- **Four independent inputs:** headphone response · `.effetune_preset` · 4ch BRIR `.wav` · Equalizer APO `.txt`.
- **Export:** EffeTune preset, APO `.txt` and 4ch BRIR WAV, plus graph PNG and CSV.

## Capture

**Route the sound of any app through the full DSP chain in real time** and listen to the processed result on your headphones or DAC. Core Audio's process tap takes the sound of the apps you choose, so no virtual driver is needed.

<p align="center">
  <img src="media/readme/capture.png" alt="The Capture page on macOS: the sound that comes in as a waveform, red while it is recorded, and below it which apps are captured, the output, the behaviour and the sound engine" width="100%">
</p>

- **All apps, only some, or all but some,** to the output macOS uses or to a fixed one. Or only listen in: the apps are heard as ever, and MyBRIR shows and records them.
- **A recorder you can watch:** what comes in goes by as a waveform, left above and right below. FLAC, WAV, MP3, Opus or Vorbis; the last recording stays there and can be played from any place.
- **Self-healing:** if a device is unplugged, the speakers are restored, and a guard process brings the sound back after a crash (`kill -9`) within a fraction of a second.
- **Light and quiet:** the output device is opened only while something plays.

## ASH binaural studio

Synthesize your own 4ch BRIR, following upstream ASH-Toolset's `generate_integrated_brir` pipeline step for step.

- **199 acoustic spaces** and dummy heads or human HRTF listeners from the ASH catalog, or your own `.sofa` file.
- Per-speaker azimuth, elevation and gain, direct-sound gain, room target, driver-to-ear interaction and LF extension.
- Every change generates the BRIR by itself and loads it into the analyzer; **Export IR** writes a 4ch WAV (24-bit, 32-bit float, up to 192 kHz).
- Verified against the upstream fixtures in `golden/`.

## MUSHRA studio

ITU-R BS.1534-style blind testing, rendered and loudness-matched (BS.1770):

- Three modes: **EQ variations**, **Room/Listener variations**, and the full **EQ × Room/Listener** factorial.
- Hidden reference and ITU anchor in every deck; stimuli are shuffled, loudness-matched and rated 0–100.
- **Reveal & Analyze** ranks your scores, checks anchor and reference, and applies the winner to the analyzer in one click.

## Your rooms and settings on this Mac
- **Datasets to keep:** MyBRIR asks once whether to download ASH-Toolset's rooms (606 MB), its ready-made heads (66 MB) or both, with licences and credits. Stored rooms need no network; Settings, Data shows, updates and removes them. Without them, single files are loaded when needed.
- **Snapshots:** keep everything as it is now (effects, target, room and listener, loaded BRIR, colours) and go back to it later.
- **Backup to one file** and restore from it, checked completely before anything is replaced.
- **A flat start:** volume, room, two main PEQs and the channel corrections are there from the first start; **Reset** in the Effects menu brings them back, and Undo your own.
- **In the menu bar:** a small spectrum with the levels of both sides, your presets, and under **Effects** the whole stack. A click switches an effect at once, and the menu stays open.

## Settings

Look and feel (colourways that reach buttons, sliders and the graph, a background picture for dark and for light mode, the graph's colours), DSP options, and licence information, in a panel above the logo.

## Install

1. Download `MyBRIR-0.4.4b5-arm64.dmg` from the [v0.4.4b5 release](https://github.com/palipeli/MyBRIR/releases/tag/v0.4.4b5) and check its SHA-256 checksum.
2. Drag MyBRIR into Applications. The app is ad-hoc signed and not notarised: macOS asks for **Open Anyway** in System Settings the first time.
3. The first time sound is routed, macOS asks for permission to capture the sound of other apps. Nothing is recorded unless you press record.

Build from source (Xcode command line tools and Rust):

```sh
crates/mac-app/app.sh            # target/MyBRIR.app, runs without this folder
crates/mac-app/release.sh        # target/dist/MyBRIR-VERSION-arm64.dmg and its checksum
```

Requirements: an Apple silicon Mac. macOS 14.4 or later is assumed, not yet confirmed on every release.

## Status

Version **0.4.4b5** is a beta, tested with simulated sound. Verified so far: lower full-chain latency (`1.5 ms` limiter lookahead, `16`-frame baseline split-queue reserve, `24`-frame trim deadband, `0.1 s` initial trim window, default `256`-frame buffer), hybrid real/complex Accelerate vDSP convolution (`briq 1.2.0`: `vDSP_fft_zrip` for Mono/Independent and `vDSP_fft_zip` for TrueStereo, time-distributed slicing for `>= 8,192`-frame stages with 0 ms added latency, NEON steady-state gain), proactive high-load overload protection and faster `AdaptiveReserve` step-up, reduced memory footprint (`madvise` idle scope pages, disk-backed `Brir::from_wav` channels, freed `Kept`/hidden backdrop contents), restored Liquid Glass slider/segmented-thumb/record-morph/button-press spring animations (respecting Reduce Motion), plus all previous 0.4.4b stability, preset, room synthesis, Capture, Spatial, and menu bar features.

Still open, measured or to be measured on real hardware:

- CPU below 0.5% in the background (`0.44–0.50%` without room, `0.65–0.75%` with room using Power efficiency `max`) and below 1% with the graph open (`1.65–2.04%` so far).
- Open-window memory (`44–48 MB` at rest, `37–38 MB` covered/closed, `31–33 MB` hidden) and synthetic 5/sec rapid menu sweeps (`9–11%` avg).
- This version with real sound: capture with chosen apps and a fixed output, and the sound coming back after a crash.
- One hour of playback without dropouts, unplugging, Bluetooth and sleep.
- The blind test end to end, and the first-run guide.

## Credits & Licence

MyBRIR for macOS is licensed under the **AGPL-3.0**, like the web app whose cores it shares.
The web app is at [palipeli/pubicBRIReq](https://github.com/palipeli/pubicBRIReq) and is the reference for look, features and sound.

Headphone measurements via [AutoEq](https://github.com/jaakkopasanen/AutoEq) by Jaakko Pasanen (MIT), made by the reviewers it names; what was measured of the rigs' diffuse fields is credited in the app.
ASH-Toolset synthesis follows upstream by Shanon Pearce; SOFA/HRTF data via [sofacoustics.org](https://sofacoustics.org) and the ASH catalog labs; DSP semantics from EffeTune; speaker targets after Olive, Toole/Floyd and Harman.
Object-audio decoding by [OpenJOC](https://github.com/chyinan/OpenJOC) (Apache-2.0).
Limiter after the compressor of Chromium's Blink (BSD, notice in `crates/briq`).
Performance contributions by **tempora** in the web app.

Social preview for link cards: `media/social-card-mac.png`.
