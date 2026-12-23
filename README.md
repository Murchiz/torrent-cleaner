# Torrent Cleanup

Torrent Cleanup is a Windows desktop app that compares a download folder
with a `.torrent` file. It finds extra and missing files, checks piece
integrity, and lets you review what to remove. You can run local checks
without a torrent client or connect to qBittorrent to recheck and repair a
download.

## Build and run

Use Rust 1.94 or newer on Windows. From the repository root, run these
commands in PowerShell.

```powershell
cargo build --release --locked
.\target\release\torclioa.exe
```

## Check a local download

**Use a folder dedicated to this torrent.** A standalone scan preselects
extra files and empty folders, even if they belong to another download.

1. Choose a **Torrent file** and its **Download folder**. Select the folder
   that contains the paths listed under **Torrent files**. For example, if
   the torrent lists `audio\track.flac` and the file is at
   `D:\Downloads\Album\audio\track.flac`, choose `D:\Downloads\Album`.
2. The folder scan runs automatically. Review **Missing** and **Cleanup**.
   If most files appear missing, check the folder choice before continuing.
   The cleanup scan compares filenames, so it can miss an extra copy of a
   listed file in another subfolder.
3. Choose **Check integrity** to verify file contents. Open **Piece inspector**
   to see which files and byte ranges overlap a missing or mismatched piece.
   A mismatch in a shared piece cannot pinpoint which file is damaged.
4. Review the checked items under **Cleanup**. Suspect files start unchecked.
   Removal applies to **whole files**, including any valid pieces.
5. Choose **Remove selected**, then **Confirm removal**. The app asks Windows
   to move selected files to the Recycle Bin and removes empty subfolders.

## Using qBittorrent 5.x on the same PC

1. In qBittorrent, open **Tools → Options → Web UI**. Enable the Web UI and
   bind it to `127.0.0.1`. Use HTTP on port `8080`
   or another local port. Keep authentication and CSRF protection enabled.
   No firewall or router changes are needed.
2. In Torrent Cleanup, click **qBittorrent**, enter the same port, and choose
   a sign-in method.
   - For **API key** (qBittorrent 5.3+), use **Copy API key** in the Web UI settings.
     If there is no key yet, generate one and apply the change. Paste only the
     key into Torrent Cleanup, without `Bearer`. Generating a replacement key
     invalidates the previous one for other apps.
   - For **Password**, enter the Web UI username and password.

   Click **Connect**. The optional save checkbox stores the selected credential
   in Windows Credential Manager and reconnects on launch. **Disconnect & forget**
   removes the local copy. The API key remains valid in qBittorrent.
3. Search by name or info hash, then **Open** a torrent. The app reads the
   exported metadata in memory and resolves the current file names and
   location. Opening a torrent neither starts it nor verifies the disk.
4. **Piece inspector** shows the client's snapshot. *Unavailable* does not
   distinguish corruption from data not yet downloaded. For a fresh result,
   stop the torrent in qBittorrent and choose **Force recheck**. The app
   waits for the client to finish, without performing another local hash pass.
5. To download data, use **Recheck & repair** and **Confirm start**. After
   a confirmed client recheck the action is **Start repair**, avoiding a
   second recheck. qBittorrent controls file priorities, downloading and
   subsequent seeding. Transfers continue after you click **Stop monitoring**.
   Use qBittorrent to stop an active transfer.

**Automatic** uses qBittorrent for matching v1 info hashes and the native
checker for unmatched torrents. **Native only** always hashes locally.
If paths have changed, reopen the torrent from the library. If a very short
recheck finishes between polls, the app cannot confirm it and will not send
a start command. Reopen the torrent for a new snapshot.

## Limits and cleanup

- Use local, accessible paths and v1-compatible torrents. Pure v2 torrents
  are unsupported. For qBittorrent integration, the client must already have
  the metadata and the file layout must match, including padding.
- Imported single-file and rootless torrents do not trigger cleanup scans of
  the shared save folder. For a dedicated directory, stop the torrent before
  cleanup. While connected, overlapping client content blocks removal.
- The app does not edit resume data or remove torrents.

## Development

Run `cargo run --locked` for a development build and `cargo test --locked`
to run the tests. The qBittorrent tests use a local mock server. See
[AGENTS.md](AGENTS.md) for the code map and verification guidance.

## Windows builds and releases

Both pipelines build and test in release mode. They publish `torclioa.exe`
under a tag such as `v1.0.0` from the package version in `Cargo.toml`.
Before each new release, bump that version, run `cargo check` to refresh
`Cargo.lock`, and commit both files. Existing tags block publication.

- **GitHub** builds branch pushes and pull requests. Download the executable
  from the `torclioa-windows` workflow artifact. To publish, open **Actions →
  Windows → Run workflow**, select the branch, and check **Publish a release**.
  Leave it unchecked for a manual build without a release.
- **GitLab** runs only from **Build → Pipelines → New pipeline**. Select a
  branch and start the pipeline. A successful build and test run automatically
  publishes a release with the executable in the Generic Package Registry.
  The configuration uses a GitLab-hosted Windows runner and a Linux Docker
  runner. Adjust the runner tags for self-managed runners.
