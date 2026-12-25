# Beichen Graves

Native Blood death-grave plugin for BeichenMC capturing player inventories into protected chest GUIs with compass tracking.

**v1.0.0-alpha.1 · BeichenMC v1.0.0-alpha.1 · Linux x86_64 · MIT**

Captures dropped inventories into safe grave locations on death with a 54-slot owner-locked loot GUI (including Loot All), expiry ticking, teleportation, and recovery compass support.

Commands: `/graves [list [player]|tp <id>|compass [id]|remove <id>|admin <list|clear|reload|status>]`.

Native package: `xb_graves` (live-reloadable, `caps: []`).

## Install

Download `xb_graves.so` and `SHA256SUMS` from the [alpha release](https://github.com/beichenmc/beichen-graves/releases/tag/v1.0.0-alpha.1). Run `sha256sum -c SHA256SUMS` in the download directory. With the server stopped, copy the verified libraries into `plugins/` and start BeichenMC with `--plugin-dir ./plugins`. Replace files with the same names rather than loading duplicate copies.

Native plugins run in the server process. Only load trusted code. Back up your data and test in a separate server directory before migrating; this alpha does not guarantee feature or data compatibility with [Rust/WASM v0.5](https://github.com/beichenmc/beichen-graves/tree/rust-v0.5).

## Build and test

Install [Blood 0.0.23](https://github.com/anomalyco/blood/releases/tag/v0.0.23), Clang 16+ and GNU binutils. From the repository root:

```sh
./build.sh
```

This checks and tests the workspace, then writes the native libraries and checksums to `dist/`. The [BeichenMC SDK snapshot](https://github.com/beichenmc/beichenmc/tree/e2c9d90a37ef1d018fd225722fb59e318aa90fee/pkg/xb_api) is included in `vendor/` with `xb_math`. No engine checkout or Rust toolchain is required.

## Interoperability Notice

This is an independent Blood implementation for BeichenMC. No third-party plugin source is bundled. Command and protocol names identify compatibility only; no affiliation or endorsement is implied.
