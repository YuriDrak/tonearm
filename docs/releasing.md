# Releasing

How a tonearm release is cut. The version lives in two places: `version` in the root
`Cargo.toml` (`workspace.package`) and `versionName` / `versionCode` in
`android/app/build.gradle.kts`.

## Signing

The Android app is signed with a dedicated release key. **Back this key up**: Android
refuses updates signed with a different key, so losing it locks existing installs to the
version they already have.

| Item | Where |
|---|---|
| Keystore | `~/.local/share/tonearm/tonearm-release.jks` (never in the repository) |
| Credentials | same directory, `keystore.properties`; copied to `android/keystore.properties` |
| Alias | `tonearm` |
| SHA-256 (certificate) | `E2:24:2E:79:C5:C0:26:6B:8F:7B:E5:FE:F5:AB:FA:A1:AF:82:E2:0B:F7:35:33:AE:3B:35:93:25:EB:1A:51:91` |

`android/app/build.gradle.kts` reads `android/keystore.properties` when it exists
(gitignored) and falls back to the debug key otherwise, so fresh clones and CI still build.

## Building the APK

```bash
ANDROID_HOME="$HOME/Android/Sdk" scripts/build-android.sh release
```

The script builds `tonearm-ffi` for `arm64-v8a` and `x86_64`, regenerates the Kotlin
bindings and runs `assembleRelease`. The APK lands in
`android/app/build/outputs/apk/release/`.

## Cutting the release

1. Bump the version in both places, update `PROGRESS.md`, commit.
2. Build the APK, then rename it to `tonearm-<version>.apk` (no `debug`/`release`
   suffix, no ABI suffix — one APK carries both ABIs).
3. Verify the signature and the manifest:

   ```bash
   APK=tonearm-0.1.0.apk
   "$HOME/Android/Sdk/build-tools/$(ls "$HOME/Android/Sdk/build-tools" | sort -V | tail -1)/apksigner" verify --print-certs "$APK"
   $HOME/Android/Sdk/build-tools/*/aapt2 dump badging "$APK" | head -5   # not debuggable, versionName
   sha256sum "$APK"
   ```

4. Tag and publish:

   ```bash
   git tag -a v0.1.0 -m "tonearm 0.1.0"
   git push origin v0.1.0
   gh release create v0.1.0 tonearm-0.1.0.apk \
     --title "tonearm 0.1.0" --notes-file docs/release-notes/0.1.0.md
   ```

Release notes live in `docs/release-notes/`.
