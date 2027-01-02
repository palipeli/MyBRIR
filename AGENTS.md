# AGENTS.md: MyBRIR for macOS

Native macOS version of MyBRIR (EQ, room and spatial sound), for coding agents and humans. The web
app is another project, `~/Public/pubicBRIReq` (`github.com/palipeli/pubicBRIReq`): it is the
reference for look, features and sound. **Never change it from here** (owner decision 2026-12-31).

## Rules

- **Do not assume: research, measure, validate.** Check upstream behaviour and numbers before a change.
- Rust only: no webview, no WASM, no JS in the app (the `.mjs` files are test tools). **No WASM file in the repository**
  (owner, 2026-12-31).
- **Commit each finished step** (owner, 2026-12-31), only when its checks pass, and push it to
  `github.com/palipeli/MyBRIR` (public; account `palipeli`, never another one). No failure is hidden: errors are shown, there are no silent fallbacks.
- The audio thread neither allocates, frees, locks nor waits (tested in `mac-core/tests/sound.rs`).
- No third-party trademarks for object audio: "Spatial", "E-AC-3 JOC".
- **This folder stays below 30 GB** (owner, 2027-01-02): `du -sh .` after larger builds; `target/debug` and `target/*/incremental` are what
  grows. Nothing but build output goes without asking: separate local git worktrees may have changes that are nowhere else.
- `test_suite/`, `golden/` and `tests/reference/` are read-only. Never relax a numeric gate.
- **Ask the owner before any test that plays or captures sound**, shows a permission question, or
  changes an audio device. See "after a rebuild" below for what went wrong once.
- Bit-identity with the web app is not required, its gates are: at most -100 dB (`briq`), -80 dB
  (`ash-core`, generated rooms).

## Current work: 0.4.4b5 (owner, 2027-01-02)

Full-chain latency reduction, background CPU optimization, proactive spike protection, memory reduction, and Liquid Glass slider/button spring animations (simulated sound only; `VERSION` bumped `0.4.4b → 0.4.4b5`, `briq` bumped `1.1.0 → 1.2.0`):
- [x] **Step 1. `briq 1.2.0` hybrid real/complex FFT, `1.5 ms` limiter & large-stage slicing (`3594e79`)**:
  - `limiter.rs`: `DELAY_SECONDS` `0.003 → 0.0015 s` (`72` fr @ `48 kHz`, `-50%`); added `clamps_step_transient_across_block_sizes`.
  - `fft.rs` & `convolver.rs`: hybrid Accelerate FFT (`vDSP_fft_zrip` split-complex `SpectraReal` for `Mono`/`Independent` — `-50%` MACs/IR memory and zero spills; `vDSP_fft_zip` `Spectra` for `TrueStereo` to avoid 28-reg stack spills). Both paths support time-distributed slicing (`>= 8,192`-fr stages when `block >= 8 * latency && prev >= 2 * latency`, `0 ms` added latency), conditional `head_taps`/`head_hist` (`Latency(0)` only), calibrated `Step::cost_for(is_complex)`, and `stage_end` partition clamping. Fixed `nmadd_high` typo in `TrueStereo` `late` high `s3` (then moved `TrueStereo` to `Spectra`). Kept `quiet_from` at `-3.7` after `-3.3` gave `-99.2 dB` on `a_change_unfolds_them_without_a_gap`.
  - `lib.rs`: optional `Work::scratch` and skipped upfront `IrOp` staging vecs on `Engine::fixed` `alone`.
  - `pace` vs baseline `d301481`: `128` fx+lim `1.37% → 1.26%`, fx+room+lim `1.73% → 1.64%`; **`256` fx+lim `1.00–1.07% (262 ins/fr) → 0.85% (200 ins/fr, -24% ins)`**, fx+room+lim `1.25–1.31% → 1.24% (354 ins/fr)`; `512` fx+lim `0.64–0.75% (170 ins/fr) → 0.59% (149 ins/fr)`, fx+room+lim `1.05% → 0.97% (291 ins/fr)`; `1,024` fx+lim `0.48% → 0.43%`, fx+room+lim `0.78% → 0.73%`.
  - `fold` (E-core eff cyc/fr): `256` no room `103 → 82`, **room `477 → 163` (`2.9×` faster)**; `512` no room `79 → 67`, room `156 → 143`.
  - Gates: `briq` 24/24, `briq.mjs` 44/44 (`full_chain_noise -126.74 dB`), `briq-edits.mjs` PASS (`-128.6` to `-129.0 dB`).
- [x] **Step 2. Queue cushion, proactive overload protection, mono fold & idle `madvise` (`7a9ea8e`)**:
  - `mac-audio/src/route.rs`: `RESERVE` `32 → 16` fr (`0.33 ms`), `TRIM_DEADBAND` `48 → 24` fr (`0.5 ms`), `FIRST_TRIM_FRAMES` `12,000 → 4,800` (`0.1 s`); `AdaptiveReserve::on_underrun()` jumps straight to `>= 128` fr (`mac-audio` 10/10, `guard` 3/3).
  - `mac-core/src/mixer.rs`: NEON steady-state `Gain::apply`; skipped `~300 ms` `Program::cost()` benchmark in `Desk::reblock()` when `was_folded && block >= old_block`.
  - `mac-core/src/follow.rs` & `tests/follow.rs`: added `PROTECT_LOAD = 0.65`, `PRESSURE_LOAD = 0.35`, `high_load_streak >= 2`, and `1.0 s` poll under pressure (`proactive_high_load_steps_up_before_gaps_and_recovers`; `follow` 18/18).
  - `mac-core/src/{chain,sound,brir,scope}.rs`: `"mono"` 1-ch folded IR when `!both_ways && paths[0] == paths[3]`; `Samples::aside` in `Brir::from_wav()`; `Scope::rest(bool)` using macOS `madvise` (`MADV_FREE_REUSABLE`/`MADV_FREE_REUSE`) on page-aligned interior spans of `sides` (`sound` 15/15, `deck` 3/3, `service` 9/9, `joc` 2/2, `record` 4/4).
- [x] **Step 3. Window surface & backdrop release (`2c43951`)**:
  - `mac-app/src/window.rs`: `put_away()` calls `s.kept.borrow_mut().1.forget()`, and when `off == true` clears `s.picture.setContents(None)` (disabled-actions `CATransaction`) and sets `s.shown.set(None)` (leaving covered Mission Control thumbnails intact). `bring_back()` restores the backdrop if `s.shown.get().is_none()`.
  - `closed`: `27.1 MB` covered, `27.5 MB` closed, `0 of 5184000 pixels differ` on uncover and reopen.
- [x] **Step 4. Restored Liquid Glass slider/button springs & default `256` fr (`f0a96fb`)**:
  - `mac-app/ui/app.css`: restored `.lg-seg-thumb`, `.lg-seg-btn`, `.rec-btn>i` morph, and tactile `.lg-btn` (`transform` only) spring transitions; kept `.rail-group::before`, popovers, tooltips, cards, and inputs `transition: none !important;` so `tab/drawer sweep` stayed at `13.69%` avg (vs `24.70%` with `.rail-group::before` animated); moved `[data-still]` Reduce Motion rule after `.lg-btn`.
  - `page/src/app/{controls,settings,capture}.rs`: added `segmented_thumb_at(..., slides)` (snaps on open/mount/resize and restores stylesheet transitions via `after(0, ...)`; glides on user clicks).
  - `mac-app/ui/index.html`: defaulted `#liveLatencyHintSelect` to `balanced` (`256 frames`).
  - `mac-app/src/check.rs`: added `POWER=off|balanced|max` env support in `live` and `MYBRIR_PART=slider_anim`.
- [x] **Step 5. Release `0.4.4b5` verification (M1, simulated sound, `MYBRIR_NO_PICTURES=1`)**:
  - `briq.mjs` 44/44 PASS (`-126.74 dB`), `briq-edits.mjs` PASS (`-128.6` to `-129.0 dB`), workspace quick tests PASS.
  - `memory`: `live 42.8 MB`, `all opened 60.5 MB`, `Spatial 63.9 MB`, **`covered 30.6 MB`** (`-4.1 MB` vs half-latency), **`closed 30.5 MB`** (`-4.9 MB` vs half-latency).
  - `LIVE=hidden`:
    - `POWER=off BLOCK=balanced` (`256` fr, no room): **`0.92%` CPU** (`simulated device 0.81%, main 0.07%, 192 wakeups/s`), **`27.0 MB`** (baseline `0.81% / 33.4 MB`, `-6.4 MB` RAM; `0.39%` is the fixed 187.5 Hz wakeup floor and `0.25%` is the 46-band PEQ convolver).
    - `POWER=off BLOCK=playback` (`512` fr, no room): **`0.70%` CPU** (`0.68%` in standalone run; `simulated device 0.58%, main 0.08%, 98 wakeups/s`), **`29.3 MB`** (`28.1 MB` standalone).
    - `POWER=off BLOCK=balanced ROOM=1` (`256` fr + room): `1.37%` CPU (`1.28%` standalone), **`29.8 MB`**.
    - **`default ROOM=1` (`1,024` fr bg + room): `0.70%` CPU** (`simulated device 0.60%, main 0.06%, 52 wakeups/s`, **`-20%` vs half-latency `0.88%`**), **`29.9 MB`**.
  - `motion`: 100% PASS (`0 px diff`, `room`/`back`/`opened`/`below`/`menu`/`no menu`/`settings`/`no settings`/`spatial`/`graph`: `0 frames of ours meanwhile`, Reduce Motion `0 layers`).
  - `smooth`: `60 fps / 0–1 gaps / 0.1 ms median`, `menu sweep 13.72% avg / 20.50% peak`, `tab/drawer sweep 13.69% avg / 23.98% peak`.
  - `menubar`: 100% PASS (`telemetry ["DSP 0.1%", "50 ms"]`, `0.58%` meter cost, `0.17%` idle open, `36.6 -> 36.7 MB` over 12 opens, `<= 12 ms`).
  - `settings`: 100% PASS.
  - `slider_anim`: idle `0` frames PASS, `#toolModeEqBtn` starts animation PASS, settles `animating=false post_frames=0` PASS; Reduce Motion reported `animating=false frames=2` (instant click/canvas redraw, no CSS transition).
  - Disk: `26G` (`< 30 GB`).

## Current work: Half-latency full-chain (owner, 2027-01-02)

Cut every MyBRIR-owned latency component by >= 50% across all buffer/Power efficiency settings while keeping memory below previous releases (simulated sound only; macOS `coreaudiod` tap age `~23–32 ms` and `1,024`-frame aggregate safety offset are OS-fixed):
- [x] **Convolver & limiter (`briq`: `lib.rs`, `limiter.rs`, `convolver.rs`)**:
  - Fixed `timing()` trap so `host_block = 128` runs `Timing::InStep(128)` (`0.0 ms` instead of falling back to `Latency(1024)` = `+21.3 ms`).
  - Exported `LIMITER_DELAY_SECONDS = 0.003` (`3.0 ms` / `144` fr, `-50%` from `6.0 ms`; covers `1.0 ms` attack + `2.5 ms` detector) while keeping `RING = 2048` so `1,024`-fr blocks stay on the resting fast path.
  - **Fixed `Step::cost()` integer-division bug** (`(self.block / 512) as f64` evaluated to `0.0` at `128`/`256`, yielding `log2(0) = -inf` so `build_ladder` ran one flat 128/256-fr stage across the whole 26,424-tap room!). Fixed to `self.block as f64 / 512.0`: `pace 128` folded **`4.18%` (`1,812 ins/fr`) → `1.57%` (`480 ins/fr`, `3.8×` fewer ins)**; `pace 256` folded **`2.59%` (`946 ins/fr`) → `1.23%` (`354 ins/fr`, `2.7×` fewer ins)** (`briq` 22/22, `briq.mjs` 44/44, `briq-edits.mjs` `-128.6` to `-129.0 dB`).
- [x] **Halved queue cushion & smaller cache-friendly ring (`mac-audio/src/route.rs`)**:
  - Lowered `MAX_FRAMES` `4096 → 2048` and split `RingBuffer` `8 × 4096 → 4 × 2048` (`256 KB → 64 KB`, `-224 KB`/route).
  - Lowered `RESERVE` `64 → 32` fr (`0.67 ms`), `TRIM_DEADBAND` `128 → 48` fr (`1.0 ms`), `startup_need` `2 × want → want + reserve * ch` (`-50%` to `-74%`), and added fast `0.25 s` initial trim window after start/resize (`mac-audio` 10/10, `guard` 3/3).
- [x] **Halved defaults & settings (`mac-core`, `page`, `ui/index.html`)**:
  - `liveLatencyHintSelect`: `interactive` **`128` fr**, `balanced` **`256` fr**, `playback` **`512` fr**.
  - `settingsPowerMode` (`bg_block`): `balanced` **`512` fr**, `max` **`1,024` fr**.
  - `chain::folded()` uses active `block`; `chain::latency()` default `1024 → 256`; `Follow` default `block` `512 → 256` with `128 → 256 → 512 → 1024 → 2048` step-up & cooldown (`follow` 17/17, `sound` 15/15, `service` 9/9).
  - `capture.rs` & `menubar.rs` import `mac_core::sound::LIMITER_MS` (`3.0 ms`).
- [x] **Release measurements (M1, simulated sound)**:
  - `pace`: `128` fr folded `1.57%` (`480 ins/fr`), `256` fr folded `1.23%` (`354 ins/fr`), `512` fr folded `0.96%` (`303 ins/fr`), `1,024` fr folded **`0.74%` (`226 ins/fr`; `0.48%` no room)**.
  - `menubar` live click-to-sound: **`heard after [2, 4, 1, 4, 4, 4, 2, 4] ms`** (down from `[11, 22, 1, 19, 2, 13, 10, 21] ms`, **`5.5×` faster max**!), idle open `0.16%` CPU, **`37.3 → 37.3 MB`** over 12 opens (`-3` to `-4 MB` vs `0.4.2b`–`0.4.4b`).
  - `memory`: **`live 42.2 MB`**, **`all opened 58.4 MB`**, **`room peak 99.2 MB`**, **`covered 34.7 MB`**, **`closed 35.4 MB`** (beats `0.4.2b`/`0.4.3b`/`0.4.4b` on every resting state!).
  - `LIVE=hidden` (`1,024` fr bg): `0.62%` CPU / **`29.7 MB`**; `LIVE=hidden ROOM=1` (`1,024` fr bg): `0.88%` CPU / **`30.3 MB`** (RAM down `-5.0 MB` vs `0.4.4b`; CPU reflects `2×` wakeup rate of `1,024` vs `2,048` fr bg). Disk: `24G`.

## Current work: 0.4.4b (owner, 2027-01-02)

Stability & resource efficiency (crackle prevention under system spikes without adding steady-state CPU, wakeups, baseline latency, or extra buffers; simulated sound only):
- [x] **Shared `Weak<Vdsp>` FFT setup (`crates/briq/src/convolver.rs`)**: reuses one immutable Accelerate `FFTSetup` across all active convolvers (fold/reblock/crossfade/Spatial), avoids rebuilding twiddles on transitions, and frees automatically when the last convolver drops (`vdsp_setup_is_shared_and_released_when_idle` PASS; `briq` 22/22).
- [x] **`mac-audio` ring buffer, zero-copy hook & HAL (`hal.rs`, `output.rs`, `route.rs`)**:
  - Cached `mach_timebase_info` in `OnceLock` (`hal::ticks_to_ms`).
  - Clamped initial buffer sizes via `hal::clamp_buffer` in `Route::start` and `Output::start`.
  - Added backwards-compatible `Process::process_fast` hook to skip `highest()` and two copy passes on stereo callbacks.
  - Replaced `stats.calls.load` with local `has_flowed: bool` (-1 atomic load/callback; preserves 2-block startup fill cushion).
  - Added `TRIM_DEADBAND = 128` to skip pointless 1 Hz micro-trims and drift clicks.
  - Kept `RESERVE = 64` baseline; added fault-path-only `AdaptiveReserve` (doubles on underrun up to `1024`, decays `-64` per 15 clean seconds) plus `overruns`, `underruns`, `late`, and `reserve` counters on `Stats` and smooth `fade_out_last` on `odd`/oversized buffers (`mac-audio` 10/10, `guard` 3/3).
- [x] **`mac-core` zero-copy `Mixer`, overload protection & safety guards (`mixer.rs`, `real.rs`, `sound.rs`, `follow.rs`, `service.rs`, `deck.rs`)**:
  - Added fused NEON `Mixer::process_interleaved_stereo` (single-pass SIMD peak + deinterleave straight into `work`, direct `write_out` slices, bypass shortcut, zero allocs) and smooth 64-frame `fade_out_misfit` (`sound` 15/15).
  - Trimmed `Program::cost()` from `6 × 0.1 s` to `1` warmup + `3 × 0.05 s` (`4×` smaller fold CPU spike).
  - Kept `LOOK_BG = 5.0 s`; added gap-triggered in-place `512 -> 1024 -> 2048` overload step-up with 45 s clean cooldown (`overload_gaps_step_up_block_in_place_and_restore_after_cooldown`), deferred `Desk::rest()` under load/recent faults (`folding_is_deferred_while_audio_load_is_high`), and fixed silently swallowed `System::resize` failures with error reporting + 5 s retry backoff + desk re-sync (`resize_failure_is_reported_and_desk_stays_synced`; `follow` 17/17).
  - Guarded `Duration::from_secs_f64` against non-finite values (`service.rs`) and corrupt repeating tracks against 100% CPU loops (`deck.rs`: `repeat_stops_if_seek_returns_no_frames`; `deck` 3/3, `service` 9/9).
- [x] **BRIR synthesis CPU headroom (`crates/ash-gen/src/crew.rs`)**: reserves 2 cores on 8+ core Macs (1 on 4–7 cores) and adds `each_with_qos` (`QOS_CLASS_UTILITY` for background work; `ash-gen` 12/12).
- [x] **Allocator lock hygiene & OS memory-pressure hook (`mac-app`: `memory.rs`, `window.rs`, `system.rs`)**:
  - Tracked `ungiven` / `UNGIVEN` mirror in `Packed`; `give_back_if_needed(false)` skips `malloc_zone_pressure_relief` when `< 1 MB` large allocs occurred and skips locking/scanning `FREE` when `UNGIVEN == 0` (`memory` 3/3).
  - Registered `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` (`WARN | CRITICAL`) on the main queue triggering `window::pressure_relief(&view)`.
- [x] **Release 0.4.4b verification**
  - `cargo test --profile quick --workspace --exclude core-gates -- --test-threads=1`: PASS.
  - `node tests/briq.mjs`: 44/44 PASS (`full_chain_noise -126.74 dB`). `node tests/briq-edits.mjs`: PASS (`-128.6` to `-129.0 dB`).
  - `pace 512`: `effects, limiter` `169 ins/fr`, `effects, room, limiter` `305 ins/fr`. `pace 2048`: `effects, limiter` `100 cyc/fr` (`118 ins/fr`), `effects, room` `162 cyc/fr` (`191 ins/fr`), `effects, room, limiter` `164 cyc/fr` (`209 ins/fr`).
  - `release` UI checks (`target/release/mybrir --check /tmp/mybrir-stab`): `LIVE=hidden` **`0.47%` CPU / `29.3 MB` / `0.0 MB` pictures**, `LIVE=hidden ROOM=1` **`0.50%` CPU / `35.3 MB` / `0.0 MB` pictures** (down from `0.71–0.75%`), `memory` **`live 43.0 MB` / `Spatial 59.0 MB` (down from `77.3 MB`) / `covered 34.3 MB` (down from `40.1 MB`) / `closed 43.5 MB`**, `smooth` `60 fps` / `0 gaps` / `0.1 ms` median, `menubar` **`0.16%` idle open (down from `0.19%`), `41.4 -> 41.5 MB` over 12 opens, `<= 9 ms`**. Disk: `24G`.

## Current work: 0.4.3b (owner, 2027-01-02)

Checklist (simulated sound only; committed and pushed per finished step):
- [x] **Fix 1. EQ filter context menu (`#eqDotTypeMenu`)** (`e905bc1`)
  - Replaced non-firing `list.set("onclick", ...)` with delegated `id("eqDotTypeMenuList").on("click", ...)` backed by `MENU_HIT` (`crates/page/src/app/graph.rs`); cleared `MENU_HIT` in `close_menu()`.
  - Fixed stretched width with `#eqDotTypeMenu { width: 176px; }` and `#eqDotTypeMenu button { transition: none !important; }` (`crates/mac-app/ui/app.css`).
  - Routed `RightMouseDown`/`RightMouseUp` in `check.rs` `real()` and added `MYBRIR_PART=eqmenu`: width `176.0 px`, High shelf updates type and closes menu, Delete disables band 0 and resets gain to `0` and closes menu; Dark & Light screenshots visually inspected.
