# Where the shared cores come from

`crates/{briq,ash-core,app-core,briq-surround,spatial,recorder,openjoc}`, `golden/`, `test_suite/`,
`fonts/`, `vendor/` and most of `tests/` were copied from the web app
(`github.com/palipeli/pubicBRIReq`) at commit `a898024` (2.7.3, 2026-12-30).

Changed here since then: vector code through `crates/simd` (NEON), instances (`briq::Engine`,
`ash_core::Session`), `Engine::cells_mut`, the fused multiply-adds, `tests/briq-bench.mjs --cycles`.

To take over later changes of the web app:

```sh
git -C ../pubicBRIReq log --oneline a898024..main -- native/briq native/ash-core native/app-core \
  native/briq-surround native/spatial native/recorder native/openjoc
git -C ../pubicBRIReq diff a898024..main -- native/briq | git apply --3way --directory=crates -p2
```

Then run the checks in `AGENTS.md` and write the new commit here. For the look:
`git -C ../pubicBRIReq log a898024..main -- index.html native/ui-core/src`.
