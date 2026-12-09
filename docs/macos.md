# macOS native build

The native macOS build uses shared Rust services, Slint/winit/FemtoVG, AppKit window integration (`NSGlassEffectView` on macOS 26+ with `NSVisualEffectView` fallback on macOS 13–25) and AVFoundation background playback. Starting with **v0.9.0**, macOS releases target **Apple Silicon (`arm64`) on macOS 13.0+** only; Intel Mac (`x86_64`) remains supported on stable **v0.8.6**.

## Get and install the app

Download the Apple Silicon (`arm64`) DMG and `SHA256SUMS` from GitHub Releases. Intel Mac users should stay on `v0.8.6` Universal.

Quit any running PortCanvas before replacing an installed copy. Open the DMG, drag `PortCanvas.app` to Applications, then open the copy in Applications and eject the disk image.

The app is **ad-hoc signed and not Apple notarized**. macOS may block its first launch after download. After verifying the source, use System Settings → Privacy & Security → Open Anyway for this app and complete macOS's confirmation. Do not disable Gatekeeper globally. No Developer ID certificate or notarization credential is used by CI. `SHA256SUMS` checks transfer integrity; it does not establish publisher identity. The archive's app signature can be inspected with:

```bash
codesign --verify --deep --strict --verbose=2 /Applications/PortCanvas.app
codesign -d --verbose=4 /Applications/PortCanvas.app
```

## Data, first migration and recovery

Stable data lives in `~/Library/Application Support/PortCanvas/Stable`; Beta uses `Beta` separately. `WCS_DATA_DIR` selects an absolute isolated data directory for testing. Quit the application before making a backup of its data directory. Removing the application does not remove your data.

The historical v0.5.95 Mac app uses a different implementation and manual updates. After installing the native app, use Devices → Import Data and select the legacy `devices.json` or an exported `.portcanvas` file. Review the preview before confirming. PortCanvas preserves source files and can restore the pre-import state. Keep original managed background files until import and reopening have been checked. Windows DPAPI credentials require password re-entry on Mac. Same-account Mac credentials rely on the existing Keychain identity. Complete any system Keychain prompts in macOS.

The native updater selects `darwin-aarch64` or `darwin-x86_64`, verifies the complete downloaded archive against the signed version, and replaces the full installed application before relaunch. A separate helper waits for the old application to exit, exchanges the bundles atomically, and waits for the replacement to render before removing old code. Failed startup stops the new process, restores the old bundle and restarts it. User data is retained. Updates require a writable installed location and an original bundle this account can remove; locked, read-only, linked or differently owned installations require a manual app replacement. The incoming bundle must match the installed signing team (including ad-hoc status). A channel with only Windows entries means no applicable Mac update. The public Windows `latest.json` is unchanged by Mac test builds. Publisher update keys are not generated or replaced by this build. If installation or replacement fails, keep your data directory, quit the application, and reinstall a verified complete app from a trusted DMG; do not delete data to repair the executable.

## Build on macOS

Install Xcode 26+ (or Command Line Tools with the macOS 26+ SDK) and Rust 1.90.0. Select that Xcode with `DEVELOPER_DIR` or `xcode-select`; the SDK supplies Liquid Glass declarations while the application deployment target remains macOS 13.0. The native build has no Node.js, npm, browser or Python runtime requirement after installation. Python 3 is used only for build tooling. The script builds both targets, makes the icon from the retained brand PNG, bundles notices, ad-hoc signs, verifies the app, and creates the updater tarball and DMG. It refuses to overwrite an existing output directory.

```bash
rustup toolchain install 1.90.0 --profile minimal
rustup target add --toolchain 1.90.0 aarch64-apple-darwin

# Choose cache locations outside any synchronized project directory.
export CARGO_TARGET_DIR="$HOME/Library/Caches/PortCanvas/build"
export WCS_TEST_ROOT="$HOME/Library/Caches/PortCanvas/tests"
export WCS_DATA_DIR="$WCS_TEST_ROOT/gui-data"
export TMPDIR="$HOME/Library/Caches/PortCanvas/tmp/"
mkdir -p "$CARGO_TARGET_DIR" "$WCS_DATA_DIR" "$TMPDIR" "$HOME/Library/Caches/PortCanvas/packages"
export MACOSX_DEPLOYMENT_TARGET=13.0
export RUSTUP_TOOLCHAIN=1.90.0
export PORTCANVAS_TEST_KEYCHAIN_SERVICE="io.portcanvas.test.credentials.local-$(uuidgen)"
cargo fetch --manifest-path app/native-probe/Cargo.toml --locked --target aarch64-apple-darwin
python3 -B app/tools/macos_test_keychain.py test --manifest-path app/core/Cargo.toml --locked --features downloads
python3 -B app/tools/macos_test_keychain.py test --manifest-path app/native-probe/Cargo.toml --locked
python3 -B -m unittest discover -s app/tests -p 'test_*.py'
python3 -B app/tools/macos_test_keychain.py cleanup
bash app/tools/build-macos.sh --output "$HOME/Library/Caches/PortCanvas/packages/native-0.9.0"
```

The test wrapper records exact executable-specific disposable Keychain services in `WCS_TEST_ROOT/test-keychain-items.tsv`, alongside the unit tests' random service ledger. Run `cleanup` even after a failed test: it validates every ownership record, removes only those exact services for the test key account, and verifies their absence. It does not enumerate Keychain entries or delete by prefix. Keep `WCS_TEST_ROOT` isolated for this run.

The output contains `PortCanvas.app`, `PortCanvas_0.9.0_arm64.dmg`, `PortCanvas_0.9.0_arm64.app.tar.gz`, `SHA256SUMS` and `validation.json`. `Contents/Resources/BUILD-INFO.json` records source revision, whether the checkout has local modifications, build epoch, version and signing status. The packaging check covers the `arm64` Mach-O slice, macOS 13.0 load commands, system-only dynamic dependencies, bundle metadata, icon, licenses, ad-hoc signature and DMG integrity.

Cargo lockfiles, Rust version and the deployment target define repeatable build inputs. Tar ownership, timestamps and entry order are normalized from `SOURCE_DATE_EPOCH` (default: source commit time), and archives contain only regular files/directories under one `PortCanvas.app` root. DMG filesystem metadata and host SDK/compiler differences mean the complete output is not claimed to be byte-for-byte reproducible. Mac CI builds and live-tests the Apple Silicon (`arm64`) package on the `macos-26` runner. Each run records its actual OS, architecture and SDK. Windows still uses `app/tools/build-native.sh` and its existing installer/CI.