- [x] **Fix 2. Seamless Power efficiency background buffer switching** (`14dc655`)
  - Added `hal::clamp_buffer` (`kAudioDevicePropertyBufferFrameSizeRange`), `Output::resize`, `Route::out_id`, and in-place `Route::resize` (`crates/mac-audio/src/route.rs`) so switching buffer sizes never stops IOProcs or destroys the process tap (`CATapMuteBehavior::MutedWhenTapped` stays active, eliminating the unmuted negative-preamp volume spike).
  - Added raised-cosine `fade_in_interleaved`, `fade_out_interleaved`, `crossfade_trim_interleaved`, and zero-alloc `trim_tail` in `route.rs` (`ring_buffer_fades_and_trim_crossfade_avoid_step_jumps` PASS).
  - Tracked per-engine `InStep` divisor (`active_step`) and modulo guard in `crates/mac-core/src/mixer.rs`; added `Desk::block`, `Desk::ready_for_block`, and `Desk::reblock` (crossfades `Place::Effects` in place, preserves `Place::Output`/limiter state and fold state).
  - Wired `System::resize` in `follow.rs`, `real.rs`, and `simulated.rs` (atomic `block`/`frames` resize), opportunistic quiet switch (`BG_QUIET_WAIT = 2.0 s` below `-54 dBFS`), `apply()` before `reblock()`, and fixed `calm` early-return so it respects `bg_wait`/`shrink_wait`.
  - Gates: `mac-audio` 6/6, `guard` 3/3, `mac-core` lib 8/8, `deck` 2/2, `follow` 14/14 (incl. `power_efficiency_switches_background_block_after_grace` and `shrink_waits_for_effects_ring_out_before_resizing`), `service` 9/9, `sound` 14/14 (incl. `reblock_preserves_gain_and_smoothness` with `-12 dB` preamp + Michelle preset + reference room, unfolded & folded, `< -100 dB`, zero audio-thread allocs, no spike; `folded_effects_sound_the_same` passed on rerun after parallel load noise).
- [x] **Fix 3. Preset profiles retain loaded BRIR WAV & room configurations** (`2ee82f4`)
  - Split `ROOM_VALUES`, added `room_config()`, silent `apply_room_config()` (no `change` events, calls `ash_synth::cancel_auto()` before/after so auto-synthesis cannot overwrite restored BRIR), and `restore_brir_provenance()` (`crates/page/src/app/persist.rs`).
  - Exposed `getRoomConfig`, `applyRoomConfig`, `restoreBrirProvenance`, and `clearProfileBrir` on `window.__peqBridge` (`crates/page/src/app/bridge.rs`).
  - Fixed `new File([blob], ...)` in `crates/page/src/preset_library.rs` (bare `blob` previously yielded a 0-byte file and `"File is too small to be a valid RIFF WAV."`), added optional `roomConfig` field on `Entry`, restores room config before loading BRIR, restores provenance after, clears BRIR for dry profiles, and calls `recalculateAll` otherwise.
  - Verified with `MYBRIR_PART=preset_brir`: Profile A restores 26,424-frame BRIR WAV (no error toast), BRIR settings (`20ms`, `coherent`, `LL_RL_LR_RR`, `norm=false`), and ASH room settings (`dg=-4.5`, `xover=95`, `auto=false`); Profile B clears BRIR and restores dry settings; IndexedDB round-trip persisted `422,828`-byte `brirBlob` and `roomConfig`.
- [x] **Release 0.4.3b verification**
  - `cargo test --profile quick --workspace --exclude core-gates -- --test-threads=1`: PASS.
  - `node tests/briq.mjs`: 44/44 PASS (`full_chain_noise -126.74 dB`). `node tests/briq-edits.mjs`: PASS (`-128.6` to `-129.0 dB`).
  - `release` UI checks (`target/release/mybrir --check /tmp/mybrir-043b`): `eqmenu` PASS (`176.0 px`), `preset_brir` PASS, `LIVE=hidden` **`0.42–0.47%` CPU / `27.2–29.1 MB` / `0.0 MB` pictures**, `LIVE=hidden ROOM=1` **`0.71–0.75%` CPU / `29.0–32.3 MB` / `0.0 MB` pictures**, `backup` PASS (`opened again, the same: []`), `capture` PASS, `menubar` PASS (`0.19%` idle open, `40.3 -> 40.3 MB` over 12 opens, `<= 11 ms`), `sweep SIZE=0` PASS (`56/56`, `0` faults, slowest `40.2 ms`), `settings` PASS (note: transient macOS WindowServer `[0, 0, 0]` readback glitch appeared once on `without any strength` in the chained run and once on `narrow, light by system` on rerun; `without any strength` passed `[24, 29, 36]` on rerun).

## Current work: 0.4.2b (owner, 2027-01-02)

Owner decisions (2027-01-02) before starting:
1. **Background/hidden audio capture CPU**: target `< 0.5%` verifiable from Activity Monitor / Task Manager (fixing 2-3% spikes). Expose background block-size / power-saving mode in Settings -> Sound engine under **Power efficiency** settings.
2. **Memory target**: `<= 40 MB` where possible (both hidden/background/at rest and open with Settings/room without quality loss), especially after BRIR generation, PEQ UI/undo-redo, and opening Settings. Brief `> 100 MB` spike during BRIR generation is allowed if it reverts back to as low as possible right afterward.
3. **Menu-to-menu CPU**: target `<= 3%` max CPU during intense UI navigation sweeps; prefer native Core Animation transitions over per-frame CSS transitions while preserving smoothness and snappiness.
4. **Scrolling smoothness**: supersedes the 2027-01-01 note ("no more work on scrolling"); eliminate CPU spikes and whole-frame fallbacks while keeping scrolling smooth.
5. **Settings panel**: reduce overall CPU and memory when opening and switching tabs.
6. **Downloadable contents**: better handling of downloads and failure recovery (ASH datasets, SOFA listeners, on-demand fetches).
7. **Menu bar item**: visual polish with strong symmetry and very low resource usage; replace `"Capturing all apps..."` with live **chain CPU usage and total latency** (full status in tooltip).
8. **Testing & release**: simulated sound only (never play/capture real sound, show permission dialogs, or change audio devices). Record measurement findings and commits in `AGENTS.md` for every step; commit and push each finished step to `github.com/palipeli/MyBRIR` (`palipeli`); bump `VERSION` (`0.4.1b` -> `0.4.2b`) once all automated gates pass.
9. **`briq` version**: bump `crates/briq` independently (`1.0.0` -> `1.1.0`) — **not** from upstream `pubicBRIReq`, because it is specialized for this project only.

