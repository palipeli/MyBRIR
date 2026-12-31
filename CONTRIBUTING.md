# Contributing to MyBRIR

Reports, ideas and code are welcome.

## Reporting a problem

Open an [issue](https://github.com/palipeli/MyBRIR/issues) and say what you did, what you expected and what happened. Add:

- the version (Settings, "Licence and contributing") and your macOS version and Mac,
- the output device (speakers, headphones, adapter, Bluetooth), and whether BlackHole 16ch was in use,
- the preset or room, if the sound is what is wrong.

If the app ended by itself, macOS has a report: Console, "Crash Reports", `mybrir`. Read it before you attach it; it has paths of your Mac.

## Code

- MyBRIR is Rust: no web view, no WebAssembly, no JavaScript in the app. It is for Macs with Apple silicon, macOS 14.4 or later.
- `AGENTS.md` has the rules, where things are and how to run the checks. All of them have to pass.
- The audio thread neither allocates, frees, locks nor waits.
- A change of the sound needs a measurement. The numeric limits of the checks are never relaxed.
- Errors are shown. There are no silent fallbacks.
- One matter per pull request, with a line on how you tested it.

## Licence

MyBRIR is under the GNU AGPL 3.0 (`LICENSE`). What you contribute is under the same licence, and has to be yours to give.
