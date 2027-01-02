# Where the shared cores come from

`crates/{briq,ash-core,app-core,briq-surround,spatial,recorder,openjoc}`, `golden/`, `test_suite/`,
`fonts/` and most of `tests/` were copied from the web app
(`github.com/palipeli/pubicBRIReq`) at commit `a898024` (2.7.3, 2026-12-30).

Changed here since then: `crates/briq` (`1.1.0`) is specialized for MyBRIR and versioned independently from upstream `pubicBRIReq`
(retaining ABI 1 and the `<= -100 dB` numeric compatibility gate): `DelayOp::process` fix (Delay and Time Alignment wrote every frame of a block to one place; the web
app's still does), Volume and Tilt EQ for one side in `ash-core`'s `analyze_chain`, vector code through `crates/simd` (NEON), Accelerate `vDSP_fft_zip` convolver FFT on Apple silicon macOS,
instances (`briq::Engine`, `ash_core::Session`), `Engine::cells_mut`, the fused multiply-adds, `tests/briq-bench.mjs --cycles`.

The stereo upmix is gone (2026-12-31): of `briq-surround` only `fold.rs` and `layouts.rs` are here, so take over only changes of those.
What `app-core` and `ash-core` still know of the upmix stays, for gates such as `tests/r2-oracle.mjs` compare them with the web app.

To take over later changes of the web app:

```sh
git -C ../pubicBRIReq log --oneline a898024..main -- native/briq native/ash-core native/app-core \
  native/briq-surround native/spatial native/recorder native/openjoc
git -C ../pubicBRIReq diff a898024..main -- native/briq | git apply --3way --directory=crates -p2
```

Then run the checks in `AGENTS.md` and write the new commit here. For the look:
`git -C ../pubicBRIReq log a898024..main -- index.html native/ui-core/src`.

`crates/blitz-paint` and `crates/blitz-dom` are 0.3.0-beta.8 of `github.com/dioxuslabs/blitz` (MIT or Apache-2.0); changes are marked
"MyBRIR": our check marks, sliders and number arrows; clicks do not reach what is scrolled out of sight, and a root element with
`overflow: hidden` does not scroll.

`crates/headphones/data/headphones.bin` has AutoEq's measurements (`github.com/jaakkopasanen/AutoEq`, MIT) at commit `7ae0f56d53074872b028649617a22bbb4232feb7`
(2025-07-20), `fields.csv` the diffuse fields of the rigs; `tools/headphones.py` makes both and says where the curves are from. To take over later
measurements: a new clone, `tools/headphones.py pack CLONE`, then `cargo test -p headphones`, which also compares the rigs with each other.

`crates/openjoc` is the E-AC-3 JOC decoder: OpenJOC (`github.com/chyinan/OpenJOC`, Apache-2.0) at commit
`7047e3830ec5ba65055dbecccbec295c6dd850ad` with the web app's `native/openjoc/openjoc.patch`, only the crates that the
speaker renderer needs, without their tests. `tests/joc/*.ec3` are its test streams. To take over a later patch, apply
the difference to the same paths. In `crates/spatial`, `Player::set_output_rate` was added; its `web.rs` is not used here.
In `crates/briq-surround`, `Fold` may move between threads.
