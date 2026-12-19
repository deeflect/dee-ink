# `dee-faststart` (`faststart-rs`)

Zero-dependency pure-Rust MP4/MOV `faststart` relocator. Moves `moov` immediately after `ftyp`, patches every 32-bit `stco` (with `u32::MAX` >4 GiB overflow guard) and 64-bit `co64` chunk offset across all tracks, preserves `mdat` bit-for-bit with FIPS 180-4 SHA-256 verification, and compiles to both a `#![forbid(unsafe_code)]` native CLI and a `<20 KiB` gzipped `no_std` WebAssembly module.

## Build

```sh
cargo build --release --offline
cargo build --target wasm32-unknown-unknown --profile wasm-release --lib --offline
cargo test --release --offline
```

## Usage

```sh
dee-faststart check clip.mp4 --json
dee-faststart check clip.mp4 --strict
dee-faststart fix clip.mp4 clip-faststart.mp4 --json
dee-faststart fix clip.mp4 --dry-run --json
dee-faststart fix clip.mp4 --in-place --json
dee-faststart verify clip.mp4 clip-faststart.mp4 --json
dee-faststart bench clip.mp4 --iters 5 --json
```
