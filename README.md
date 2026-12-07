# beichen-graves

Independent Rust/WASM timed death graves plugin for BeichenMC with safe placement, quick-loot and chest GUI looting, owner/public unlock timers, compass tracking, and zero idle tick overhead.

Target runtime: **BeichenMC `v0.2.0-mc26.3`** (`beichenmc:plugin@0.14.0` WIT / `wasm32-wasip2`).

## Features

- **Death Capture**: Stores player inventory, armor, offhand, and configurable XP fraction on `PlayerDeath`, suppressing raw item drops.
- **Safe Placement**: Searches for the nearest non-fluid, non-bedrock replaceable block around the death location with void and lava fallbacks.
- **Looting & Locks**: Right-click to open a 54-slot chest GUI or left-click punch to quick-loot directly into inventory; owner-only lock with configurable public-unlock timer.
- **Management & Tracking**: `/graves` interactive GUI, `/graves list`, `/graves compass` (plus automatic respawn compass), permission-gated `/graves tp <id>`, `/graves remove <id>`, and `/graves reload`.
- **Performance Gate**: When 0 active graves exist, `PlayerInteract`, `BlockBreak`, `Explode`, and the expiry sweep timer are all dynamically muted/cancelled (0.000 ms/tick idle overhead).

## Build

```bash
rustup target add wasm32-wasip2
cargo build --release -p graves --target wasm32-wasip2
```

Output component: `target/wasm32-wasip2/release/graves.wasm`

### Host Unit Tests (`graves-core`)

```bash
cargo test --target x86_64-pc-windows-gnu -p graves-core
```

## Interoperability Notice

This is an independent Rust implementation built for BeichenMC. No upstream source code is copied or bundled. Not affiliated with or endorsed by Graves, AngelChest, or their authors.

## License

MIT License (see `LICENSE`).
