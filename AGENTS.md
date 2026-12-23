# Working on Torrent Cleanup

This repository builds `torclioa`, a Windows desktop app using Rust 2024 and
Slint. Use Rust 1.94 or newer. Keep `Cargo.lock` in version control and update
it alongside intentional dependency changes.

## Code map

- `src/app.rs` coordinates UI state, scans, and local verification.
  `src/app/library.rs` connects the UI to qBittorrent.
- `build.rs` compiles `src/ui/main.slint`. Edit the Slint source and Rust
  callbacks together when changing the UI. Piece details live in
  `src/ui/inspector.rs`.
- `src/torrent/` parses the manifest. `src/integrity/` reads the files in
  torrent order and verifies pieces, including pieces that span files.
- `src/scanner/` identifies cleanup candidates and validates selections.
  `src/deletion/` handles the Windows Recycle Bin.
- `src/qbittorrent/` handles the local Web API, file layout, and credentials.

## Behavior to preserve

- Keep long-running verification and client requests off the UI thread.
  Preserve unchecked selections when verification finishes.
- A failed piece can implicate several files. Leave suspect files unchecked
  and require confirmation before removing whole files.
- Revalidate paths at cleanup time. Reject links and junctions, recycle files
  individually or in a batch, and remove directories only when empty. Keep
  shared-folder and overlapping-torrent checks in place.
- Keep qBittorrent requests on loopback. Never log credentials or save them
  outside Windows Credential Manager. Starting a transfer requires explicit
  confirmation. Cancelling monitoring must leave the transfer alone.

## Verification

Run these checks from the repository root on Windows after Rust or UI changes.

```powershell
cargo fmt --all -- --check
cargo test --locked
```

Add regression tests near the affected module. Use temporary directories
and the injected recycle callback for cleanup tests. Use the loopback mock
in `src/qbittorrent/tests.rs` for client tests. For UI changes, run
`cargo run --locked` and exercise the affected flow with disposable files.
