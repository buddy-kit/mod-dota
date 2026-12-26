# mod-dota

Native Dota 2 game module for Buddy, extracted into an independent source
repository. It retains the GSI recorder, lossless match history, offline replay
analytics, shared desktop/web Dota review, in-game transparent and Vulkan HUDs,
and the original standalone application. The existing Dota data/config paths
are unchanged.

## Build prerequisites

Check out the Buddy platform SDK as a sibling directory named **Buddy**:

```
repos/
  Buddy/
  mod-dota/
```

The game workspace depends on Buddy's shared networking, report protocol,
storage codec, AI provider, overlay wire, locales and widget crates via Cargo
path dependencies. Dota-specific application, reference/assets, analytics and
Vulkan layer sources live here. Install a current stable Rust toolchain and
the native development dependencies appropriate to the OS (on Linux: GTK 3,
X11/Wayland development support and pkg-config).

```sh
cargo build --locked --release -p dk2b
cargo build --locked --release -p dk2b-vulkan-layer  # Windows/Linux only
cargo run --locked -p dk2b -- --buddy-plugin-info
cargo test --locked -p dk2b -p dota-review
```

The `--buddy-plugin-info` command emits only the stable metadata JSON and exits
without touching configuration, recordings, Steam or the daemon. Normal app
startup and existing CLI flags remain available. Vulkan users need the layer
library next to the executable; macOS uses the existing non-Vulkan window mode.

## Experimental embedded desktop UI

Buddy may launch the module with `--buddy-plugin-ui` to request native-egui
frames over the versioned SDK stdin/stdout protocol. This uses the existing
Dota Desktop and theme, not a second UI. `--buddy-plugin-ui --offline` uses an
isolated temporary data directory and does not start or contact the recorder;
an explicit test directory may be provided with `--data-dir`. Without
`--offline`, the original daemon is prepared and connected normally.
Native secondary viewports, tray, window overlay and Vulkan overlay are not
rendered by this experimental host surface; use standalone mode for the full
native/overlay behavior.

## Plugin distribution

The root `plugin.json` declares the game ID `dota2`, display name, package version,
platform API/protocol and native entrypoints. The shared Buddy release workflow
calls this repository's `scripts/build-plugin.py --target <rust-target> --stage
<absolute-directory>` hook; it builds the game executable, required Windows
DLL/Linux .so and bundled font license notices. The platform owns the final
ZIP, versioned manifest, checksums and catalog release JSON. Supported targets:
Windows x86_64, Linux x86_64, macOS arm64 and macOS x86_64.

The active thin caller in `.github/workflows/plugin-release.yml` uses
`buddy-kit/buddy` pinned to the immutable `v0.1.0` SDK tag. Publish that SDK
tag before pushing the first Dota module tag. This fresh repository has no
remote or published artifacts.

For Dota-specific UI and overlay architecture see [UI contract](docs/plugin-ui.md),
[overlay composer](docs/overlay-composer.md) and [Vulkan overlay](docs/vulkan-overlay.md).
The Report Server is maintained in Buddy; the same Dota review crate is linked
by desktop and the browser. Run the copied local smoke entry points against an
explicit isolated Buddy receiver; never use production data for test runs.

### Linux release prerequisites

The desktop tray uses GTK3. Ubuntu-built releases must not acquire a direct libxdo dependency: Arch Linux now provides libxdo.so.4, while the immutable v0.1.2-rc2 release requires libxdo.so.3. A new release from this source is required; do not substitute a fake SONAME symlink. The release build checks both ELF files using readelf.
