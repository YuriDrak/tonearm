# Contributing

Thanks for taking a look at tonearm. This is a small project; issues and pull requests
that keep the design coherent are welcome.

## Before you start

- Read `README.md` for the build steps and `ARCHITECTURE.md` for how the parts fit
  together. `PROTOCOL.md` is the remote-control wire protocol.
- Media sources are deliberately limited to Navidrome (Subsonic/OpenSubsonic) and
  Jellyfin. Please do not add other providers.
- The core, playback engine, DSP chain and remote protocol need tests. UI work should
  at least keep the existing UI-model tests passing.

## Getting set up

```bash
cargo build --workspace
cargo test --workspace
cargo fmt --all && cargo clippy --workspace --all-targets
```

Android work also needs NDK r30 and `cargo-ndk`; `scripts/build-android.sh debug` builds
the APK. CI runs fmt, clippy (`-D warnings`), the full test suite, the Android cross-build
and the ARM64 hub build, so a green local run is the best predictor of a green PR.

## Pull requests

- Keep a PR to one idea. Small, reviewable commits are easier to follow than one large one.
- Say what the change does and how you tested it. If it changes behaviour on a device,
  mention the hardware and platform version.
- Update `PROGRESS.md` when you move a feature's status, and the docs in `docs/` when you
  change a design decision.

## Style

- Rust: the workspace lints in the root `Cargo.toml` are the baseline. No `unsafe` in the
  workspace crates.
- Real-time code (`tonearm-dsp`, the playback render thread) must not allocate, lock, do
  I/O or log.
- Kotlin: Material 3 with the tokens in `android/app/src/main/java/dev/tonearm/app/ui/theme`;
  the design record is `docs/android-ui.md`.

## License

By contributing you agree that your contribution is licensed under the
[Mozilla Public License 2.0](LICENSE), the license of the project.