Checklist (tick only when verified, measured, committed, and pushed):
- [x] **P1. Background capture CPU (< 0.5%) & Power efficiency settings** (`216cef9`)
  - Replaced `briq` handwritten FFT with Accelerate `vDSP_fft_zip` on Apple silicon macOS (`crates/briq/src/convolver.rs`, `crates/briq/src/fft.rs`: `products_split`, `add_mirrored_split`, `unload_split`, `add_scaled_split`, keeping the tiled `fp16fml` late tail and all existing WASM/non-macOS code untouched). Standalone M1 E-core FFT bench (fwd+inv): `1.52–1.67×` fewer cycles and `2.38–2.91×` fewer instructions across `n=1024..32768` (`n=4096`: `56,099 -> 33,510 cyc`, `148,127 -> 51,680 ins`).
  - NEON-vectorized `highest()` and stereo `write_out()` in `crates/mac-audio/src/route.rs` and stereo deinterleave in `crates/mac-core/src/real.rs`; removed single-writer atomic RMWs from callback `Stats`.
  - Fixed `Program::cost()` in `crates/mac-core/src/sound.rs` to copy a pre-filled seed buffer instead of rewriting `work` inside the timed loop (restored folding of `effects, limiter` at 512 frames: `204 -> 170 ins/fr`).
  - Added **Power efficiency** card in Settings -> Sound engine (`settingsPowerMode`: `off`, `balanced` 1,024 fr, `max` 2,048 fr, default `max`; symmetric 2×2 `#settingsSound` grid in `ui/app.css`), persisted in `mybrirOutput` (covered by `vault::SETTINGS`). Wired `bg_block` + `BG_WAIT = 5.0 s` grace period + `requested_block` guard + `LOOK_BG = 5.0 s` in `crates/mac-core/src/follow.rs` (unit test `power_efficiency_switches_background_block_after_grace`).
  - `release` measurements (M1, simulated sound, Michelle preset + reference room):
    - `pace 512`: `effects, room, limiter` folded `367 -> 303 ins/fr` (`-17.4%`); `effects, limiter` `204 -> 170 ins/fr` (`0.56%`).
    - `pace 1024`: `effects, room, limiter` folded `316 -> 223 ins/fr` (`-29.4%`); `effects, limiter` `171 -> 130 ins/fr` (`0.47%`).
    - `pace 2048`: `effects, limiter` folded `164 -> 117 ins/fr` (`-28.7%`, `0.36% -> 0.34%`); `effects, room, limiter` folded `251 -> 204 ins/fr` (`-18.7%`, `0.64% -> 0.56%`, `167 cyc/fr @ 1.4 GHz`).
    - `fold 2048` (E-core): no room `141 -> 61 cyc/fr` (`-113.6 dB`), with room `230 -> 108 cyc/fr` (`-110.8 dB`).
    - `LIVE=hidden`: **`0.74% -> 0.44%` CPU** (`-41%`, `< 0.5%` target met, `28.5 MB`).
    - `LIVE=hidden ROOM=1`: **`1.12% -> 0.75%` CPU** (`-33%`, `29.1 MB`; includes ~`0.19%` simulated device thread overhead over `pace 2048`'s `0.56%`).
  - Gates: `briq`, `mac-audio`, `mac-core` (incl. zero-alloc `sound.rs` & `follow.rs` tests), `core-gates` (`briq`, `ash-core`, `app-core`, `r2-oracle`, `briq-compiler`), `briq-edits` (`-128.6` to `-129.0 dB`), `settings`, `capture`, `backup` ALL PASS. Disk: `25G`.
- [x] **P1b. Update `briq` version (`1.0.0` -> `1.1.0`, MyBRIR-specialized)**
  - Bumped `crates/briq/Cargo.toml` to `1.1.0` (project-specific description; `abi_version()` stays `1`), added `briq::VERSION`, re-exported as `mac_core::BRIQ_VERSION`, wired into `page/src/app/engine.rs` (`engineInfo.version`, error string, and `"variant": "NEON + vDSP"` on Apple silicon macOS), and documented independence from upstream `pubicBRIReq` in `UPSTREAM.md`.
  - Gates: `cargo test --profile quick -p briq -p mac-core -p page --lib` and `tests/briq.mjs` (44/44 pass, `full_chain_noise -126.74 dB`).
- [x] **P2. Memory handling (<= 40 MB target: post-BRIR, hidden, PEQ/undo-redo, long use)**
  - Dropped `ash-gen` Metal `gpu`, `reference_db`, and `average` caches in `Generator::release()` (`crates/ash-gen/src/synth.rs`), keeping only the listener's `grid` until `release_grid()`.
  - Cancelled `GRID_TIMER` and called `ash_host::release_grid()` immediately on `ash_synth::on_hidden()` (`crates/page/src/app/ash_synth.rs`).
  - Added `BusyGuard` RAII cleanup for finished `BUSY` map entries and cleared `ROWS` + dead `Weak` entries in `MATRICES` inside `ash_data::release_caches()` (`crates/page/src/app/ash_data.rs`).
  - Emptied retired, non-in-use drained `IOSurface`s (`tiles::empty(&s)`) in `Pool::keep()` (`crates/mac-app/src/metal.rs`) and drained idle `tiles`/`lives`/`veils` spare pools in `window.rs` `rest_later()`.
  - Deduplicated/shared unchanged `settings` and `brir` JSON via `Rc<JsString>` in `crates/page/src/app/undo.rs` (`Snapshot::take()` and `load_history()`), matching `LAST_IEM`.
  - Diagnosis (`DETAILS=1 NODES=1 ROUNDS=2 longuse`): `held` detached DOM nodes = `0`, DOM node count stable (`6,621`), resting window pictures stable (`12.3 -> 12.5 MB`), `Packed` small blocks stable (`9.3/11.3 -> 10.7/14.8 MB`). Open-window `phys_footprint` holds ~`12 MB` compacted IOSurfaces + ~`11–15 MB` small blocks + ~`21–25 MB` heap/frameworks (~`44–48 MB` open at rest; hidden/closed is `31.4–37.5 MB`).
  - `release` measurements (M1, simulated sound):
    - `longuse` (`ROUNDS=2`, `release`): `50.7 -> 54.1 -> 57.1 MB` -> **`47.9 -> 54.7 -> 54.6 MB`** (`-0.1 MB` growth round 1->2, **`heap in use` `56.5 -> 42.8 MB`**, `-13.7 MB`).
    - `memory`: `live` `43.5 MB`, `all opened` `61.7 MB`, `room peak` **`97.0 MB`** (`< 100 MB`), `27 s post-room` `48.3 MB`, `Spatial` `77.3 MB`, `covered` **`40.1 MB`**, `closed` **`37.5 MB`** (`<= 40 MB` met).
    - `LIVE=hidden ROOM=1`: **`31.4 MB`**, `0.0 MB` pictures, **`0.71%` CPU** (down from `0.75%`).
  - Gates: `ash-gen`/`page`/`mac-app` unit tests, `window` (3/3 pass, 0 px diff), `memory`, `LIVE=hidden ROOM=1`, `tests/ash-golden.sh` (0/12 failed, `G3 -111.7 dB`, `G1 -95.9 dB`, `G5 -89.6 dB`). Note: open-window `longuse` resting `54.6 MB` remains above the `40 MB` target due to ~`12 MB` live window surfaces and ~`15 MB` small blocks + frameworks. Disk: `27G`.
- [x] **P3. Settings panel CPU & memory**
  - Cached fitted/greyscaled backdrop `CGImage`s per theme in `crates/mac-app/src/window.rs` (`backdrop_images`, `PartialEq` on `Backdrop`/`Picture`), skipping redundant `set_backdrop` decodes and `NSImage` -> `fitted` -> `grey` spikes on theme toggles.
  - Removed the `60 ms` double-layout timer in `crates/page/src/app/settings.rs`, synced only the active tab on open/switch (`sync_page`), skipped unchanged `setNativeTheme`/`setBackdrop`, collapsed expanded `#settingsLicenceText` on close, and guarded no-op DOM writes in `settings.rs`, `controls.rs` (`segmented_thumb`), and `datasets/mod.rs` / `snapshots.rs` (`hide`). Kept `datasets::shown`/`snapshots::show`/`hide` unconditional in `page()` so reopening Settings on Data/Backup always refreshes.
  - Overrode `--theme-transition-duration: 0s` and disabled per-frame CSS transitions inside `#settingsPanel` in `crates/mac-app/ui/app.css` while keeping native Core Animation transitions (`motion.rs`).
  - `release` measurements (M1, simulated sound):
    - `JOURNEY=settings usability`: `opened` `31 -> 9 fr` (`-71%`), `17.9% -> 7.8%` CPU (`-56%`), `92.8 -> 77.3 MB`; `all its pages` `106 -> 18 fr` (`-83%`), `19.7% -> 10.6%` CPU (`-46%`), `92.2 -> 86.5 MB`; `light theme` `109 -> 82 ms` (`115.5 -> 101.4 MB`, first light-wallpaper decode); `dark theme` `83 -> 48 ms` (PASS `<= 50 ms`, `9.6% -> 7.9%` CPU, `129.0 -> 116.1 MB`); `closed` `3.3% -> 2.7%` CPU.
    - `ONLY=settings ROUNDS=2 longuse`: `46.8 -> 48.2 -> 48.0 MB` (peak `128 MB`) -> **`45.4 -> 46.8 -> 45.4 MB`** (`0.0 MB` net growth, peak **`107 MB`**, `-21 MB`).
  - Gates: `settings`, `sweep SIZE=0` (56/56, 0 faults, slowest `35.8 ms`), `motion` (100% pass, 0 px diff; `settings`, `part`, `no settings`: `0 frames of ours meanwhile`). Disk: `27G`.
- [x] **P4. Menu-to-menu CPU (<= 3% max) & native transitions**
  - `MYBRIR_WHY=1 smooth` showed every hover/tab/popover spike came from CSS transitions in `style.css` (`.lg-btn`, `.lg-seg-thumb`, `.lg-seg-btn`, `.rail-group::before`, `.rail-group button`, `.rail-group button::after` tooltips, `.lg-slot`, `.lg-subcard`, `.lg-pill`, `.lg-input`). Overrode them with `transition: none !important;` in `crates/mac-app/ui/app.css` so native Core Animation (`motion.rs`) owns transitions at 0 app CPU/frame.
  - Cancelled any in-flight `"motion"` sublayers at the start of `Stage::play()` in `crates/mac-app/src/motion.rs` so rapid menu-to-menu sweeps never stack overlapping layers.
  - Added synthetic rapid `menu sweep` (5 hovers/sec) and `tab/drawer sweep` CPU measurements to `MYBRIR_PART=smooth` (`crates/mac-app/src/tools_check.rs`).
  - `release` measurements (M1, simulated sound):
    - `motion`: **11 of 12** native transitions now run at **`0 frames of ours meanwhile`** (`room`, `opened`, `below`, `spatial`, `graph`: `7–8 -> 0 fr`; `deeper`: `3 fr`; 0 px diff; 0 layers with reduced motion).
    - `smooth` menus: `first menu` `2 fr` (`open 39 ms`, `done 63 ms`), `next one` **`1 fr`** (`open 1 ms`, `done 14 ms`), `effects` **`1 fr`** (`open 3 ms`, `done 34 ms`), closes `180 ms` after leave.
    - `smooth` synthetic rapid sweeps: `menu sweep` (5/sec) **`10.53% avg / 14.50% peak CPU`**; `tab/drawer sweep` **`10.38% avg / 16.31% peak CPU`**. Honest note: the `<= 3%` max target is **not** met under continuous 3–5/sec full-window sweeps because each single frame takes ~`10–14 ms` (`14 ms / 200 ms = 7%` floor; ~`0.9%` at 1 switch/1.5 s).
    - `sweep SIZE=0` follow-up frame time (`then X ms at most`): `dark live` `3.9 -> 0.4 ms`, `spatial` `3.0 -> 0.5 ms`, `surround` `3.1 -> 0.5 ms`, `peq` `3.6 -> 0.5 ms`, `Room drawer` `4.0 -> 0.6 ms` (`56/56`, `0` faults; one `94.4 ms` cold outlier on `dark live` first open — recheck in P8).
    - `drawn`: 100% pass (0 px diff, 0 clashes). Disk: `27G`.
- [x] **P5. Scrolling smoothness without CPU spikes**
  - Post-P4 `MYBRIR_WHY=1 smooth` confirmed **zero** `Some("animations")` wakeups anywhere during scrolling. Remaining whole frames during scroll are normal strip refills (`whole: None scrolled`, `1.6–6.8 ms`) when `AHEAD` (`640 px`, matching `peq_island::REACH = 400 × 1.6 = 640 px` and `headphones::MORE = 14 × 30 × 1.6 = 672 px`) reaches `SOON`, plus occasional `live_island` 1 Hz tick and direction-reversal `BEHIND`.
  - Tuned `crates/mac-app/src/slide.rs`: `SOON: 192.0 -> 128.0` (`+14%` runway per refill while keeping >10–20 frames lookahead), `BEHIND: 128.0 -> 256.0` (keeps 1 extra strip on scroll reversal), and `spare.keep(2 * covered + 4)` (recycles the extra behind-strip `IOSurface`).
  - `release` measurements (M1, simulated sound, vs P4):
    - `the list of filters`: `60 fps`, `19 whole`, `0 gaps`, `0.1 ms` median / `0.2 ms` p90 / **`16.8 -> 13.7 ms`** max (`-18.5%`), steps `6.0 px` (`0%` uneven), main **`6.33% -> 5.15%`** (`-18.6%`), wakeups **`192 -> 161/s`**, `148.3 -> 133.7 M ins/s`.
    - `the headphones`: `60 fps`, `11 whole`, `0 gaps`, `0.1 ms` median / `0.2 ms` p90 / `8.6 ms` max, main `3.95%`, wakeups **`191 -> 170/s`**, `90.2 -> 89.1 M ins/s`.
    - `the settings`: `60 fps`, `12 whole`, `0 gaps`, `0.1 ms` median / `0.2 ms` p90 / `7.7 ms` max, main **`5.31% -> 3.86%`** (`-27.3%`), wakeups **`193 -> 157/s`**, `156.1 -> 130.3 M ins/s`.
    - `smooth` menus/sweeps also dropped: `first` `9.2 ms max`, `next` `7.8 ms max`, `effects` `8.9 ms max`; `menu sweep` `9.76% avg / 13.22% peak`, `tab/drawer sweep` `8.89% avg / 11.11% peak`.
  - Gates: `filmed` (`600 looks`, `1584 px @ 12 px/fr`), `drawn` (0 px diff, 0 clashes), `headphones` (100% pass). Note: `MYBRIR_PROOF=1 smooth` compares `next` (with `kept.further = 640 px` off-screen pre-render) against `anew` (without `further`), so command counts differ while scrolling; pixel-level `drawn` verifies `0 of 5184000 pixels differ`. Disk: `27G`.
- [x] **P6. Downloadable contents handling & failure recovery**
  - `crates/mac-app/src/download.rs` + `crates/webish/src/net.rs`: added RFC 7231 HTTP-date and delta-seconds `Retry-After` parsing (`parse_http_date`, `parse_retry_after`), GitHub `X-RateLimit-Remaining == "0"` + `X-RateLimit-Reset` wait calculation (`parse_rate_limit_wait`, clamped `1..=900 s`), and exposed `retry-after` in `webish::net` response headers.
  - `crates/page/src/app/datasets/bulk.rs` + `mod.rs`: separated server rate-limit waits (`MAX_RATE_WAITS = 6`) from transient error retries (`TRIES = 5`), cleared both `.part` and `.tag` (resetting byte count) on HTTP 416 while preserving valid `.part`/`.tag` on cancel/disconnect, updated button UX to `"Retry failed"` / `"Resume"`, invalidated `LOOKED` on download end, and moved recursive `remove()` off the main thread onto a background thread.
  - `crates/page/src/app/ash_data.rs`: added 3× retries with exponential backoff / `Retry-After` in `fetch_bytes()`, validated `Content-Length` match and 8-byte HDF5 magic (`\x89HDF\r\n\x1a\n`) for `.sofa` files before caching, eliminated the 2× RAM copy by pre-allocating a single `Uint8Array` when `Content-Length` is known, and added `LISTENER_SEQ` to prevent stale on-demand listener fetches from overwriting newer selections.
  - Gates: `cargo test --profile quick -p mac-app download` (incl. `rate_limit_headers_are_parsed`), `cargo test --profile quick -p page datasets` (14/14 incl. `rate_limits_do_not_burn_retry_budget`, `http_416_clears_part_and_tag_and_recovers`), and `MYBRIR_PART=data` (`release`: 100% pass, cancel + resume of 3 partial files, offline error reporting, update + rollback, background remove). Disk: `27G`.
- [x] **P7. Menu bar visual polish, symmetry & live DSP/latency telemetry**
  - `crates/page/src/app/menubar.rs`: added `Telemetry` struct and `telemetry()` reporting live capture state (`active`, `listening_only`), `cpu_pct`, `latency_ms` (`delay[0] + limiter_ms + delay[1]`), and full `detail` string (`status()`) for the tooltip.
  - `crates/mac-app/src/menu_views.rs`: added symmetric `Header` view (`PAD = 14.0`, `WIDTH = 236.0`, 6 pt green/orange/grey status dot + `DSP X.X%` / `Listen` / `Idle` left, `XX ms` / `—` right-aligned flush to `WIDTH - PAD`, full capture status in `toolTip`). Polished `Meter` to symmetric `PAD = 14.0` with 20 rounded-top vertical-gradient bars over neutral background tracks and decaying floating peak-hold caps, plus symmetric `L`/`R` rounded pill tracks aligned flush to `WIDTH - PAD` with clip highlight (`> 0.98`). Made `Section` rows semibold in `StackRow`. Both `Header` and `Meter` use full `WIDTH` directly (without `ADDED`).
  - `crates/mac-app/src/menu.rs` + `crates/mac-app/src/menu_check.rs`: wired `Header` as item 0 (`title = "Telemetry"`, `toolTip = t.detail`), moved `keep_column` to `"Open MyBRIR"`, updated `sync()` / `say()` to use `bar::telemetry()`, passed `e.section` to `StackRow::new`, and updated `menu_check.rs` assertions for telemetry header + full tooltip without widening the menu.
  - `release` measurements (`MYBRIR_PART=menubar`, M1, simulated sound): `built in 19.9 ms`, `40 effects in 17 ms`, `236.0 points wide` (`effects 177.0`), telemetry header shows `["DSP 0.1%", "50 ms"]` with full capture tooltip; live sound closed `0.67% CPU` / `43.2 MB` / `0 frames` vs menu open + meter running `0.88% CPU` / `44.2 MB` / `0 frames` (`meter costs 0.21%`); menu open idle `0.21% CPU` / `7 wakeups/s` / `43.6 MB`; opened 12 times `43.5 -> 43.5 MB` (`0.0 MB` growth, max `14 ms`).
  - Visually inspected Dark & Light screenshots (`/tmp/mybrir-p7/menubar-{dark,light}.png`, `menubar-effects-{dark,light}.png`): symmetric 14 pt margins, crisp dot/DSP/latency alignment, clean spectrum tracks + peak caps + `L`/`R` pill bars, clear semibold section headers in Effects submenu.
  - Note: harmless `dead_code` warning on unused `ADDED` constant in `menu_views.rs` (cleaned up in P8b). Disk: `27G`.
- [x] **P8b. Optimization & bug-fix pass from Round 1 usability testing**
  - Fixed `backup` (`settingsHeadroom` mismatch after reopen): `settings.rs` `take()` now calls `show_sound()` on startup so persisted Sound engine DOM fields match immediately even before the Sound tab is opened (`ok opened again, the same: []`).
  - Fixed `check.rs:2817` (`song` test ordering): reset `audioOutputVolSlider` to `0` before checking the built-in song in `tracks()` (`ok peak 0.173`).
  - Fixed missing `window.togglePipelineStage` handler in `peq_handlers.rs` (bound by `peq_island.rs:187`; warning eliminated in `chance`).
  - Eliminated duplicate `engine::apply()` on first capture start in `live.rs` (`start the capture on`: `259 ms -> 52–126 ms` quick; `sweep SIZE=1` `dark live` first open: `92.8 ms -> 38.4 ms` PASS).
  - Memory/backdrop optimizations: added `Slides::rest()` in `slide.rs` and called it from `window.rs` `still()`/`rest_later()`; fused `fitted()` + `grey()` into single-pass `prepare_backdrop()` (1 buffer instead of 2) and added background-thread `warm_backdrop()` (`Wish::WarmBackdrop` in `webish/src/dom.rs`, triggered in `settings::open(true)`, cleared by `rest_later()`/`put_away()`); released paused Spatial `deck` in `spatial::leave()`. `quick` `memory`: `room peak` `125.0 -> 113.1–115.8 MB`, `Spatial` `79.0 -> 63.7–66.2 MB`, `back` `61.0 -> 51.7–53.3 MB`, `closed` `37.3–43.4 MB`.
  - Toast & undo cleanup: removed `transition-all duration-300` and delayed fade-out in `toast.rs`; guarded no-op DOM writes in `undo::sync_buttons()`. Removed unused `ADDED` constant in `menu_views.rs`.
  - Repo hygiene (owner request): removed legacy agent-specific symlink and scrubbed all tool-locked references from `AGENTS.md` so only one tool-agnostic `AGENTS.md` remains (0 matches across all `.md` files outside `.git`, `target`, and local worktree folders).
  - Honest notes on two remaining test quirks investigated in P8b:
    - `surround` (`check.rs:247`) still draws 1 pre-existing idle frame (`whole: Some("styles") changed [] []`, `toast=""`), also noted on `0.4.2-dev`.
    - `chance` (`seed1-309..399`) reports a deterministic `[+14, 0, 0]` R-channel shift on semi-transparent emerald (`0xec0f8e66`: `[30, 158, 118]` vs `[44, 158, 118]`) in `CGWindowListCreateImage` across `frame.take()`, while `own_pixels` (`0xec0f8e66/0xec0f8e66`), `icc` hash, and all 21 `CALayer` sublayer geometries/counts are bit-for-bit identical; tagging `kIOSurfaceColorSpace`/`kIOSurfaceICCProfile` did not change it and was reverted.
- [x] **P8. Deep usability testing, iteration & 0.4.2b release (`VERSION` bump)**
  - Bumped `VERSION` (`0.4.1b` -> `0.4.2b`), `crates/mac-app/ui/index.html`, and `README.md`.
  - **Round 1 (P8a, `ea21b5e`) -> Round 2 (P8c, `aab2d5a`, `release`, M1, simulated sound, simultaneous RAM + CPU)**:
    | Journey | Step | Answer ms (P8a→P8c) | Frame ms (P8a→P8c) | CPU % (P8a→P8c) | MB peak (P8a→P8c) | MB end (P8a→P8c) |
    |---|---|---|---|---|---|---|
    | start | at rest | — | 7.5 → 8.3 | 2.4 → 2.3 | 65.4 → 67.1 | 49.3 → 53.5 |
    | start | the capture on | 259 → 269 | 14.9 → 19.8 | 7.9 → 9.4 | 86.3 → 88.3 | 70.1 → 68.0 |
    | start | the graph, looked at | 40 → 41 | 34.1 → 34.5 | 2.9 → 3.7 | 95.8 → 90.9 | 48.1 → 42.4 |
    | eq | a filter dragged on the graph | — | 38.2 → 38.9 | 37.7 → 36.4 | 101.2 → 93.9 | 71.1 → 63.6 |
    | eq | undo and redo | 47 → 51 | 28.5 → 30.1 | 13.2 → 11.9 | 134.1 → 110.6 | 113.3 → 104.4 |
    | eq | at rest after it | — | 5.8 → 7.7 | 3.3 → 4.1 | 113.0 → 104.3 | 52.6 → 47.4 |
    | room | a room chosen | 41 → 37 | 10.5 → 9.4 | 10.4 → 11.1 | 99.8 → 105.7 | 88.0 → 92.0 |
    | room | back | 16 → 21 | 14.4 → 19.0 | 18.2 → 19.6 | 130.3 → 108.5 | 120.4 → 94.0 |
    | room | the drawer closed, listened | 12 → 15 | 10.1 → 12.1 | 3.0 → 3.7 | 114.7 → 127.5 | 57.3 → 57.1 |
    | spatial | the stage turned | — | 14.0 → 14.2 | 36.5 → 32.4 | 152.9 → 137.3 | 106.5 → 84.3 |
    | settings | opened | 35 → 16 | 30.7 → 12.1 | 5.6 → 7.7 | 84.4 → 72.6 | 83.0 → 72.5 |
    | settings | the light theme | 84 → 11 | 20.1 → 22.7 | 9.4 → 6.4 | 130.9 → 105.9 | 106.7 → 99.0 |
    | settings | and the dark one | 23 → 10 | 14.7 → 29.4 | 4.8 → 6.9 | 114.4 → 100.2 | 104.3 → 99.2 |
    | window | back to the graph | 71 → 30 | 64.7 → 27.9 | 6.8 → 5.0 | 119.7 → 103.5 | 94.7 → 80.4 |
    | window | made smaller by its edge | — | 19.5 → 18.4 | 35.4 → 35.0 | 165.5 → 144.0 | 78.5 → 73.4 |
    | window | and large again | — | 24.5 → 23.5 | 35.6 → 34.2 | 165.5 → 142.0 | 97.9 → 83.0 |
    | window | covered by another | — | 5.6 → 9.5 | 2.3 → 2.8 | 99.8 → 82.7 | 48.2 → 37.3 |
    | window | in front again | 57 → 45 | 54.2 → 42.7 | 7.8 → 5.4 | 89.6 → 72.1 | 89.6 → 72.1 |
    | end | nothing plays any more | — | 13.8 → 6.2 | 2.1 → 2.0 | 68.9 → 61.0 | 55.4 → 46.9 |
  - **Round 2 (`P8c`, `release`) summary**:
    - `live`: `hidden` **`0.50% CPU / 31.2 MB`** (P8a `0.57%`), `hidden+room` **`0.65% CPU / 32.9 MB`** (P8a `0.86%`), `open` `1.65% / 45.3 MB`, `open+room` `2.04% / 47.8 MB`.
    - `memory`: `live 44.5 MB`, `all opened 65.3 MB` (P8a `72.4`), `room peak 109.9 MB` (P8a `125.0`), `27 s post-room 55.8 MB` (P8a `60.4`), `Spatial 64.3 MB` (P8a `79.0`), `Spatial stopped 47.6 MB` (P8a `62.8`), `covered 37.2 MB`, `closed 38.0 MB`.
    - `longuse` (`ROUNDS=4`): `44.3 -> 56.9 -> 59.9 -> 51.9 -> 58.2 MB`, peak `174.4 MB` (P8a `185.4 MB`); `it does not grow with use` PASS (`+1.3 MB` rounds 1->4).
    - `smooth`: `list of filters` `60 fps`, `15 whole`, `0 gaps`, `0.1/0.2/12.8 ms`, `main 4.84%` (P8a `5.74%`); `headphones` `main 4.33%`; `settings` `main 5.62%`; `first menu` `2 fr / 9.1 ms`, `next` `1 fr / 5.8 ms`, `effects` `1 fr / 12.2 ms`; `menu sweep` `9.00% avg / 11.73% peak`, `tab/drawer sweep` `10.84% avg / 16.57% peak`.
    - `menubar`: `0.15% CPU` idle open, `41.2 -> 41.3 MB` over 12 opens, `<= 12 ms`.
    - **UI checks PASS**: `backup` (`opened again, the same: []`), `song` (`peak 0.163`), `window` (0 px diff), `settings`, `data`, `motion`, `drawn`, `filmed`, `capture`, `headphones`, `typing`, `autoeq`, `autoeqbar`, `icons`, `gauges`, `spatial`, `sweep_0` (`38.4 ms`), `sweep_1` (`35.1 ms`), `sweep_2` (`29.1 ms`), `sweep_4` (`42.9 ms`).
    - **All core & numeric gates PASS**: `cargo test --workspace --exclude core-gates`, `briq.mjs` (44/44, `full_chain_noise -126.74 dB`), `ash-core.mjs` (`-314.0 dB`), `app-core.mjs`, `r2-oracle.mjs`, `briq-compiler.mjs`, `briq-edits.mjs` (`-128.6` to `-129.0 dB`), `joc-native.mjs` (`-345.8` to `-348.8 dB`), `ash-golden.sh` (0/12 failed, `G5 -89.6`, `G8 -94.9`, `G9 -95.8`, `G11 -95.0`, `G12 -92.1 dB`), `ash-sofa.py` (5/5, `-115.1` to `-125.0 dB`).
  - **Honest notes on remaining limits / quirks**:
    - Open-window `longuse` resting `58.2 MB` remains above the `40 MB` guide (covered/closed `37–38 MB` and hidden `31–33 MB` meet `<= 40 MB`).
    - Synthetic continuous 3–5/sec rapid `menu sweep` (`9.00% avg / 11.73% peak`) exceeds `3%` due to the ~`10–14 ms` single-frame Metal cost floor (~`0.9%` at normal 1 switch/1.5 s).
    - `usability`: `start the capture on` (`269 ms` cold simulated device open) and `eq undo and redo` (`51 ms`); `sweep_3` (`900x700 dark live` cold first open `64.4 ms`, `0` faults).
    - `surround` (`check.rs:247`) draws 1 pre-existing idle frame (`whole: Some("styles") changed [] []`, `toast=""`).
    - `chance` (`seed1-309..399`, `0` `togglePipelineStage` warnings) shows the documented macOS WindowServer compositor `[+14, 0, 0]` shift on `0xec0f8e66` while `own_pixels` and all 21 `CALayer` sublayers are bit-for-bit identical.
  - **Owner real-sound manual test checklist** (never run autonomously):
    1. Live capture CPU & latency in Activity Monitor with **Power efficiency** set to `Off`, `Balanced`, and `Max` (window open vs hidden, with and without room).
    2. Real app capture selection (`All`, `Only`, `Except`), switching fixed output devices, unplugging/replugging, Bluetooth, sleep/wake, and `kill -9` recovery.
    3. Menu bar item by real click: Telemetry header symmetry, live DSP% / latency readout & full tooltip, Presets & Effects submenus, VoiceOver.
    4. Real ASH dataset / SOFA listener downloads, cancelling mid-download, resuming, and offline error recovery.
  - Disk usage: `23G` (`< 30G`, after cleaning `target/debug` and `target/*/incremental`).

## Current work: 0.4 (owner, 2027-01-01)

The owner's words: AutoEq's headphone measurements as the third tab beside the graph, each without the diffuse-field HRTF of the rig it was measured on; strength and
frequency range of Auto EQ in the Parametric EQ panel; small faults such as text that cannot be deleted in the room search; the Live page rebuilt for what it is now,
settings of the capture of the system's sound; a recorder that shows something; smoother scrolling and faster menus; all of it with as little memory and CPU as
possible, below the targets. Simulated sound only, as before.

- [x] **H1. Headphones**: 6,815 measurements of 4,864 models by 22 reviewers, in the app itself: 2.30 MB, mapped, no network. `crates/headphones` (reader, search, tests),
  `page/src/app/headphones.rs` (the tab), `tools/headphones.py` (packs them; needs a clone of AutoEq). Check: `MYBRIR_PART=headphones`
  - Packed without loss: 300 bytes for 695 points (second difference, Rice's code). One is unpacked in 8 us, a search takes 1-1.5 ms. Only the rows in sight are elements
  - **Which diffuse field**, by rig and form; a measurement without one ends the packer. GRAS KEMAR 45BC, 45BC-10 and 43AG, KB500x and KB501x pinnae: KEMAR with KB500x and
    **RA0045** (GRAS's data sheet has that coupler in the 45BC-10, and 43AG and 45BC-10 do not differ as RA0402 would make them). KB006x pinnae: KEMAR with KB0065 (SONICOM). B&K 5128: its own.
    In-ears on 711 couplers, also those within an HMS II.3 or a pinna: Headphones.com's IEM field for 711; on the 5128: the one for the 5128. Both are what the
    owner's file of the Zero RED was made with: Rtings' measurement less that field is within 1.5 dB of it up to 8 kHz
  - **HMS II.3** has no published field. Headphone.com's own correction on its head (from its raw and compensated data, in AutoEq) lies within the limits of ITU-T P.58, which the head
    complies with, up to 10 kHz but for 2 and 6.3 kHz; it is held within them. Rtings' HMS measures unlike the other two (up to 6 dB at 8 kHz, 36 shared headphones): it has P.58's own curve
  - How far the same headphones are apart on two rigs, without their ears, 1-5 kHz / 5-10 kHz in dB rms of the middle (the test `rigs_agree` holds it): 5128 and GRAS 1.3 / 1.6, KB501x 0.5-0.6 / 0.8-1.5,
    KB006x 1.0 / 3.9, HMS 0.8-1.1 / 3.1-4.9 and Rtings' 2.0 / 2.1; in-ears on 5128 and 711 **0.2** / 2.4
  - Not in it: crinacle's measurements. AutoEq has only its own results for them, not the data, at his wish
- [x] **H2. Typing**: Backspace did nothing in **any** field of the app. `blitz-dom` leaves it to macOS's key bindings, which the window never asked for. It does now
  (`NSTextInputClient` in `window.rs`): words and lines are deleted and chosen as everywhere on a Mac, accents, Chinese and Japanese input, dictation, and there is an Edit menu. Check: `MYBRIR_PART=typing`

- [x] **H3. Auto EQ: strength and range** (`page/src/app/auto_eq.rs`, `corrections.rs`; check `MYBRIR_PART=autoeq`). The middle with all frequencies is the web app's fit to the last digit. Below it less of
  what is missing is made up for, by the same filters; above it the usual fit comes first, then more and narrower filters go where most is missing
  - **Since 0.4.1b the strength goes along one way** (`corrections::Path`), found once when the knob is pressed (17.5 ms at most for 19 headphones, quiet M1): from the usual fit to the exact one, each state with the
    filters of the one before and at most one more. With a search for each strength, as in 0.4.0b, the response jumped by up to 5 dB from one to the next, and some had no filters.
    One step of the slider now changes it by 0.5 to 2.2 dB at most (the test `the_strength_is_even`)
  - Left from the target up to 10 kHz, mean of 19 headphones, by strength 0, 25, 50, 62, 75, 88, 100: 3.5, 2.1, 1.35, 0.91, 0.63, 0.34, 0.24 dB (measured at more points than for 0.4.0b)
  - **The range applies when it is let go** (owner, 2027-01-01): while it is dragged only its handles and the graph's dark parts move. Check `MYBRIR_PART=autoeqbar`: a hand on the bar, looked at 100 times a second
  - A range wholly above 10.5 kHz ended the app up to 0.4.0b. An undo during a drag, another mouse button and a press alone had faults of their own; all are in that check
  - `FitEval` keeps each filter's curve: only the one that is tried out is computed anew, with the same bits as before
  - Outside of the range the response stays (0.1-0.4 dB at the edges). Auto EQ knows its own filters again (`own`) and begins each time with what was there before them (`base`):
    the same wish gives the same filters, whatever was tried in between. One touched by hand is the user's from then on
  - Found on the way: a click on a slider within its label went round and round in `blitz-dom` until the app ended; fixed there

- [x] **H4. Capture**: the Live page for what this app does (`tools/parts/capture.html`, `page/src/app/capture.rs`, `live.rs`; check `MYBRIR_PART=capture`). All apps, only some, or all but some; the
  output of macOS or a fixed one; through MyBRIR or only listening in (the apps are heard as ever, we show and record); gain, volume, buffer, where the delay comes from; permission, and what it costs.
  What was "live input" in words is "capture" now, the IDs and the store's names are the old ones
  - The user chooses apps, Core Audio knows processes: `mac-core/src/apps.rs` asks macOS which app is responsible for one (a browser's sound comes from a helper). The tap names processes, so a new one of a
    chosen app opens the route anew (`System::outdated`). Everything captured and macOS's output, as before, is the same code path as before
  - A chosen output that is not connected is an error, never another device. Apps and outputs are asked for only while the page is seen, every 2 s (2.4 + 2.8 ms on the service's thread; `examples/apps.rs`)
  - **Needs the owner** (real sound): chosen apps, a chosen output, and `kill -9` with one
- [x] **H5. Recorder** (`page/src/app/recorder.rs`, `wave.rs`): what comes in goes by as bars, left above and right below the middle, red while it is recorded; a clock, a ring that swells with the sound, and the last
  recording as a picture that can be played from any place. After a crash or at the next start it is still there
  - Scrolling: bars as shapes cost the window server 23-30 M instructions a frame, pictures 0.57, of which 0.47 is for moving anything at all (Core Animation's own renderer). So the bars are pictures in a layer
    that one animation moves for 30 s (`webish::canvas::Row`, `Strip` in `live.rs`). Each bar is written once into the picture's memory before it comes into view: no transaction, no drawing. Core Graphics took 1 ms, 15 times a second
  - The sound's clock and ours differ: every 8 s the row gets the speed that puts it right again, never a jump (test `the_row_keeps_up_without_a_jump`)
  - Open page 44-50 M instructions a second, 3.4% CPU, 40-45 MB; while it records 115-120 M, of it about half FLAC (`flacenc`). What is left of the page is the whole of it being recorded once a second for its figures: N1
- [x] **H6. Menu bar item** (owner, 2027-01-01): no sliders, no Room, Limiter, DSP, Capture, Settings or Mute, for they need the window anyway. In their place the whole stack of effects; spectrum,
  levels and presets stay, and Open, Quit and the line that says what is captured (`menu.rs`, `menu_views.rs`, `app/menubar.rs`; check `MYBRIR_PART=menubar`)
  - A line of the stack is a view of ours that looks like macOS's entries, for those close the menu with every click. Mouse, drag from the menu bar, Return, space bar and VoiceOver switch it
  - **First what is heard, then the mark, then the page** (`bar::switch`, `switched`): heard 9-23 ms after the click, the page has it after 6-15. Each click is one step to undo
  - 20 bars for 44, 15 looks a second for 20. The picture is written by the processor into `CAMetalLayer`'s memory, 20 rectangles; by turns against the GPU drawing the same, with the menu open: +1.2 M instructions a
    second for +4.8, +0.6% CPU for +1.3, +0.3 MB for +7.4, and the first opening takes 15-23 ms for up to 286, for there is no shader to compile. With two pictures `nextDrawable` held the main thread 1.8 ms each time; there are three
  - **The stack is a menu of its own, "Effects", below "Presets"**, and the menu is a third narrower (owner, 2027-01-01): 236 points for 354. The meter's view gives the width, macOS adds 10 to it. Beside its
    own texts macOS keeps 84 points free, so the first line has 150: what does not fit is in its tooltip. The effects' menu is as wide as its longest name
  - **Needs the owner**: opened by a real click, its submenu, the tooltip, VoiceOver
- [x] **H7. Icons** (owner, 2027-01-01): on buttons in the accent's colour outlined icons were missing (repeat, shuffle, the upload of the blind test) and filled ones black (play). Their text colour is a `color-mix()`,
  which went into the SVG as `color(srgb ...)`, and `usvg` knows `rgb()` only: `blitz-dom/src/node/serialize.rs`. Check `MYBRIR_PART=icons`: every icon in sight on every page, both themes, two accents
- [x] **H8. Scrolling and menus** (check `MYBRIR_PART=smooth`; `MYBRIR_PROOF=1` with any part compares every frame with the same recorded from nothing). **The owner wants no more work on scrolling**
  (2027-01-01): it stays as it is here
  - **A list that is scrolled has layers of its own** (`slide.rs`), which the window server moves. A frame draws only the strip that comes into view, into the picture that is shown already, where nobody
    sees it yet. 0.4 s after the last movement the list is drawn into the page's picture again and the layers go: at rest nothing of it is there. Not for lists with a live canvas in them, or within
    something that is half transparent or has a round corner there (`Frame::plain`): they are drawn as before
  - **What has not changed is not recorded anew** (`blitz-paint/src/keep.rs`): each element's own commands go from one frame into the next, moved if it has moved. Compared is what it is drawn from, never
    a note that something had changed. This is most of N1
  - Left out now while nothing of it has changed: the layout of the whole page, the texts of all menus, the search for filter cards without rows, the display's clock made anew for each frame
  - Instructions a frame, in millions, the test's own share included: filters 33 -> 10, headphones 55 -> 9, settings 65 -> 11; 60 a second without a gap. A mouse wheel glides instead of jumping,
    a swipe keeps its direction, rows do not light up while they pass under the pointer (a click looks anew)
  - Menus: open 2-7 ms after the pointer has come from another one, before 121-126, the first one after 44; all drawn after 230 ms, before 920-1,000; closed after 180, before 300
  - Found on the way: a text that scrolls by itself went twice as far as it was scrolled, so that the licence's second half could not be read (`blitz-paint`)
- [x] **H9. Less memory and CPU** (N1 to N5 below; the owner asked for it with 0.4). Figures: `quick` build, simulated sound, MB. With all of 0.4's features the release build is where 0.3.1b was
  (live 44 for 43, all opened 49 for 46, closed 33 for 38)
  - **Peaks were pictures, not data.** Stopped at the top of a room's generation (`PEAK=MB`; in the usability run also `STEP=NAME`): 60 of 123 MB pictures of the window, 12 the GPU's, 19 the generator's
  - **What dims the page under a dialog is a layer of its own** (`veil.rs`): one colour, and the dialog in pictures of its own on it. Nothing under it is drawn when it comes or goes.
    `Frame` knows the order of all that has layers of its own (`Hole`, `Which`, `Changes`), so that lists, live canvases and dialogs can lie over each other in any way
  - **A border without width was drawn**, for every element, as large as the element ("border: 0 solid"): 226 of 1,639 commands, and for a dialog's frame the whole window was new. The picture without them is the
    same bit for bit. And a layer counts only as large as what is in it: one for `isolation` or an opacity was as large as the window

      | MB, `release`, both versions by the same test on the same day | 0.3.1b | 0.4.0b |
      |---|---|---|
      | Live, graph / all was opened once | 46 / 56 | 48 / 53 |
      | At most: a room is made | 115 | 96 |
      | At most: the settings, the room panel, the effects menu open | 179, 164, 149 | 118, 86, 110 |
      | Spatial plays, its stage in view / at most while it is turned | 98 / 166 | 79 / 162 |
      | Closed | 50 | 48 |
      | CPU open / with a room / hidden | 1.9 / 2.8 / 0.75% | 2.0 / 2.4 / 0.53% |
      | The same in M instructions a second | 27.2 / 35.4 / 9.9 | 26.6 / 34.9 / 10.2 |

  - **After long use (N2) it is as before**: the whole usability run ends at 65 MB (0.3.1b: 64), 16 above its start. Each journey by itself ends where it began (40-46), so it is what several of them leave
    together, not found yet. The run has a folder to store in now (`main.rs`), as the app has: without one all downloaded rooms stayed in memory and were counted
  - **The window server keeps the last pictures of a window** that is closed or wholly covered, 6 to 20 MB, and they are ours to pay for. They are found by their numbers (`IOSurfaceLookup`) and emptied
    (`tiles::empty_old`). Tried and taken back: to hold on to every picture until it is free. Animations need some for longer, and 25 MB stayed
  - **macOS's list of fonts** is made when a letter comes that the page's own do not have (`blitz-dom/src/letters.rs`): up to 0.2 s of each start and 1.3 MB less. `MYBRIR_ALL_FONTS=1` compares
  - **CPU: both targets are missed, and the code is not why.** A reading of the spectrum costs a millisecond at the lowest clock, over a dozen small things: a third is Core Animation's own commit.
    The sound thread is the convolution and little else. Blocks of 1,024 frames bring 0.13 points in the background, not 0.5: no way to 0.4% either (`BLOCK=playback LIVE=hidden`)
  - Spatial: 10 MB of its own, twelve speakers' responses and 1.4 s of decoded sound, which halves the time of decoding. The rest is the open window
  - Found by random use: the remove button of an Equalizer APO filter lay outside of its card; controls of the Auto EQ row lay over each other where a drawer left it little room
  - **Left, and the first thing to do next:** the check "closed" in `MYBRIR_PART=window` fails now and then, also alone (41.2 -> 35.6 MB; 0.3.1b: 37.5 -> 27.7). If all of the window was drawn anew within some
    seconds before it is closed, about 15 old pictures, 6.5 MB, are still the window server's ("owned, unmapped" in `footprint`), and `empty_old` does not find them, for this process has let go of them. With six
    seconds of rest before it (`HOLD=before`) all comes back. Idea, not tried: mark a picture volatile (`IOSurfaceSetPurgeable`) in the moment nothing of ours has it any more. 0.4.0b was published with
    this, and says so
  - **Seen, not done:** the hint of an empty field (`placeholder`: "Search rooms") is not drawn, in any version. `blitz-dom` does not know it

## Next, after 0.3.1b (written down at the owner's wish, 2027-01-01; not begun)

**0.4.2-dev (2027-01-02, `release`, simulated sound, M1)**:
- Long-use memory (`b828dab`): `Packed` small-block allocator, mapped/shared backing, detached DOM GC, hidden list teardown, `KEEP_GRID_MS` 20 -> 10 s, `Resources::rest` clears shadows/images. `longuse` (2 rounds): `quick` `43.7 -> 57.0 -> 56.5 MB` (was `45.2 -> 55.8 -> 63.3`, `-0.5 MB` growth, 8,260 -> 6,598 nodes), `release` `48.2 -> 60.2 -> 60.5 MB` (`+0.3 MB` growth); `ONLY=room` `quick` `50.4 -> 48.8 -> 47.7 MB`. Gate `45 MB` still missed with a room loaded.
- Drawer titles (`eb1cd99`): "Player", "Renderer", and "Setup" left-aligned like `analyze`; `MYBRIR_PART=sweep` `SIZE=0, 3`: 0 kinds of faults.
- Background capture CPU (`release`, 512-frame blocks, folded): `pace` `effects, limiter` `0.58%`, `effects, room, limiter` `0.93%` (`0.76%` user, `0.17%` system; `0.22%` waking only); `LIVE=hidden` `0.73%` / `31.8 MB`, `LIVE=hidden ROOM=1` `1.08%` / `31.3 MB`; `LIVE=open` `1.35%` / `47.0 MB`, `LIVE=open ROOM=1` `1.80%` / `43.3 MB`. Target `< 0.7%` with room missed at 512-frame blocks (would need 1,024-frame blocks, owner choice).
- Spatial & scrolling (`release`): idle Spatial `Service` dropped in `spatial::leave()` -> `Spatial plays` `128.7 -> 93.4 MB` (`10.79%` CPU), `after Spatial` `113.4 -> 87.9 MB`. Removed `transition` on PEQ/APO rows -> 60 fps scroll `list of filters` `6.58% -> 5.64%` (`150.2 -> 134.2 M` instr/s, 59 -> 45 whole frames), `settings` `5.00%`, `headphones` `6.19%`; menus `19.5-25.4%` while opening (0.23-0.45 s). Note: `MYBRIR_PART=surround` reported 1 frame drawn during the idle window right after opening strips (all functional checks passed).
- All gates pass: workspace tests, `briq` (44/44, `-127.95 dB`), `ash-core`, `app-core`, `r2-oracle`, `briq-compiler`, `briq-edits` (`-132.5 dB`), `joc-native` (`-345.8` to `-348.8 dB`), `ash-golden.sh` (0/12 failed), `ash-sofa.py` (`-115.1` to `-125.0 dB`). Disk: `24G`.

0.4.1b is the latest release: Headphones tab in the animations (`page/src/motion.rs` reads the panels from the page, no list by hand), the Auto EQ bar (H3), the menu (H6). By turns with 0.4.0b, open: 27.3 and 27.4 M instructions a second for 26.5 and 27.3, so no change.
`resize` ("width", "both") misses its limit as before: 90% below 18.8 and 18.9 ms. All four CPU and memory targets below are still missed: see "Targets". What to do next comes from the usability test
(`MYBRIR_PART=usability`, 1.11): in this order, one at a time, by the rules of "Current work". Figures: `quick` build, simulated sound, M1. What counts as done is a proposal, not the owner's.

- [ ] **N1. Record only what has changed.** (Since H8 elements that are the same are taken over; the figures here are from before that.) The whole page is recorded again for each frame, also if a button of 50 x 40 pixels fades. Instructions of a frame in millions, in the Effects menu:

      | | Record | Draw | Layout, styles | Fill in menus (`dom::show_menus`) | Compare |
      |---|---|---|---|---|---|
      | It is scrolled | 21.9 | 1.9 | 0.7 | 1.8 | 1.0 |
      | It closes | 15.2 | 17.5 | 1.5 | 1.8 | 0.7 |
      | It opens: 53 frames, 65% CPU | 19.5 | 45.1 | 1.9 | 1.9 | 2.1 |

      First try: keep the commands of parts that are clean (`blitz-paint`), and fill in menus only after something was done (`promise::doings`). Then see what is drawn
      in those 53 frames. Done when a frame with one fading button is below 5 M in all, and `drawn`, `motion` and `sweep` pass
- [ ] **N2. Memory that stays after long use** (figures with H9): 57 MB at the start, 95 at the end of all journeys with nothing playing. Who holds it is not known yet: hold the last step
      (`MallocStackLogging=lite`, `malloc_history`), then `tools/memory.py NEW OLD`. Done when the end is within 10 MB of the start
- [ ] **N3. Peaks while it is used**: 100-190 MB, at most 214 while Spatial's stage is turned, 211 when Settings open. Known part: two whole pictures of the window (41 MB) when a dialog dims all
      of it. The rest is not looked at yet
- [ ] **N4. Answers within 50 ms**: undo 51-64, the theme 57-69, back to the graph's page 46-65, the window in front again 41-57 (ms, over four runs)
- [x] **N5. Check boxes of the filters** (`peq-en-*`) are 11 points wide: a larger area to click, without another look (a label around each, 21 points)
- [ ] **N6. With the owner**: live input with real sound after the changes of 0.3 and 0.3.1b (guard, convolver, effects folded with the window open), `kill -9`, Bluetooth, sleep, an hour of
      playing; the menu bar item by hand; a whole real download of the datasets

Smaller, with figures: 1.6 (one copy of a room 1.5 MB, empty text nodes about 0.4) and 1.10.

## Current work: 0.3 (owner, 2027-01-01)

Checklist for any agent. Tick a box only when its checks pass and it is committed; write findings and measured figures under it, also when a step
brought nothing (then revert it). **This section wins over all older text below**, where the old plans stay as history and as a source of figures.

**Owner's answers, 2027-01-01**

- "More native" keeps the Rust layout engine (`blitz-dom`): browser-like behaviour goes, native menus, controls, scrolling and focus come, transitions run in
  Core Animation or Metal. No AppKit rewrite.
- **Simulated sound only.** No real sound, no permission question, no device change. The owner checks the finished build with real sound.
- The flat effects template is the default of a first start; "Michelle's RED tuning" stays in the preset library. Saved setups are not touched.
- "Heads" downloads ASH's ready-made set (71 MB); SOFA listeners by dataset (SADIE, ARI, ...), with licence and credits shown.
- No feature and no appearance is given up for speed. If a target cannot be met without that, the figure is reported as missed.
- **Everything is written in Rust and optimised for NEON and Metal** (owner, 2027-01-01): no Swift, Objective-C, C or JavaScript in the app, also not for the guard,
  the menu bar or downloads. Shaders are the only other language (`.metal`). Number work on arrays goes through `crates/simd` (NEON), drawing and wide parallel
  work through Metal. macOS's frameworks are called from Rust; Accelerate only where it measures faster than our NEON. Where NEON or Metal measures slower
  or costs more CPU than plain Rust (short arrays, waking the GPU for little), the plain code stays and the figures are written down.
- **30 MB is a suggestion, not a limit** (owner, 2027-01-01): as low as it goes without any loss of quality. Stop where the next MB would cost
  quality, stability or a lot of complexity, and write down what was left and why.

The look may now leave the web app's: `tests/mac-page-logic.py` still guards curves, presets and values, no longer places and sizes.

**Targets** (Activity Monitor's figures: `phys_footprint` and CPU, all of our processes together; M1, 1440 x 900 at 2x)

| | Target | 0.2.1a | 0.3 | 0.3.1b (2027-01-01, `release`, simulated sound) | |
|---|---|---|---|---|---|
| Memory, live, everything opened once | as low as possible, 30 MB as a guide | 82 simulated, 98-116 real (owner's run after 1 h: 116 + 2.7 guard) | live 55, all opened 65, at the end covered 58, closed 60; guard 1.4 | 49, 61, 52, 51; `LIVE=open` 44-46, hidden 27-34 | not yet measured with real sound |
| Memory while a BRIR is generated, at most | 40 MB | 139 with the window open | 133 | 126, of it 49 was there before | **missed** |
| Memory, Spatial track with visualizer | below 40 MB | 139-150 | 118 | 96 after all else, 66 alone | **missed** |
| CPU hidden / in the background | below 0.4% | 0.9% | 0.8% | 0.8-0.9%, 10 M instructions a second | **missed** |
| CPU open, graph with playback spectrum at 60 fps | below 1% | 7% (2.4% at 10 fps) | 2.9% | 2.6-2.8%, with the room 2.7-3.6 | **missed** |
| A new room, high / low resolution | as fast as possible | 32 / 14.5 ms | 16 / 12 ms | the same | |

**0.4.0b** (2027-01-01): see the table in H9. The targets for CPU, for a room that is made and for Spatial are missed as before; the peaks are lower.

0.3 and 0.3.1b by the same test on the same day, side by side. In percent the CPU has hardly changed, for the clock is lower where there is less to do; in instructions it is a third less.

### How to work here at the same time as others

- One git worktree for each parallel agent; first `cp -c -R` of `target/quick` from the main folder (a clone, takes no space). Commit there; the
  orchestrator merges into `main` and pushes. Edit only your own part of this section.
- 8 GB of memory: every `cargo` build and every measurement goes through one lock, so that no measurement runs beside a build:
  `lockf -k /private/tmp/mybrir.lock COMMAND`. Hold it for one command, never for a wait. Tests already built need no lock and may run side by side.
- `--profile quick` for trying out and for `cargo test`; `release` only for the final figures of a step. Scripts that measure should end within about a minute.
- Never touch `/Applications/MyBRIR.app`, its process or `~/Library/Application Support/MyBRIR`.

### 1. Resources

- [x] **1.1 Measure** (`check.rs`): `MYBRIR_PART=memory` with stages (live; all opened once; Spatial track; generation peak; covered), saved data from a folder of the test's own
  - `MYBRIR_NO_PICTURES=1 MYBRIR_PART=memory mybrir --check DIR`, about 90 s: footprint, heap in use and held, and all pictures (surfaces) of the window after
    each stage; `STAGE_HOLD=NAME` holds a stage for a minute (`footprint`, `malloc_history`). Needs `target/ash-data` (`cp -c -R` it from the main folder).
  - Not in it: the peak of a generation (2.3 has it), 50 steps of undo (an undo step needs a second each)
- [x] **1.2 Give back what nobody sees**: covered window, `Lives::on_top`, Spatial after stop, covers (old plan, step 2)
  - Covered for 5 s: the picture goes, one at a quarter of the size (1.3 MB) stays; uncovered it is drawn again in 32-47 ms. Closed: the window server keeps the last
    pictures of a window that is off the screen, whatever its layers say ("owned, unmapped" in `footprint`, 20 MB, also in the owner's run): `tiles::empty`.
  - What lies on live canvases is cut into tiles and made smaller at rest like the others: 7.1 -> 1.3 MB for the graph's curves over the spectrum
- [x] **1.3 The window's picture** smaller without loss: transparent and one-colour cells (old plan, 7.1)
  - `compact.rs`: 3 s after a tile's last drawing its areas with equal rows or columns keep one of them, which the window server stretches: **20.6 -> 13.8 MB**, 0 of
    5.18 million pixels differ. Note for such comparisons: macOS composes a window at rest differently by up to 8 of 255, also with one and the same picture of ours.
  - Tiles without colour in one byte (7.3): not done; text has colour in nearly every tile that is left
  - Since 0.3.1b what is kept of up to eight tiles lies in one sheet (`compact::sheet`), in cells of 32 and then 16 pixels: 13.5 -> 9.7 MB with nothing
    moving. While something moves it is cut less (`LAYER`, `LAYER_MOVING`, `LAYER_BELOW`), for **layers are not free**: counted with Core Animation's own renderer
    (`tiles::tests::server`), one under the moving shape costs the window server 5,000 instructions a frame, any other 1,300. Its CPU as `ps` has it says nothing:
    9 to 44% for the same program, by what else is on the screen.
- [ ] **1.4 Drawing**: letters, fonts, recorded frame, Metal pipelines (old plan, step 4)
  - Done in 0.3.1b: a frame at rest keeps a digest of each command and only the large ones themselves (`Frame::rest`), 2 MB less. Spare tiles by the real pace of frames
    (`Pool::frame`), not three sets for everything. A change below 20,000 pixels does not wake a GPU at rest: Core Graphics patches the tile (`Painter::patch`).
    Memory goes back at least every 5 s, also where frames keep coming: a clock that went on each second had held it back for good.
  - Done: fonts go with the GPU's part at rest (`Resources::rest`), and with them Core Graphics' own pictures of each letter, 4.8 MB. Open: fallback fonts of macOS for
    Chinese track names (`fontique`, 10 MB mapped, about 1 MB dirty)
- [ ] **1.5 Layout and styles**: hidden parts give back boxes, lazy panels, `Node` size, fonts, unused rules (old plan, step 3)
  - Done: `BaseDocument::release_hidden` (`crates/blitz-dom/src/resolve.rs`). Stylo drops the styles below `display: none` anyway, so boxes, text and caches there were
    never used again: they go at once, opening again costs nothing more. With 1.2 to 1.4: everything opened once 82 -> 50 MB, the same as before it was opened.
  - `tools/memory.py` says who holds the heap
- [ ] **1.6 Page data**: one copy of a room, history as text, element objects (old plan, step 5)
  - Done in 0.3.1b: the 1,100 measured people of the catalog are listed when somebody chooses among them (1.5 MB), tables of the analysis go after 5 s (1.5), the text
    of the style sheets (0.25), the listener's grid after 20 s instead of two minutes (3.5). Open: one copy of a room (1.5), history as text, empty text nodes
    (1,907 of 4,519 nodes of the markup are only white space)
  - Tried: `MallocNanoZone` on or off makes no difference (56-59 MB both)
- [x] **1.7 Sound and guard**: convolver buffers, idle services, a small guard program (old plan, step 6)
  - The guard is a program of its own, `mybrir-guard`: 2.8 -> 1.4 MB. If it cannot start, that is an error and nobody is muted
  - Convolver rings only as long as needed; four pairs of products side by side (NEON); scopes are made with their first mixer. All gates as before
- [ ] **1.8 CPU in the background** below 0.4%: **missed**, see the figures below
  - Done: the main thread does nothing while hidden (no meter tick, no 1 Hz timer). What is left is the audio thread alone
  - Why not less (`examples/pace.rs`, release, efficiency core at 1.1 GHz, 512 frames): being woken 94 times a second 0.22%, nothing on 0.26%, limiter 0.29%,
    effects folded 0.74%, with the reference room 1.2%. The ladder of block sizes is the cheapest one (all others tried), and leaving out parts of the room's spectrum below
    -105 to -120 dB saves 1-2% of the products: not worth it
  - Would help, is the owner's choice: callbacks of 1,024 frames while hidden (about -0.3%), for 11 ms more delay and perhaps a gap at each change
  - 0.3.1b: **the effects are folded with the window open, too**, after 4 s without a change. The first change takes over at once: the old engine gets no more input and rings
    out, the new one gets all (`mixer::Ringing`), which for linear effects is exact; tested below -100 dB. With a room 58 -> 41 M instructions a second
  - Tried and taken back: spectra laid out by frequency so that the convolver reads one stretch of memory (331 and 337 instructions a frame, the same time)
- [ ] **1.9 Graph at 60 fps** below 1%: smooth at the display's rate now, but **missed**: 7.0 -> 2.6%, of it the sound 0.7-0.9
  - 15 readings a second; between them Core Animation moves the shapes (`webish::canvas::set_glide`, `live.rs`: `go`), which costs this process nothing. The window server takes the
    same as for 60 drawings of ours (measured by turns, twice). Smooth is the default; 15 fps and less draw as before
  - Measure with `FPS=60 MYBRIR_THREADS=1 MYBRIR_PART=live`. **Compare by instructions**, which it prints: they vary by 1% from run to run, CPU by 30%. `LIVE=open` or `hidden` is one
    short run, `ROOM=1` with the reference room
  - 0.3.1b: 41 -> 26 M instructions a second. The timers are one of the run loop's own (dispatch's woke threads, 0.3%); a timer set within the loop no longer rings for a second pass;
    the spectrum by Accelerate's transform and as power all the way (395,000 -> 170,000 a reading); undo writes the state down only after something was done
    (`promise::doings`), not every 5 s (8 M each); one animation object for each shape
- [ ] **1.10 Spatial** with visualizer below 40 MB: **missed**, 139-150 -> 75-85 MB, in 0.3.1b 66 (`ONLY=spatial`, where 0.3 had 112-118) or 96 after everything else
  - 0.3.1b: the objects on the stage are a live canvas in cells of 128 pixels, drawn without the GPU; before, all of the page was laid out and compared ten times a second (main thread
    18 -> 6%). The speakers' responses as spectra, 7 MB, lie in a mapped file: the decoder's thread reads them a second ahead (`Fold::set_aside`)
  - What is left: picture of the stage 13-20, GPU 9, twelve speakers' responses as spectra 12, the decoder's stock 4. The next big step would be fewer bytes for the responses

- [x] **1.11 Usability with a recorder** (0.3.1b): `MYBRIR_PART=usability` (`journey.rs`), 45 steps of use with the mouse, the wheel and keys, memory and CPU twenty times a second in
  `usage.csv`, each step in `steps.csv`; `JOURNEY=eq`, `room`, `effects`, `spatial`, `settings` or `window` alone. It says what is in the way: not there, out of sight, covered, too small, no answer
  - What it found is the next work: N1 to N5, at the top. `tools/usage.py DIR` draws a recording
  - It uses only rooms of `target/ash-data`; with others neither the room nor Spatial's speakers can be made
  - Checks side by side: three at a time at most, and those with memory, time or pictures alone (`closed`, `window`, `motion`, `settings`, `resize`, `usability`). 23 at once made ten of them fail

### 2. BRIR generation

- [x] **2.1 Profile** each stage; research (literature, Accelerate, Metal, threads) written here before code
- [x] **2.2 Faster**: more on Metal and NEON where it measures faster; `golden/` stays within -80 dB
- [x] **2.3 Peak memory** at most 40 MB while generating
  - The diffuse-field average was nearly all of the time. A signal's spectrum over 64 bins is a cubic, so four transforms of 1,024 points replace 129 of 256, and only the 17,244 of
    32,769 bins that the smoothing reads are made (`ash-gen/src/average.rs`). Then Metal takes 36% of the elevations at high resolution; at low resolution it would save less than 1 ms
    for 20 MB and is not woken
  - Memory: threads share the tables of the transforms, datasets are lent instead of copied, scratch space goes with each step, the room's base is mixed when it is read
  - High resolution 32 -> 16 ms (19 with the threads alone), low 14.5 -> 12 (`examples/stages.rs`, release). Generator alone: at most 44 MB; **40 MB is missed** in the app, 95 with the
    window open. Found on the way: a typed array made from another one went through a script value for each number, 90 MB for a dataset of 4 (`webish::object::copy`). Left: window and its GPU 15, Metal's part 20
  - `golden/`: 11 of 12 within -89 to -112 dB as before, G10 (parametric) the known deviation

### 3. Datasets

- [x] **3.1 Consent**: asks once whether to download ASH's datasets and to use them, with source, size, licences and credits; "not now" keeps downloads on demand
- [x] **3.2 Rooms only, heads only, or all**; progress, cancel, resume, errors shown; SOFA listeners by dataset
- [x] **3.3 Settings, "Data"**: what is there and its size, update, remove, check for a newer version
- [x] **3.4 Generation uses local data first**, downloads what is missing
  - Code: `page/src/app/datasets/` (`mod.rs` page, question, updates; `bulk.rs` threads that write to the disk; `lists.rs` lists of files; `sha1.rs` with the ARM instructions, 1.1 GB/s), markup
    `tools/parts/settings-data.html` and `data-ask.html`. `tools/datasets.py` writes the built-in list and the credits: run it with a new `COMMIT`.
  - On the disk, `datasets/` in the app's folder: `ash/SUM` (named by git's sum, checked after each download, so versions share files), `sofa/HOST/PATH`,
    `versions/COMMIT`. Never pruned. A backup should leave this folder out; consent and version are `mybrirData` in localStorage.
  - Sizes of the pinned commit: 199 rooms 606.0 MB, 18 ready-made heads 66.4 MB, 23 shared tables 12.2 MB (they come with either).
  - `net::Request` has a first byte, a tag and "exact"; the app has one `NSURLSession` for all requests. Both servers answer with 206 and an ETag (tried
    with one small request each). ASH-Toolset's newest commit, `c0f7d4d`, has the same files as the pinned one (2027-01-01).
  - Which head is used: SOFA stored on purpose, then ready-made stored on purpose, then upstream's order (SOFA, ready-made). The cache of single downloads does not
    count: ready-made and SOFA differ by up to 5.9 dB in single third-octaves, 0.9 dB rms (golden G1 against G1u, `SADIE-KU-100`). Said in Settings, Data.
  - ASH's table names sources and citations of the rooms, but no licence; the credits say so.
  - The question comes only with a folder to store in: checks without one never see it. A check that calls `keep_in` does, at the first opening of the Room drawer.
  - `MYBRIR_PART=data` (needs `target/ash-data`, `ASH_TOOLSET`), simulated servers: all pass. 178 rooms in 3.5 s from the local copy, sums checked; at some
    20 MB/s 8-17% CPU and 1-19 MB more memory in four runs (`quick`, Settings open and drawn). A room without a network: made, no request.
  - Not tried: a whole real download (none was wanted on this Mac), a real SOFA dataset.

### 4. Backup

- [x] **4.1 Snapshots** in the app: name, date, restore, rename, delete; the state before a restore is kept
- [x] **4.2 Backup to a file and restore from it**: settings, presets, room choices, loaded BRIR and files; checked before anything is replaced
  - Files are in `app/vault.rs` (store, tar, checks, exchange; needs no page), the page's part and the buttons in `app/snapshots.rs`. In the app's folder:
    `snapshots/list/ID.json` and `snapshots/files/SHA-256`, each content once, taken in as an APFS clone. Hashing 1.9 GB/s (`sha2` with the ARM instructions)
  - **In a snapshot** (`vault::SETTINGS`, `vault::VALUES`; name a new setting there and read it again in `snapshots::reload`): the seven settings of page, live
    input, look, output, spectrum detail and recorder; current effects, headphones, target, graph, Spatial levels (`historyV1` without its undo steps); BRIR samples;
    the loaded files, own SOFA, room, target and sub; Spatial's room set; backgrounds
  - **Not in it**: which page and drawers are open, the room list's order, players' tracks and covers (media), downloads (the backup names them), whether live input runs,
    undo steps (a restore empties them; the snapshot "Before restore" is the way back), the preset library (in a backup, if chosen: added, none replaced)
  - A restore reads everything again in the running page, no restart: all values as before, sound within 0.02 dB, live input goes on. It is staged, then
    exchanged after one renaming; if the app ends in between, the next start finishes it (`snapshots::finish`, before anything is read)
  - `.mybrirbackup` is a plain tar: `manifest.json`, `files/SHA-256`. Refused before anything changes: other or newer format, wrong sums or sizes, names that are
    not known, links, additional files, nesting without end, a BRIR with unequal channels or samples that are no numbers. Number settings are limited to their fields
  - `MYBRIR_PART=backup`: restore 0.06-0.17 s, backup of 0.8 MB below 0.05 s. `MYBRIR_SAVED=DIR` opens any check with (a copy of) saved data
  - Large files that are chosen or dropped are cloned and mapped, no longer read into memory (`webish::files::taken`)

### 5. Effects

- [x] **5.1 Template**: Volume; IR Reverb; section "Main corrections" (two 15-band PEQs); section "Channel corrections" (right PEQ, left PEQ, balance), all flat
- [x] **5.2 Default of a first start**, saved setups untouched; "Reset" in the Effects menu, can be undone
  - `pipeline::template`. The room is all wet with the dry signal off, as in the factory preset: the defaults of an added IR Reverb (-15 dB, dry on) would hide a BRIR
  - Before this, a first start had no effects at all (0.2.1a loads the factory preset only by its button), and "Clear all" leaves none: it still does
  - A saved state decides, also one without effects: checked with states as 0.2.1a writes them. Reset is one step of undo (`undo::as_step`); its message offers Undo (`toast::offer`)

### 6. Interface

- [x] **6.1 One scale** for font sizes, spacing, control heights and radii; inconsistencies fixed on every page
  - In `ui/app.css`, "One scale": text 10, 11, 12, 14, 16, 24; controls 28 high, compact ones 24; corners 8, cards 12, panels 16. `MYBRIR_PART=look` (`THEME`, `ACCENT`, `SIZE`) makes pictures of all places
- [x] **6.2 Colourways** that also reach buttons, tabs, sliders, checks and the graph; both themes, readable contrast
  - A colourway sets accent and graph. `settings::apply` makes `--accent-solid` (carries white text) and `--accent-ink` (read as text), both at least 4.5 : 1 (tested for all accents).
    Green stays for what is on, amber for what is saved to a file, red for what stops or removes
- [x] **6.3 Settings panel**: symmetric cards, same rows and buttons everywhere: two equal columns (three for the sound), cards of a row equally high
- [x] **6.4 Native behaviour**: what is browser-like goes
  - Gone: selecting labels like text, buttons that jump under the pointer, the hand cursor on buttons, "Context", "AudioCtx", "JS heap", "Output sink" (`tools/ui.py`: `native`), a setting that could not be changed
  - "Memory" on the Live page shows the app's own. **"Power saver on battery" had never worked here**: it waited for a browser's battery. It asks macOS now (`live::look_at_power`)
  - Was native already: menus, dialogs, tooltips, selects, file panels. macOS's "Reduce motion" is respected (`webish::globals::set_still`)
- [x] **6.5 Animations** in Core Animation: drawers, pages, menus, dialogs, parts of the settings, and the page's new arrangement at another width; nothing runs at rest
  - `page/src/motion.rs` says after a layout what is new and from where it comes; `mac-app/src/motion.rs` lays the pictures of before and after over the window for 0.28 s. No frame is drawn for it,
    a click never waits. `MYBRIR_PART=motion`. Slowest answer to a click 34-48 ms, as before
- [ ] **6.6 Resizing** smooth at the display's rate: **missed**, 90% of the steps below 17-18.5 ms for 16.7, as in 0.2.1a
  - A change of the arrangement fades now. A step is laid out anew at every size: that is most of the time, and the next thing to work on
- [x] **6.7 Menu bar item**: small spectrum, volume and other sliders, presets, effects; nothing is computed while its menu is closed. **Another one since 0.4: H6**
  - `menu.rs`, `menu_views.rs`, `menu.metal`, page side `app/menubar.rs`; test `MYBRIR_PART=menubar` (`menu_check.rs`): sliders, toggles, effects and
    presets by their own actions, page and simulated sound follow. "Choose a Room", "Load a BRIR File", "Settings" and "Open" are not pressed: they show the window
  - Spectrum (2,048 points, 44 bars) and L/R at 20 looks a second, only while open and something plays; else 2 looks at the state a second. Closed: no timer
  - **Drawn with Metal**, compared by turns, 10 s each, `quick`, live sound, window closed, other builds beside it. Added to what runs without the menu:

    | | Our CPU | Window server | Together |
    |---|---|---|---|
    | `CAShapeLayer` | +1.0-1.3% | +3.4-4.4% | about 5% |
    | 46 plain layers | +0.9-1.2% | +3.7-4.5% | about 5% |
    | `CAMetalLayer` (kept) | +1.1-2.3% | about 0 to +0.4% | about 2% |

    Each Core Animation transaction costs the window server about 2 ms, a Metal picture next to nothing. The price: +5 MB while the menu is open.
    The test's window lies behind others: with a menu in sight both have the same compositing on top, not measured
  - Now: menu closed 0.7-0.8% CPU, open with the meter 1.8-2.8%, open with nothing playing 0.2-0.3%. Opened in 22-27 ms, 0.2 s the very first time (shaders).
    12 openings leave nothing behind. No frame of the closed window is drawn
  - A drag is one step to undo. The volume is that of what plays, players or live input. Balance and reverb rows only with the effect in the preset
  - `Analyser` allocated a work buffer with each read, on every page: gone. Its FFT is `rustfft`'s NEON code, the levels use `crates/simd`
  - The page keeps no list of recent rooms: the Room submenu has the loaded one, choose, load a file, unload
  - macOS gives check marks a column only while there is one: `keep_column` holds it. A menu passes no keys on: the sliders' arrow keys are taken from the queue
  - **Not tried**: the menu really opened by a click, VoiceOver, a real drag (the test pretends the pressed button). Needs the owner

### 7. End

- [x] **7.1 All checks below**, `sweep`, `chance`; figures against the targets, README
  - All pass: suites, gates, `golden/`, page comparison (values, curves, classes), every part of `--check`, `sweep` in five sizes, `chance` with seven seeds. Parts that measure memory or time have to run alone
  - **Needs the owner**: real sound (live input after the change of guard and convolver, `kill -9` with the new guard), the menu bar item opened by hand, VoiceOver there, a whole real download
  - Released as 0.3.1b (2027-01-01)

## Done before (0.2.1a): removing system surround, UI fixes, two bugs (owner, 2026-12-31)

Checklist for any agent: tick a box only when its checks pass and it is committed; add findings under it. This section wins over
older text below: what that says about BlackHole, live surround (`borrow.rs`, `surround.rs`) and the Surround page's room and head is history.

**Owner's answers**: M/S meters stay only in the Surround tab under the graph; Head card goes with its turn slider; light logo is a near-white
tile with the same waves; **no test with real sound**, simulated output only.

- [x] **1. System surround goes** (impractical, and the cause of bug 3.2)
  - [x] 1.1 `mac-audio`: `borrow.rs`, `hal::Mac`, the guard's "borrowed" file, `Watch::also`, `Source::Stream`, `tap-spike surround`
  - [x] 1.2 `mac-core`: `surround.rs`, `Surround` in `real.rs` and `simulated.rs`, `Service::surround`, `System::ready`/`rest`
  - [x] 1.3 `page`: `spatial/system.rs`, switch Files / System, "Live surround" button, `sound::surround`; tests in `check.rs`, `sweep.rs`
  - [x] 1.4 Kept and still tested: Spatial player, `openjoc`, `joc.rs`, the speaker fold and all layouts
  - [x] 1.5 One set of meters with M/S: no Levels card in Spatial's Details, no Surround drawer on the Spatial page
  - [x] 1.6 No Head card in the Surround panel; a saved head turn counts as straight ahead; the strips get the space
  - [x] 1.7 Stereo upmix gone entirely, also the engine in `crates/briq-surround` (its `fold` and `layouts` stay)
  - [x] 1.8 README, CONTRIBUTING, UPSTREAM and this file say so
- [x] **2. UI**
  - [x] 2.1 The tab "EQ" under the graph is called "Parametric EQ", its drawer's title too
  - [x] 2.2 The logo in the rail follows the theme, also when the theme changes while running
- [x] **3. Bugs**
  - [x] 3.1 While Spatial plays, its tab sometimes cannot be opened from another page
    - [x] Cause: the turning ring is a canvas over the whole icon, shown only while playing. A canvas here is a custom widget of `blitz-dom`,
          which got the pointer's events alone: no click. Also, a press that moved more than 2 page px began a selection and gave no click.
    - [x] Fixed in `blitz-dom`: `Widget::takes_input` (false for our canvases), and a mouse drag that selects still clicks what holds both ends
    - [x] `MYBRIR_PART=tabs` (60 real mouse clicks, the last 15 in a narrow window): 48 failed before, 0 after
  - [x] 3.2 `coreaudiod` and `mediaremoted` at 180% and more, app cannot be quit
    - [x] Cause (hang report 20:57, system log): `follow.rs` called `system.output()` on `Event::Devices` also when switched off; surround's `output()`
          borrowed the output again, `settle` gave it back, both sent `Devices` again. 7,352 changes of the default output in 3 minutes,
          30,367 in the 9 before the second reboot. Quitting waited behind the queue of notices.
    - [x] Gone with step 1
    - [x] Live EQ hardened: notices taken together, nothing asked of Core Audio while off, quitting overtakes the queue and waits for a limited time;
          tested with a flood of notices
- [x] **Also done**
  - [x] The PNG button's icon and weight are like the CSV button's (owner)
  - [x] A press that moves is no part of a double click (else click and drag deleted a filter), and one let go on another control clicks
        neither: `MYBRIR_PART=presses`
  - [x] The app tells once if live surround (up to 0.2.0a) left its note of an output not put back (`surround.borrowed`)
  - [x] If Core Audio does not answer at the end, the app ends all the same (`system.rs`); not tried, it needs a stuck `coreaudiod`
- [x] **4. All checks below, `MYBRIR_PART=sweep` and `chance`, then push**; released as 0.2.1a (owner)
  - Left: `chance` with `SEED=12` finds `#liveKeepAwakeCheck` half scrolled out of the Live panel at 560 x 800, as before these changes
  - Measured by turns with 0.2.0a, release builds, quiet Mac: 2.5% CPU open, 0.9% hidden, 50-53 MB, the same for both. `MYBRIR_PART=resize`,
    "width", misses its 16.7 ms for 90% of the steps in both (17.5-18.3 ms)
  - Not tried with real sound (owner's choice): live EQ after the hardening, quitting while others play, the guard after a stuck quit

## Where things are

| | |
|---|---|
| `crates/simd` | Vector operations of the cores by their WASM names, here NEON |
| `crates/briq`, `ash-core`, `app-core`, `briq-surround`, `spatial`, `recorder`, `openjoc` | Copies of the web app's cores: `UPSTREAM.md` says from which commit, and how to take over later changes |
| `crates/mac-audio` | Core Audio: tap of the other apps and its route (`route.rs`), output for our own tracks (`output.rs`), devices (`hal.rs`), notices (`watch.rs`), permission, guard process, decoders, test program `tap-spike` |
| `crates/openjoc` | E-AC-3 JOC decoder (OpenJOC, Apache-2.0), a workspace of its own |
| `crates/mac-core` | The app without its window: chain of a preset (`chain.rs`, the page's rules), rooms (`brir.rs`), settings to engines (`sound.rs`), the audio thread (`mixer.rs`), when and where to play (`follow.rs`, tested with a simulated system), what the meters see (`scope.rs`), the running service (`service.rs`) with Core Audio (`real.rs`) or without any sound (`simulated.rs`) |
| `crates/mac-app` | The window (`window.rs`), its link to the logic (`logic.rs`), drawing (`screen.rs`, `frame.rs`, `tiles.rs`), the page (`ui/`, made by `tools/ui.py`; own styles in `ui/app.css`), test programs `page-run`, `mybrir --check` |
| `crates/ash-gen` | Room generation (the web app's `ash-host`): all data in, one call, threads with a `Session` each |
| `crates/page`, `webish`, `stand-ins` | The web app's page logic, and what it needs in place of a browser: "Phase 3, the page logic" below |
| `crates/core-gates`, `tests/native-core.mjs` | The native cores (`briq`, `ash`, `app`) as a Node addon for the web app's gates |

## Checks

```sh
cargo test --workspace --exclude core-gates
cargo build --release -p core-gates
for t in briq ash-core app-core r2-oracle briq-compiler; do node tests/$t.mjs; done
node tests/briq-edits.mjs   # against the web app's core, from its folder
cargo build --release -p mac-core --example joc_dump && node tests/joc-native.mjs   # the JOC decoder
cargo build --profile quick -p mac-app && tests/ash-golden.sh   # rooms against golden/, through the page
python3.15 tests/ash-sofa.py   # listeners from SOFA files, against the web app
```

`tests/mac-ui-capture.py` needs the web app: it serves the folder in `MYBRIR_WEB` (default
`../pubicBRIReq`).

## Native macOS app (owner request 2026-12-31)

Rust only, no webview, no WASM, no driver for stereo. All phases in one go (owner, 2026-12-31), **gate or
revert**. In a repository of its own since phase 2 (owner, 2026-12-31).

**Owner decisions**

- System audio comes from Core Audio's process tap, not BlackHole. Bindings: `objc2-core-audio`
  (what `cpal` uses; `cpal` itself cannot mute the original or leave our own process out).
- No stereo upmix. The Spatial tab plays files. Live surround from other apps through BlackHole was built, measured and removed again (owner, 2026-12-31): impractical, and the cause of the loop in 3.2.
- The UI looks and feels exactly like the web UI of `main` at `a898024` (2.7.3), not like the README
  pictures, which are older. AppKit window; the web app's own HTML and CSS laid out by `blitz-dom`, drawn
  with Core Graphics (approved "as long as it is native"). Before each UI phase, in the web repo:
  `git log a898024..main -- index.html native/ui-core/src`, port what is new, move the reference.
- **All native, no WebGPU** (owner, 2026-12-31): room generation runs on threads and NEON, and **with Metal** where the web app
  uses WebGPU (`ash-host/src/gpu.rs`: the two diffuse-field averages, four short compute shaders). `ash-core`'s functions that
  prepare data for a GPU stay for that; all that was WebGPU itself is gone from the page.
- No title bar (owner, 2026-12-31): macOS's own window buttons lie in the corner of the page's top row, and no
  line runs through that row. The logo is in the lower left corner.
- **Only two players** (owner, 2026-12-31): the bar shows the one of its page, the blind test's tracks or Spatial's
  (`controls::show_player`), and none on the graph and Live pages, where meters, clip light, DSP and limiter stay. A track
  pauses when the blind test's page is left. `tools/ui.py` takes the switch and the second list of tracks out of the page.
  The Spatial player is to be simple, not with all controls of the web app's.
- **The page is drawn with Metal**, natively (owner, 2026-12-31): see "Drawing with Metal".
- First full release only with everything the web app has but the upmix. Ad-hoc signed. **0.1.0a, an alpha, before that** (owner,
  2026-12-31).
- **Apple silicon only**: speed is worked on for these Macs alone (owner, 2026-12-31). Use what only they have: NEON in Rust,
  Accelerate where it measures faster, Metal's tile memory and memory shared by CPU and GPU. Keep a change only if it
  measures faster and passes the gates. Assumed, not yet confirmed: macOS 14.4
  or later.

**The owner's newest targets are in "Next target for CPU and memory"**; these are the first ones.

**Targets** (M1, 8 GB, factory preset, reference BRIR, 48 kHz, limiter on; `coreaudiod` and
`WindowServer` are reported too)

| | Target |
|---|---|
| EQ running, window closed | at most 1% CPU, 30 MB |
| Graph open, 10 fps | at most 3% CPU, 60 MB |
| Nothing playing | about 0% CPU, audio device released |

**Phases**

| # | Work | Done when | State |
|---|---|---|---|
| 0 | Spike: tap, player bar and one EQ card | no double sound, sound returns after a crash, both UI parts match | in progress |
| 1 | `crates/simd` (NEON), instance APIs for `briq` and `ash-core` | numeric gates; web binaries pass theirs; at most 156 (fast) and 308 (efficiency) cycles a frame | done 2026-12-31; CPU through a real tap not measured again |
| 2 | `mac-audio`, `mac-core`: presets, APO, BRIR, effects, limiter, device following | one hour without dropouts; unplugging, Bluetooth, rate change, sleep; background target | runs with real sound, heard by the owner (speakers, browser, video); open: the hour, unplugging, Bluetooth, sleep, CPU 1.6-1.9% for 1% |
| 3 | Main window: graph, EQ, presets, targets, Auto EQ, undo, menu bar item | same curves, look and feel in both themes, window target | graph, EQ, presets, undo and live sound work, also with real sound (owner, 2026-12-31) |
| 4 | Room panel, generation (`ash-gen`), export | `golden/` passes; memory back 20 s after a generation | generation, downloads and Metal done; the panel and the export not gone through by hand yet |
| 5 | Spatial: JOC files; player, recorder | never without the room | |
| 6 | MUSHRA, saved state, first-run guide, release script | checklist of README features; runs from a clean account | |

### Phase 0 findings, 2026-12-31

Code: `crates/mac-audio` (`hal.rs`, `route.rs`, `chain.rs`, test program `src/bin/tap_spike.rs`; built
as an app by `spike.sh`, because macOS gives the permission to apps). M1, macOS 15.8.3. Measured by
playing from another process and reading BlackHole 2ch back.

- **The tap works**: only the tapped process is heard, once; no dropouts. A 12 dB PEQ measures within
  0.04 dB of its curve up to 22 kHz.
- **Added delay**, player with 512-frame buffers:

| Wiring | 64 | 128 | 256 | 512 frames |
|---|---|---|---|---|
| Tap and output in one aggregate device | | 74 ms (player at 128) | | 98 ms |
| Split: tap alone, output has its own callback, `rtrb` queue between | 60 ms | 64 ms | 73 ms | 79 ms |

- The aggregate device has a safety offset of 1,024 frames each way that cannot be changed, and tapped
  sound is 23 to 32 ms old when it arrives. The playing app's own buffer adds to it (2,048 frames:
  97 ms). About 60 ms is the floor; the planned "below the browser's 34-41 ms" is **not met**
  (that figure is microphone to output, not the same path).
- A client that is **killed while playing to BlackHole** leaves the device running and its last buffer
  repeating, although no process has it open. Stop the callback before exiting. Changing the sample
  rate and back clears it.
- **Mute only while the tap is read** (`CATapMutedWhenTapped`). With `CATapMuted` an app that is
  playing stays silent after the tap is gone, even after a clean stop.
- **If our process is killed, the others stay muted**: Core Audio keeps the dead client's callback, on
  any device, for as long as we looked (10 s). A clean start and stop of ours does not help; another
  sample rate and back does (`hal::restart`, 0.13 s). So a guard process starts the audio process and
  restarts the output device if that dies (`tap-spike guard`); tested with `kill -9`, one app and all
  apps tapped. Open: devices with a single sample rate (some Bluetooth) need another way.
- **Memory 8.3 MB** (`footprint`) with the full reference chain and BRIR; 4.8 MB without. **CPU 3.1%**
  with the chain, on the plain fallback code of `briq` (no NEON yet: phase 1), 0.4% without it.
- **`coreaudiod`**: idle 2.5%, a player to BlackHole 3.8%, tapped as well 4.7%. On the MacBook's
  speakers 8.8% for silence alone and 15.4% with player and tap: Apple's speaker processing, there
  for any app. Compare on the same output device.
- **UI** (`crates/mac-app`: `draw.rs` draws CSS boxes, gradients, shadows, texts and icons with Core
  Graphics; `scene.rs` draws what `tests/mac-ui-capture.py` took from the web page;
  `tests/mac-ui-compare.py DIR` compares). Player bar (rest, hover, pressed) and an EQ card, both
  themes, 1440 x 900 at 2x: edges and texts within one device pixel, flat areas off by more than 2 of
  255 in 0.00-0.08% of the pixels (EQ card, light: 0.40%). Rules that made it match: box edges on whole
  device pixels, baselines too, letters not; colours mixed multiplied by alpha; no font smoothing.
- Core Text reads the WOFF2 files as they are. Hover and press run in the window server
  (`ui-spike show DIR fonts`): **18 MB, no CPU time in 5 s at rest**, with this one bar.
- A picture of our own window is in the display's colour space: convert it before comparing. Compare
  bitmaps for colours, the window for movement.
- Open for phase 3: an EQ card takes 0.15 s to draw (15 rows; draw the rows in view only), slider
  colours of the light theme, meters (canvas, left out), focus and disabled states, real text fields.
- **Not done yet**, needs the owner: real apps (browser,
  Music, video) with the tap on everything, listening.

### Phase 1 findings, 2026-12-31

`crates/simd` holds the vector operations the cores use, under their `core::arch::wasm32` names: the
originals on WASM, NEON on Apple silicon. Kernels are compiled for both by the same `cfg`; write
`use simd::*`, never `core::arch::wasm32`. `briq::Engine` and `ash_core::Session` are instances, any
number side by side and movable between threads; the `extern "C"` functions drive a single one.

**Gates run on the native cores**: `crates/core-gates` is a Node addon with the cores behind their
WASM exports, and `tests/native-core.mjs` puts it in place of the WASM:

```sh
cargo build --release -p core-gates 
node tests/briq.mjs          # also ash-core, app-core, r2-oracle, briq-compiler
node tests/briq-edits.mjs    # against the web app's core
```

| Native against the references | Result |
|---|---|
| `briq.mjs` | 44 of 44, worst -114 dB |
| `ash-core.mjs`, `r2-oracle.mjs` | 243 of 243, 69 of 69 |
| `briq-edits.mjs`, NEON against the shipped WASM | the same bits as with relaxed SIMD (what the browser plays), -132 dB against plain |

| Cycles a frame (M1, blocks of 512, `briq-bench.mjs --cycles`) | Plain code | WASM | NEON |
|---|---|---|---|
| Whole chain, fast / efficiency core | 313 / 607 | 147 / 304 | **132 / 265** |
| BRIR | 154 / 361 | 73 / 154 | 69 / 139 |
| EQ | 160 / 247 | 74 / 153 | 63 / 129 |
| Limiter at work | 56 / - | 72 / 121 | 55 / 88 |

- `f32x4_madd` and its relatives round once on NEON, twice on WASM. Use them only where nothing has to
  give the same bits as scalar code: the last step of `rfft64k` has a scalar twin and stays plain.
  Its product must round as rustfft's NEON code does.
- 12-speaker fold: 519 (blocks of 1,024) to 227 (16,384) cycles a frame on a fast core, 1,146 to 399 on an
  efficiency core; 2-8% better than what the compiler made of the plain code.
- **vDSP left out.** Its FFTs are faster from 1,024 points on (4,096 points, forward and back: 16,051
  against 26,236 cycles), but that is about 6 of the 132 cycles (17 of 265), for a second path
  with its own order of bins. Look again if phase 2 misses its target.
- Built as WASM from these sources, before they moved here, the cores
  gave the same figures to the last digit (briq, ash-core), and `equivalence.py` (-124.9 dB),
  `live-regression.py` (48 of 48), `limiter.py`, `r2-oracle.mjs`, the briq-surround gates and
  `ash-wasm.py` (G1, G4, G9; G1 with WebGPU) pass. The other golden BRIRs were not run.
- **Every rebuild of an ad-hoc signed app asks for its permissions again.** While such a question is
  open, or after its app was killed (not separated yet), no app could start BlackHole 2ch, the default
  output: `AudioDeviceStart` times out, and changing the sample rate does not help. Other devices
  worked. So: ask before any audio device is opened, never end the app with a question open, and do
  not run the test app unattended after a rebuild.
- Open: CPU with the chain through a real tap (3.1% in phase 0, with the plain code). `tap-spike play
  --chain FILE --ir FILE` measures the chain without a tap, so without a permission.

### Phase 2 findings, 2026-12-31

- `mac-core` builds the same chain from the factory preset as the page (`tests/reference/briq-chain.json`),
  and settings changed while playing end in the sound they give from the start (below -100 dB).
- The convolver's fast mode panics if a call has another length than announced, which another app can
  cause. `Mixer` is silent for that call and the route is opened anew.
- Always the split wiring: with an output device in the aggregate that has a microphone too, macOS asks
  for the microphone as well.
- The permission is asked for with the private TCC functions before any device is opened
  (`permission.rs`). `state()` gives an answer without a question; `ask()` has not been run yet.
- **First run with real sound** (`engine-app.sh`, MacBook speakers, 48 kHz, 512 frames, `afplay` as the
  other app). `permission::ask()` works: macOS's question came with no audio device open, and the answer
  arrived. The route opened with the sound and ended cleanly.

| | |
|---|---|
| CPU: two APO filters / factory preset with the 26,424-tap room | 0.6-0.7% / **1.9-2.1%, target 1% missed** |
| Memory: engine / guard process | 8.0 / 1.4 MB |
| `kill -9` while playing | the guard had restarted the speakers and gone within 0.4 s |

- The owner listened (2026-12-31): the EQ is heard and ends cleanly, the room sounds right without
  crackling or an echo, and after `kill -9` the sound came back by itself.
- **Bug found with real apps, fixed**: a browser that was open already played for 66 s without the EQ,
  because the only sign of it was a notice that never came or came too early. `follow.rs` now looks again
  after each notice and every 2 s, and the output device's own running state is listened to as well. Checked
  with the same browser: the EQ starts 50 ms after its sound.
- Browser, 95 s: 1.6-1.9% CPU while it plays, 0.4% while it is paused (it keeps its output open, so the
  route stays open too), no error. The service's own way to the permission works as well. The owner
  heard the room from the start, no crackling, and lips in sync in a video.
- **Not run yet, needs the owner**: latency of the service, headphones out and in, Bluetooth, sleep, an
  hour without dropouts, real apps (browser, Music, video).

### Phase 3, the window: state on 2026-12-31

Decision (owner): the window is laid out from the web app's own HTML and CSS with `blitz-dom` 0.3.0-beta.8
(native Rust: Stylo's styles, taffy, parley), **as long as it is native**: no webview, no browser, no
JavaScript; AppKit window, native menus and text fields. This replaces the plan's hand-made controls.

How it works (`crates/mac-app`):

| | |
|---|---|
| `tools/ui.py` -> `ui/` | Takes markup, styles, pictures and fonts of the web app over; `ui/FROM` has the commit. Only `ui/app.css` is written by hand |
| `page.rs` | Loads the page; switches Stylo's `:has()` on, which `blitz-dom` leaves off |
| `screen.rs` | Core Graphics behind `blitz-paint`: fills, text, layers, shadows (blurred once, then stretched) |
| `crates/blitz-paint` | Copy of the original with our check marks, sliders and number arrows (`form_controls.rs`) |
| `frame.rs`, `tiles.rs` | A frame is a list of commands; only what differs from the last one is drawn, in tiles shared with the GPU |
| `window.rs` | AppKit view: mouse, wheel, native menus for `select`, theme, one layout per display frame |
| `check.rs` | `mybrir PAGE.html --check DIR`: runs the window behind the others, pictures and figures |

Compared with Chrome at 1440 x 900, 2x (`tests/mac-page-compare.py`, reference from
`tools/page-reference/dump.py`): flat colours within 1 of 255 in both themes, boxes within 1 px (EQ rows
are 1 px off), text widths within 0.1 px. Left: graph, meters and other canvases, logo, Spatial icon,
clipping of the graph's legend, sizes in narrow windows.

| M1 | |
|---|---|
| Window at rest | 64-68 MB, no frames drawn |
| Hover | about 3 ms a frame |
| Scrolling the EQ panel | 24 ms a frame (127 at first): still too slow |

- Not with `drawRect:`: AppKit records it and replays our shadows as enormous fills.
- Core Graphics spends its time on what nobody sees: fully transparent fills, layers of opacity
  0.9999999 after a transition, the middle of shadows. `MYBRIR_TIMES=1` shows the cost of each command.
- The background picture is a layer of its own; drawn by the page it cost 60 MB.
- **Next**: the page logic. `ui-core` reaches the browser through `js.rs` and a short list of functions,
  so it can be compiled natively against small stand-ins for `web-sys`/`js-sys`; its three Leptos panels
  (`peq_island`, `peq`, `preset_library`) and the audio part (`engine`, `live`, `briq`) must be written anew
  on `mac-core`. The buttons do nothing yet.

### Phase 3, the page logic: state on 2026-12-31

- **Owner, 2026-12-31: the page is always shown at 80%**, like a browser's zoom, with no way to change it:
  `ZOOM` in `mac-app/src/window.rs`. Only there are view points and page pixels converted.
- **The web app's own logic runs natively.** `crates/page` is `ui-core` at `a898024` with few changes;
  `crates/webish` gives it, under the same names, what it used of a browser (values, promises, timers,
  elements on `blitz-dom`, canvas, files). `crates/stand-ins/*` only map crate names (`web-sys`, ...) to it.
  Nothing is JavaScript. Changed files: `app/quick.rs`, `app/heap.rs`, `app/cores.rs`, `peq_island.rs`, `peq.rs`,
  `preset_library.rs` (text instead of Leptos), new `html.rs` and `ash_host.rs` (a placeholder: room
  generation gives an error until phase 4).
- One wanted difference: undo first records a pending change (`app/undo.rs`). In the web app an undo within a
  second of an edit takes back the step before it. The web app also leaves "14 / 15 Filters Active" after an undo.
- The logic may only run inside of `webish::dom::enter`, which lends it the document. Dialogs open after it
  (`dom::wishes`), else the window would need the document a second time.
- **Checks** (no sound, no permission): `tests/mac-page-logic.py [ID...]` makes the same clicks in the web
  app and here and compares the curves, the preset and every element with an ID: 674 of 674 the same, places
  within 1 px, curves within 1e-13 dB. The four audio status texts are left out until the engine is connected.
  `mybrir --check DIR` sends real mouse events to the window. `TILES=1 page-run ...` checks that nothing
  visible is skipped. Build with `--profile quick` for these; measure and ship with `release`.
- Measured with `--check` (quick profile, 1440 x 900 at 2x): at rest 0.2-0.8% CPU, 73-78 MB (target 60);
  dragging a filter 30 -> 12 ms a frame, scrolling the EQ 24 -> 5.6 ms. Each picture `--check` takes adds 20 MB
  to its own figures: `MYBRIR_NO_PICTURES=1`.
- A canvas keeps its drawing as a list. Only `clear_rect` or an opaque fill over all of it empties the list;
  without the latter the graph grew by a full drawing with every frame.
- Open: narrow windows in detail, both themes by eye.

### Phase 3, page and sound connected: state on 2026-12-31

- `page/src/app/sound.rs` is the link: `page::connect` gets a starter for `mac_core::service::Service`, which
  exists from the first "Start live input" on (or at the start, if live input was on when the app was left).
  Settings go there as a whole, 45 ms after the first of a burst of edits; `Desk` finds what changed. Reports
  come back as a task of the page (`live::reported`). `engine.rs`, `briq.rs`, `live.rs` are new, not ports.
- Live input is the system's sound, the output is macOS's: the selects for both and for the sample rate are off.
  The latency select sets the block (256 to 1,024 frames) at once. "Reset audio output" opens the route anew.
- Volume and mute are a gain in `Mixer`, between effects and limiter; without limiter there is no output engine.
- The audio thread writes samples for the meters (`Scope`) only while they are seen. `Analyser` has the
  definition of Web Audio's: Blackman window, 8,192 points, smoothed amplitudes.
- `mac-app/src/system.rs`: a window that is covered or closed counts as a hidden page (nothing is drawn); sleep,
  waking and the app's end are told to the service. Without the last the guard would have to help.
- `mybrir --check DIR` uses `simulated.rs` for "another app": no sound, no permission. All passed: volume, mute,
  an edit of -12 dB (-12.00 dB at the output), start, stop, the player ending, and the reference room loaded in
  the page against an engine made from the files (within 0.01 dB, 26,424 frames).
- `:has()` is not looked at again when a child changes; for `aria-selected` and `aria-expanded` `webish::dom`
  restyles the parent (the mark in the rail stayed on Graph). Other `:has()` rules may need the same.
- `crates/mac-app/app.sh` makes `target/MyBRIR.app`, needed for the permission. The owner ran it with real sound: it works.
- **Not there yet, and says so when used**: room generation, recording, the Spatial player.
  "JS heap" and "Battery" show n/a.

### Memory and CPU of the window, 2026-12-31

**Owner's limits then (newer ones: "Next target for CPU and memory"): below 80 MB and below 3% CPU**, window open, graph and meters shown, live sound.

| 1440 x 900 at 2x, factory preset, room, 10 fps | Before | Now (`release`) |
|---|---|---|
| Memory, live | 86 MB simulated, 117 MB in the owner's run | 56-60 MB |
| CPU, simulated player as restless as music | 59% (`quick`) | 3.0%, of it about 0.5 the test's own noise |
| The same, window hidden | 1.8% (`quick`, a sine) | 2.5% (noise) |
| Dragging a filter / scrolling, a frame | 15-16 / 6-7 ms | 27-29 / 10 ms |

- With real sound (owner, 2026-12-31): 3% CPU, 73 MB.
- Measure with `Simulated::lively`. A steady sine hides the cost: the meters stand still.
- **`live.rs`**: spectrum, level meters and the blinking dot are "live" canvases (`webish::canvas::make_live`). The
  page's picture has only a mark there; they are layers over it, shapes as `CAShapeLayer`, text as a small
  picture. What the page has on top of them gets pictures of its own (`Frame::on_top`). `MYBRIR_ONE_PICTURE=1` draws
  all in one, to compare: 103 of 5.3 million pixels differ by more than 8.
- Memory: background as grey with one byte a pixel, shadows as one-byte stencils for any colour, and
  `malloc_zone_pressure_relief` a second after the last frame.
- **Tiles are drawn by one thread.** With four, Core Graphics now and then put stripes in the colours of another
  tile into one: `ROUNDS=60 page-run` shows it, one thread never did. The cause inside of it is not known; ruled out:
  shared images, stretching, colour spaces, cold caches, stray memory. Do not go back to threads without that test.
- `MYBRIR_PART=sound` or `moves` runs a part of `--check`. `AT=x,y page-run` lists what is drawn at a place.

### Tracks, window and menus, 2026-12-31

- **Tracks in the player bar**: `mac-audio/decode.rs` (macOS's decoders, from memory, any rate), `mac-core/deck.rs` (a
  thread decodes half a second ahead, the audio thread takes; jumps and pauses fade over 8 ms), `mac-audio/output.rs`
  (an output without a tap). `follow` serves it as a second service whose "other app" is the deck, so devices are
  followed as before and nothing is open while nothing plays. `page/src/app/player.rs` keeps the names of the `<audio>`
  element. The file lies in a nameless temporary file mapped into memory: 76 MB while a 22 MB FLAC plays.
- What macOS cannot decode (Ogg Vorbis, WebM) gives an error with the file's name.
- The blind test has what it needs of the sound: decoding, `mixer::render` (a track at once, checked against the live
  mixer), and its variants in the player. **The test itself has not been gone through.**
- Window: `place_buttons` in `window.rs`. AppKit puts the buttons back when it likes (theme, size), so their frames are
  watched (`system::keep_buttons`). An empty place of the top row moves the window (`on_bar`), two clicks do what is set in macOS.
- `menu.rs`: app menu, Window menu, and an item in the menu bar (live input, effects, open, quit). A closed window
  leaves the sound running. Menus are not covered by `--check`.
- Files can be dropped on the page's drop zones (`files_at`).
- `getBoundingClientRect` is empty within something hidden, as in a browser; `:has()` rules for `hidden` are looked at again.
- `--check` parts: `MYBRIR_PART=window|tracks|sound|moves`.
- **Tracks were only played on the simulated output so far.**

### Drawing with Metal, 2026-12-31

- `metal.rs` and `shaders.metal` fill the tiles; `screen.rs` (Core Graphics) still makes letters and the blur of shadows,
  once each, and draws everything where there is no Metal (said on stderr) or with `MYBRIR_CPU=1`.
- A shape is a list of edges. Their signed area is added up in the GPU's tile memory (`area`, exact for each pixel) and then
  covered with the brush; layers with an alpha and curved clips live there too. None of it is memory of ours.
- Wide shapes are cut into strips of 64 pixels (`strips`): an edge changes all pixels right of it, and the curves' edges were
  most of the GPU's work.
- `Painter` collects tiles and what lies on live canvases, and does not wait: they are shown together when the GPU is
  done. It waits only if a tile has nothing to show yet.
- Shaders are compiled at the first start (0.3-0.6 s); macOS keeps the result. Xcode's `metal` tool is not on this Mac.
- Gates: `cargo test -p mac-app` (`draws_as_core_graphics`, `strips_change_nothing`), and
  `SCALE=1.6 METAL=FILE page-run 1800 1125 dark 1 OUT.rgba libFactoryBtn` for the whole page: 0.7% of the values more than 2
  of 255 apart, 0.02% more than 64, nearly all in letters, by parts of a pixel.

| `quick` profile, 1440 x 900 at 2x | Core Graphics | Metal |
|---|---|---|
| Dragging a filter: a frame / CPU in half a second | 46 ms / 1,450 ms | 12 ms / 380-410 ms |
| Scrolling: a frame / CPU in a second | 14 ms / 1,050 ms | 5 ms / 530-540 ms |
| Memory at rest | 60-62 MB | 63-70 MB |

- Live with the room, graph and meters open (simulated sound as restless as music): 74 MB and 1.9% CPU, after 86 MB and 4%
  at first. Small pictures (the meters' numbers) are drawn without the GPU, temporary Metal objects go after each frame, and
  freed memory is given back every 5 s while the live canvases move.
- **Open**: in one run of the release build the window went on drawing after the sound had stopped (123 frames in 3 s, 33% CPU).
  It did not come again in four runs with `MYBRIR_TIMES=1`; the cause is not known.

### Phase 4, room generation: state on 2026-12-31

- `ash-gen` is `ash-host` without a browser, workers, shared memory and messages: `Generator::run(&Job)`. A thread of its
  own runs it (`page/src/ash_host.rs`); the page loads the datasets first and shows the progress. Parts are taken by all
  cores one after the other (`crew.rs`) and always added in the same order, so a result does not depend on the threads.
- **`tests/ash-golden.sh`**: the page's own logic, datasets from the local ASH-Toolset repository at the pinned commit.
  11 of 12 at -89.6 to -111.6 dB from upstream (limit -80), same lengths and peaks; G10 (parametric) -18.2 dB, the known
  deviation. G1u needs a SOFA file that is not here.
- **Metal and threads together** (`gpu.rs`, `average.metal`): the diffuse-field average was 34 of the 44 ms of a new room.
  The GPU takes 60% of the elevations while the threads do the others: 22 ms, 32 in all (M1, `release`, High resolution,
  `examples/stages.rs`; Low: 12 for 14.5 ms). Metal alone was no faster than the threads. The golden figures are the same
  to 0.1 dB with and without (`MYBRIR_CPU=1`), but for the parametric fit (-17.9 and -18.2 dB), which magnifies any rounding.
- **Never `max_total_threads_per_threadgroup(32)` or `simdgroup_barrier` there**: now and then one column read points before
  they were written, up to 3 dB in single rows. Noise as input hid it, `golden/` showed it; `a_run_repeats_exactly` guards it.
- The other average, of listeners from SOFA files, stays on the threads: once per new listener, below 4 ms.
- Export: `tests/ash-golden.sh` also clicks the panel's button in both formats and compares the file it would save.
- Memory (`MEMORY=1 tests/ash-golden.sh G1_AS043`): 72 MB before with the datasets, 52 MB after 6 s, 45 MB when given back.
  Open: something takes 19 MB for a moment about 15 s after a generation.
- `ash-gen/tests/reuse.rs`: after each of 16 edits the kept generator gives what a new one gives (below -110 dB).
- Export rates other than 44.1, 48 and 96 kHz go through the plain resampler; the fast one stops the app there.
- **`tests/ash-sofa.py`**: listeners built from SOFA files, the same file in the web app and here: five files, -124 to -129 dB.
- Downloads: `fetch` for web addresses goes to `webish::net`, in the app to `mac-app/src/download.rs` (`NSURLSession`), in
  checks to local files or nowhere. The page keeps the datasets in the app's folder.
- **No proxy and no relays** (owner, 2026-12-31): CORS binds web pages only. All 1,164 SOFA addresses of the catalog answered
  200 to a direct request on 2026-12-31, the other 7 listeners are files of ASH-Toolset, so no listener had to go. The
  setting, its code and its messages are gone (`tools/ui.py`: `direct`).

### Phase 5, Spatial: state on 2026-12-31

- **The file player works** (simulated output so far). A JOC file is a track of a deck like any other: `mac-core/src/joc.rs`
  (OpenJOC, then `spatial`'s fold through the room) behind the trait `deck::Track`. No worker, no message ports, no audio
  node. `page/src/spatial/output.rs` has a deck and a service of its own; EQ, effects and limiter are the usual ones, the
  chain's own room is left out (`sound::settings`).
- What changes while it plays (levels, another room) and what is shown (objects, speakers' levels) goes through `joc::Link`.
- Decoder against the web app's WASM: the same bits, 12 cases (`tests/joc-native.mjs`), about 110 times real time.
  Deck against direct convolution of the decoded speakers: below -90 dB (`mac-core/tests/joc.rs`). In the window:
  `MYBRIR_PART=spatial mybrir --check DIR`, 12 steps.
- An error while decoding is shown; the deck took it for the track's end before. `Deck::late` counts dropouts.
- Files of 1 MB and more are mapped, not held in memory (`webish/src/files.rs`), also the blind test's tracks.
- To optimize later: 155 MB and 15% CPU (`quick`) with the stage in view. Covers are not made smaller yet, as the web app does.
- **Recorder** (`mac-core/src/record.rs`, controls in `page/src/recorder.rs`): the audio thread leaves what comes in, before gain
  and effects, in a ring of 5 s; a thread encodes and writes it to `recording` in the app's folder, then the window asks where
  to save it. A full ring or another sample rate ends it with an error, never with a gap. Live input records only while live
  input runs (the web app opens the input by itself; here that would be the tap). Pauses of the player are left out.
  Tests: every sample in FLAC and WAV, MP3 decoded again; Opus and Vorbis only by their heads.
- Live surround from other apps through BlackHole was built, measured and removed again (owner, 2026-12-31): impractical, and the cause of the loop in 3.2.
  Measured then, and still true of the tap: macOS gives it the sound **before** the volume of the device it is played to, and
  macOS's permission for the tap is enough for a tap on one device's stream too. `AVPlayer.audioOutputDeviceUniqueID` plays
  to a device without changing the default output: good for tests. An app that has live input on when it opens asks for the
  permission by itself: then a second `permission::ask` gets no answer.
- **The decoder's 7.1.4 has the rear pair before the side pair.** A speaker is found by its slot, never by position.
- **Needs the owner: a real JOC track, by ear.**

### The Graph page without a bar, 2026-12-31

- **Owner**: no bar at the bottom of the Graph page. Its L/R meters stand at the right of the graph with the clip light below,
  DSP and Limiter are before undo and redo. The Live page keeps the bar with the same things, Spatial and the blind test their players.
- There is one set of these elements; `controls::place_meters` moves them on a page change. Below 1,024 page pixels, where the
  graph has no row of buttons, the bar stays. `meters.rs` draws lying and standing meters by the shape of their tracks.
- A canvas that was moved lost its picture (`blitz-dom` drops it): `webish/src/canvas.rs` puts it back, as a browser does.
- `tests/mac-page-logic.py` arranges the web page the same way first (with our own styles), so every place is still compared.

### Glitches while something moves, and a crash, 2026-12-31

- **Dialogs open after the page's turn**, never within a click: `dom::ask`, a `Wish` like the file dialogs; `confirm` and `prompt`
  give promises. Before, AppKit told the window about its lost focus while the page was in use, and the app ended ("System").
  Checks that answer questions by themselves hid it: `check::answer` presses the buttons of the real dialog.
- **A surface is not free because `is_in_use` says so**: it says that only once the window server has begun to show it. Tiles were
  filled again while they waited for the GPU (some hundred times in a few seconds of dragging or scrolling). `metal::Pool` gives them out 25 ms after
  another took their place on the screen, and `metal::BATCHES` shows everything in the order it was begun, also what was drawn
  without the GPU. Live canvases that only move go with the picture around them.
- **`getBoundingClientRect` of something scrolled** was off by its own scrolling (`blitz-dom` takes it off); corrected in
  `webish::dom::rect`. EQ cards had no rows after scrolling because of it.
- Covers: `blob:` addresses are read by `page.rs`, made smaller (512 pixels) by macOS.
- `MYBRIR_PART=drawn`: scrolls and drags at full speed, then the window has to look like one drawn anew.
  `MYBRIR_TRACK=FILE MYBRIR_PART=spatial` plays a real track on the simulated output. Done with one of the owner's E-AC-3 JOC tracks:
  15 objects, six places, no dropout.

### Resizing, 2026-12-31

- **Owner**: smooth at the full frame rate, scaled properly, without many resources. The page is laid out anew at every step.
- Tiles stay while the size changes; those at the edge are whole ones until half a second after the last step (`Tiles::settle`).
  `Frame::changed_from` marks only what the sides of a box, clip, border or shadow pass over (`swept`), tested by pixels.
- The GPU begins with the first half of the tiles while the second is prepared. A frame waits for its picture only if that will be
  there in time (`TAKES`): on the M1 at 1440 x 900 it mostly is not, so the content is one frame behind the window's edge.
- `MYBRIR_PART=resize`, `release`: 10-12 ms a step, 90% below 15.4; at the page's breakpoints one frame is left out (up to 26 ms).

### Next target for CPU and memory (owner, 2027-01-01)

**Below 0.5% CPU in the background, below 1% with the window open; below 35 MB.** Not reached yet. It takes the place of the targets of
2026-12-31 (1%, 2%, 50 MB) and of all older ones in this file. Taken as before: all of our processes together, the guard as well; live sound,
graph and meters shown when open. The window server is reported beside it.

| 0.2.1a as the owner uses it, real sound, M1, nine minutes after its start (`footprint`, `top`) | CPU | Memory |
|---|---|---|
| Main process | 1.9-2.2% | **93-98 MB**: 68 the heap (26 medium, 18 tiny, 15 nano, 9 small), 20 owned but unmapped, probably the window's picture |
| Guard | 0.0% | 2.6 MB |

- **The checks do not show this**: `MYBRIR_PART=live` has 50-53 MB for the same version, for it opens nothing. What the rest is: the plan below.
- At 1440 x 900 the window's picture (20.7 MB) and the guard (2.6 MB) leave about 12 MB for all else while the window is open. So the picture
  itself has to get smaller, not only the heap.

### Plan: memory below 35 MB (written 2027-01-01; what of it is done: "Current work: 0.3", 1.1 to 1.10)

For any agent. One step at a time, in this order; tick it when its gate passes and it is committed; write the measured figure beside it, also if a
step brought nothing (then revert it). Savings marked "about" are estimates from the figures below, not measurements.

**What was measured** (0.2.1a, M1, 1440 x 900 at 2x, `quick` build, simulated sound, a copy of the owner's saved data; `footprint`)

| State | Memory |
|---|---|
| No saved data, factory preset, live | 54 MB |
| The owner's data, live, only the Graph page seen | 53 MB |
| The same after each page, the Surround tab, the Room drawer and Settings were opened once | **82 MB, the same with the window covered** |
| While a Spatial track plays / after stop / then covered | 139-150 / 93 / 65 MB |
| The owner's own run, real sound, 9 and 16 minutes after the start | 98 and 92 MB, guard 2.6 |

So the checks were not wrong, they only never opened anything: **what was opened once stays**. Between 82 and 98 MB about 16 MB are not explained yet.

**Where it is** in the 82 MB state (`malloc_history -allBySize`, grouped by the innermost crate)

| Part | MB | Of it |
|---|---|---|
| The window's picture | 21, 29 with Settings open | 24 tiles 19.8; pictures of what lies on live canvases (`Lives::on_top`) up to 9.6 |
| Page: layout, styles, text | 18.8 | `blitz_dom` 12.1 (its table of nodes alone is one block of 3.2), `style` 3.6, `fontique` 1.8, `parley` 1.1 |
| Window and drawing (`mac_app`, `anyrender`, `image`) | 9.8 | letters 1.7, `Metal::new` about 3 with macOS's part, our fonts read into memory 1.2, recorded frame 1.2-2.3, one cover 1.0, shadows 0.8 |
| Page data (`webish`, `page`) | 6.8 | JSON objects 1.7, arrays of the room 2.0, one object for each element touched 0.6 |
| Sound (`briq`, `mac_core`) | 6.7 | convolver 4.1, the room 1.9, three `Scope`s 0.6 |
| Everything outside the heap (libraries' data, page tables, stacks) | about 6.5 | |

Growth by opening everything once: 10 MB of heap (layout 5.9, letters 1.4, cover 1.1, arrays 0.7) and up to 9 MB of pictures.

**Budget**, all processes together

| | Now, all opened | Window open | Window covered or closed |
|---|---|---|---|
| Window's picture | 21-29 | 10.5 | 0 |
| Heap | 43 (owner: 68) | 14 | 14 |
| GPU and meters | 1-14 | 1.5 | 0 |
| Libraries, page tables, stacks | 6.5 | 6 | 6 |
| Guard | 2.6 | 1 | 1 |
| **Sum** | **75-98** | **33** | **21** |

**Decided (owner, 2027-01-01): below 35 MB also with the window open**, not only covered or closed. A picture in full colour is 20.7 MB, and with it about
43 MB is the least with the window open: so step 7 is part of the target. The owner has not chosen a way to the smaller picture yet and sees
samples of each before one is built in; 7.1 and 7.3 lose nothing and come first.

Rules for all steps: no gate relaxed; the audio thread still neither allocates nor frees; opening a page again may take one frame longer, not more
(`MYBRIR_PART=sweep`, slow frames); CPU not above 0.2.1a (2.5% open, 0.9% covered, `MYBRIR_PART=live`, `release`).

- [ ] **1. Measure it, so that it cannot come back**
  - [ ] 1.1 `MYBRIR_PART=memory` in `check.rs`: live with `Simulated::lively`; then every page, drawer, tab and menu once; a Spatial track played for 5 s
        and stopped; back to the Graph; covered; closed; shown again. After each stage `footprint`'s figure (`usage`) and the heap's
        (`malloc_zone_statistics`: in use and held), 6 s after the last frame. Fails above the limits of the stages, which go down with each step.
  - [ ] 1.2 Saved data in checks: an environment variable for the folder (`keep` in `main.rs` is off with `--check`), always a copy. The test makes its own:
        a room of 26,000 frames, 50 steps of undo, a speaker set, a track with a cover. Never the owner's files in the repository.
  - [ ] 1.3 `MallocNanoZone=1` for the test: shells started by Electron apps have 0, the app opened from the Finder has the nano zone. Compare both once: if
        0 saves more than 2 MB, set it for the app (`LSEnvironment` in `app.sh`) and see what it costs in time.
  - [ ] 1.4 `tools/memory.py`: runs the part under `MallocStackLogging=lite`, reads `malloc_history PID -allBySize`, groups by crate and by our nearest
        function, and compares two runs. Mapped files, stacks and libraries' maps left out.
  - [ ] 1.5 The rest of the owner's 98 MB: real Core Audio, time, real downloads. With the owner's yes, or by the owner running the release and `footprint -p mybrir`.
        `heap` and `vmmap` stop the process for a moment: not while the owner listens. Look for growth over an hour in the simulated run.
- [ ] **2. Give back what nobody sees** (about 10 MB with the window open, 28 after a Spatial track, all of the picture when covered)
  - [ ] 2.1 A covered window gives its picture back as a closed one does. `PageView::put_away` asks for `!isVisible`; `system::seen` already knows of
        `NSWindowOcclusionState`. After 5 s covered; drawn again before it is uncovered as far as macOS tells in time. Risk: an empty window for a frame,
        in Mission Control and when a window in front moves away: keep one picture at a quarter of the size (1.3 MB) under the tiles for that.
  - [ ] 2.2 `Lives::on_top`: one surface for each rectangle, made anew at each change, up to 9.6 MB. Only as large as what is drawn in it, from the `Pool`,
        and gone when a panel hides the canvas under it.
  - [ ] 2.3 After a Spatial track: 28 MB stay until the window is covered (GPU 14, `Painter::rest` is not reached while the stage is live). The deck, `Joc`, the
        fold and the scene (`Scene::release`) go at stop and at the track's end; `rest_later` counts from the last frame that needs the GPU.
  - [ ] 2.4 Covers: 512 x 512 in full colour (1 MB each) for a place of 165 pixels. Decode at the size shown, at most 330; drop those not on the page.
- [ ] **3. The page's layout and styles** (18.8 MB, goal 6)
  - [ ] 3.1 Hidden parts keep boxes, text layouts and styles for good. When a panel, page or menu has been `hidden` for 5 s, drop `layout_children`, `paint_children`,
        `stacking_context`, taffy's cache and parley's layouts below it, in `crates/blitz-dom`, and mark it for a new construction. About 6 MB.
  - [ ] 3.2 Not yet opened, not yet built: MUSHRA, Settings, Room, Surround strips and the effects' list stay as markup (`webish` makes them when first shown,
        as the strips already are). Code that looks for their elements at the start has to be found first (`id(...)` in the `init`s). About 2 MB.
  - [ ] 3.3 `Node` is one large struct for text, anonymous boxes and elements alike, and its table doubles: 3.2 MB in one block. Measure `size_of::<Node>()` and the fill;
        box what only elements have, reserve the real number after loading.
  - [ ] 3.4 `fontique` lists all of macOS's fonts (1.8 MB) though the page brings its own: a collection without system fonts (`page.rs:135`), macOS's fallback only
        when a letter is missing. Watch signs like the arrows and the note in Spatial, and names of tracks in other scripts.
  - [ ] 3.5 Style sheets: 109 KB of `style.css` have rules for things that are not here (upmix, PWA, proxies). `tools/ui.py` drops rules whose IDs and classes
        neither the page nor `crates/page` uses. `tests/mac-page-logic.py` must stay the same to the pixel. Share equal computed styles (Stylo's
        style sharing cache: is it on?).
- [ ] **4. The window's drawing** (9.8 MB, goal 2.5)
  - [ ] 4.1 Letters (`Metal::lists`, `screen::letter`): 1.7 MB of outlines and sheets. They are also in the sheet on the GPU: keep the sheet, drop the outlines; empty the
        sheet with `Painter::rest` if they are cheap to make (measure; 1,024 x 1,024 at one byte is 1 MB).
  - [ ] 4.2 Fonts: `page::fonts` reads both files into memory, 1.2 MB, and Core Text maps them again. One mapping for both.
  - [ ] 4.3 The recorded `Frame` (1.2-2.3 MB): paths of the graph as they are; keep hashes and bounds of commands for comparing, and record again when a tile is
        needed. Only if `changed_from` stays as exact (`strips_change_nothing`, `MYBRIR_PART=drawn`).
  - [ ] 4.4 `Metal::new`: about 3 MB for device, library and pipelines. Pipelines for layers and shadows when first used; a binary archive instead of the source.
- [ ] **5. The page's data** (6.8 MB, goal 2)
  - [ ] 5.1 A loaded room exists as the page's `Float32Array`s, a copy in `sound::brir`, `Brir::channels`, and the prepared response: four times 0.9-1.1 MB. One `Arc<[f32]>` for all;
        `slice` and `to_vec` share it until somebody writes.
  - [ ] 5.2 `historyV1` (1.7 MB on disk) is parsed into objects at the start, each value an allocation of its own. JSON has 12,000 of them in all; how many
        are the history's is to be measured. Keep each step as text,
        compressed, and parse it when it is undone to.
  - [ ] 5.3 Datasets of rooms and listeners, and `spatialBrirV2` (11 MB): mapped files (`files.rs` does that for 1 MB and more), never as arrays that stay. Check after a
        generation, 15 s later, where a 19 MB peak was seen.
  - [ ] 5.4 `World::element` keeps an object for each element ever asked for (4,300). Weak ones, or freed with the panel (3.1).
- [ ] **6. Sound and guard** (6.7 + 2.6 MB, goal 2.5 + 1)
  - [ ] 6.1 Convolver (4.1 MB for 26,000 frames): spectra are kept for each stage and side. Look at buffers held twice after a crossfade, at the old engine in `retired`, and
        at `folded` beside the chain (one of both is idle after the change). Bit for bit the same sound (`briq.mjs`, `mac-core` tests).
  - [ ] 6.2 Services and scopes for tracks and Spatial only while they have something to play; three `Scope`s are 0.6 MB.
  - [ ] 6.3 The guard is the whole app started again: 2.6 MB, nearly all of it libraries' data. A program of its own that links only Core Audio, in the bundle, signed with it.
        Its job must stay the same: `kill -9` test with the owner's yes.
- [ ] **7. The window's picture** (20.7 MB, goal 10.5; needed for the target. 7.1 and 7.3 first; for 7.2 the owner looks at samples and decides)
  - [ ] 7.1 First measure in cells of 64 pixels how much of the picture is fully transparent or one colour (the background picture is a layer of its own). Such cells need no
        surface: a tile only as large as what is in it, the rest a layer's colour. No loss at all. Earlier note: hardly any of it is one colour.
  - [ ] 7.2 16 bits a pixel with dithering: half the memory. Colours are then up to 4 of 255 off, against "within 1 of 255" today. For parts that are only text and lines
        on one colour perhaps not to be seen; never for the graph.
  - [ ] 7.3 One byte for tiles without colour, as the background has already: how many are there in each theme?
  - [ ] 7.4 Metal's lossy compression would halve it, but not on the M1 (it needs a newer GPU). Not a way for the target's Mac.
  - [ ] 7.5 Not a saving: layers whose memory is only counted in the window server instead. Report `WindowServer` before and after.
- [ ] **8. Keep it**: limits of 1.1 at the reached values, `sweep` and `chance` (400 rounds) end within 2 MB of their beginning, figures here and in the README, and the
      owner's own run measured again after a day of use.

Expected with the window open and everything opened once, from 85 MB with the guard: step 2 brings about 10, 3 about 13, 4 about 7, 5 about 5, 6 about 6,
so **about 43 MB open and 21 covered or closed after step 6**; below 35 open only with step 7 (about 10 more). The owner's own run may have up to
16 MB more until 1.5 has found them.

#### Measured before, for the targets of 2026-12-31

| `MYBRIR_PART=live`, `release`, simulated sound, factory preset without a room, 1440 x 900 at 2x | CPU | Memory |
|---|---|---|
| Main process | 2.4% | 57-58 MB, of it 21 the window's picture, 29 the heap, no GPU |
| The same, 0.2.0a: open / hidden | 2.0% / 0.9% | 49-53 MB, 0.8 of it the test's sound; closed 34 MB |
| Guard (only with real sound) | not measured again | 1.4 MB, from phase 2 |

- **In the background the effects are folded** (`Program::folded`, `Desk::rest`): all of them are linear, so 2 s after the last change the chain is played
  once with an impulse for each side, and what comes out becomes one convolution, with the room in it. It hears the sound as long as it rings before
  it takes over, and the chain does the same when the window comes to the front again: below -100 dB apart in every tenth of a second, also
  through the changes. `cargo run --release -p mac-core --example fold`: 138 -> 71 cycles a frame with the reference room, 67 -> 39 without
  (fast core), 278 -> 151 and 142 -> 83 (efficiency core), in blocks of 512. Only if it is at least 15% cheaper here, which is measured each time.
- The page's fonts and the background's pixels are mapped files; the zero-width space of our styles is in the fonts (`tools/ui.py`), or macOS keeps
  tables of all its fonts for it; names in JSON are kept once; analysers are filled in place.
- `MYBRIR_PART=live` measures the open window, then the hidden one.

- **The window's picture alone is 20.7 MB** at this size (four bytes a pixel); hardly any of it is one colour.
- What the GPU needs goes 3 s after the last frame (15 MB) and is back in 1 ms (`Painter::rest`). Anything live that draws more than
  40,000 pixels keeps it awake: the meters' numbers did, now their picture is as small as they are.
- Page text and fonts are dropped after loading. Tests need an autorelease pool per event, as in `check::wait`.
- Of the heap no part is large: background 2.7 MB, page elements 1.7, fonts 1.3, the shadows' patches 0.9.

### Releases, 2026-12-31

- `crates/mac-app/release.sh` makes `target/dist/MyBRIR-VERSION-arm64.dmg` and its checksum; the version is in `VERSION`, tags are
  `v0.1.0a`. It fails if a path of this Mac is in the app. Publishing: `gh release create`, account `palipeli`. The first three were pre-releases, which
  GitHub does not show beside the code; since 0.3.1b they are full releases, marked as the latest (owner, 2027-01-01).
- The app is complete in itself (`places.rs`: `Resources/ui`, the factory preset, licences from `tools/licences.py`). Test it like
  that: copied out of the image, under `sandbox-exec` with this folder denied, `MYBRIR_PART=window` and `live`.
- The blind test's track of `test_suite/` is in the app from the release after 0.1.0a on (owner, 2026-12-31, who has the rights to
  share it); the image grows from 12 to 36 MB. `MYBRIR_PART=song` plays it from a copy of the app without the project.
- The icon is the logo for now. Not notarised: macOS asks for "Open Anyway" in its settings.

### No WebAssembly, 2026-12-31

- **Owner**: gone from the repository are `vendor/` and what was left of the web app's upmix ("Virtual Surround": panel, buttons, curve,
  `app/surround.rs`), which could only have run as WASM. `tools/ui.py`: `upmix`. A saved open panel of it becomes the EQ.
- The gates run on the native cores only, now also app-core; same results as before, figure by figure. Two tests compare with the web app's
  own WASM and read it from the web app's folder: `briq-edits.mjs` and `joc-native.mjs`.
- The shared cores keep their `cfg(target_arch = "wasm32")` parts and names such as `openjoc-wasm`, so that changes of the web app can still be
  taken over. None of it is compiled for the Mac. `web-sys`, `js-sys` and `wasm-bindgen` here are our own stand-ins.

### Plan for 0.2.0a (owner, 2026-12-31), in this order

1. **A settings page** with
   1. Appearance: colours, another background picture for dark and for light mode, colours of the graph.
   2. DSP settings of `briq`: more of what the engine can do is to be set by the user.
   3. Licence and contributing.
2. **Inner features**
   1. The Effects menu: effects can be added, removed, changed and moved.
   2. The surround page: control of the room, with a meter, mute and solo and the rest for each channel.
3. **Release as 0.2.0a**, a pre-release, with the blind test's track.

Each step is committed when its checks pass. **Steps 1 and 2 are done, 3 is the tag `v0.2.0a`.** State:

- **Settings** (`crates/page/src/app/settings.rs`, markup in `tools/parts/settings.html`): a panel over the page (owner: "a new page on top of
  main MyBRIR"), its button above the logo. Kept in localStorage: `mybrirLook`, `mybrirOutput`; the user's pictures in the `files` store.
  Theme and pictures go to the window as wishes (`Wish::Theme`, `Wish::Backdrop`), links to the browser (`Wish::Open`).
- `sound::Output`: headroom, mono, swap, polarity and delay of each side, limiter; after the effects and also with DSP off. The limiter makes up
  loudness as browsers do, so a lower threshold is louder unless that is switched off.
- **The core's delay was broken** (also in the web app): fixed in `crates/briq` here.
- `MYBRIR_PART=settings`.
- **Effects menu** (`app/pipeline.rs`): `EFFECTS` lists all that the engine plays, with their parameters; the same names as in `mac_core::chain`.
  Sections keep their tree (owner); moving a section takes its effects along. A new effect goes to the end of the last section that is on.
  The names and keys of Mid/side, Delay, Polarity and Mute are meant to be EffeTune's; not checked against a preset of its yet.
  The list is made only while the menu is open. Menus opened by the pointer stay when clicked, the next click closes them (owner).
- An event goes on after its element is gone: `webish::dom` asks whether it is there (`closest`, `all`, `first`), else the app ends.
- `MYBRIR_PART=effects`.
- The menus Display, Summing and Effects are nearly solid (96%); move is blue, remove is red, there is no copying (owner).
- **Surround page** (`page/src/spatial/strips.rs`, markup in `tools/parts/surround*.html`): a tab of the graph's lower drawer, for what the
  Spatial player plays. A strip for each speaker of its layout: meter (of what the track sends there, before the strip's level), M, S,
  polarity (a gain below zero), level, delay (the pair of ears is moved, `model::delayed`); beside them the room. The Room drawer's
  fields stay the ones that count, these only mirror them. Many strips are scrolled sideways. It is the only set of speaker meters.
- Its meters are one live canvas, drawn only while seen; its strips are made when it is first seen.
- The turning ring of Spatial's icon drew the whole page ten times a second while Spatial played: it is a live canvas now, and is seen
  again (it had no size, because its canvas had not been laid out when it was asked).
- `MYBRIR_PART=surround`: a track on the simulated output. The test stream has sound on the subwoofer only, so left and right are
  not checked there (`mac-core/tests/joc.rs` checks each speaker's place). The display has to be awake: `caffeinate -d -u`.
- **The whole interface is tested** (`mac-app/src/sweep.rs`; owner: "without a single glitch on every combination"). `MYBRIR_PART=sweep` opens every page,
  drawer and menu in five window sizes (`SIZE=0..4`) and both themes; `MYBRIR_PART=chance` (`SEED`, `ROUNDS`) uses it by chance: clicks,
  drags, wheel, keys, sizes. After each step: controls covered, cut off or outside, the page moved in its window, errors, slow frames, and the picture
  against one drawn anew. The Mac may be used meanwhile, but not its full screens. What it found, all fixed:
  - Clicks that replace their own list ended the app: replaced elements are freed before the next frame (`dom::free_replaced`).
  - The page could be scrolled by 13 points in its window (`body` had only `overflow-x`), and `blitz-dom` scrolled a root with `overflow: hidden`.
  - What was scrolled out of sight took clicks: `crates/blitz-dom` is a copy now, with `hit_inner`, `handle_pointerup` and custom widgets' input (`takes_input`) changed. What has a `z-index` was even drawn
    there: scroll areas are `isolation: isolate` (`app.css`).
  - `@container` and custom properties in `getComputedStyle` do not work here: widths of the window, and colours by way of unused borders.
  - No rule of a style sheet reaches into an SVG: the speaker map and the room preview were black, now they are canvases (`page/src/picture.rs`).
  - Opening the room list took 65 ms: the preview's curves are computed with vectors (25 -> 4 ms), rows out of sight come in the next frames.
  - Its own pictures are 20 MB each: with them the test process grows to 800 MB. `MYBRIR_NO_PICTURES=1` shows the app's own memory: 41-55 MB at rest over
    400 rounds, up to 170 MB with tracks and recordings loaded, which go again.
- A closed window (or a hidden app) gives its picture back (`put_away`): 34 MB instead of 55. It is drawn before it is shown again.
- Tests keep macOS from slowing them down behind other windows (App Nap): without that, all times are 3 times as long after a while.

### Next steps, written 2026-12-31 for a new session

1. With the owner: the Metal window by eye, a track by ear, quitting and closing the window while something plays, the menus.
2. Phase 4, what is left: with the owner, choose rooms and listeners in the app (first real downloads), export a room.
3. Phase 5, what is left: a real JOC track (see "Phase 5, Spatial").
4. Phase 6: the blind test gone through, first-run guide, release script.
5. Later (owner, 2026-12-31): a new app icon, realistic and detailed like Apple's own macOS icons (material, light, depth;
   the rounded square of macOS, all sizes from 16 to 1,024 pixels). Show the owner drafts before it goes into `app.sh`.

- Needs the owner: sound tests (ask first; a rebuilt app has to be allowed again), headphones out and in,
  Bluetooth, sleep, an hour of playing, an E-AC-3 JOC track.
- Python with Playwright and Pillow is `python3.15`. The page comparison needs the web repo next to this one.
- First commit 2026-12-31. Public on GitHub since then, under the AGPL-3.0 like the web app its cores come from.
