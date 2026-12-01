# Mod Updater

A tiny Windows tray app that keeps a Minecraft mod folder in sync with a **manifest URL**.
Click the icon: it checks, downloads what is new, verifies it, and swaps it in. Point it at a
different manifest and it works for any modpack.

- One self-contained EXE, about 290 KB, no installer, no runtime to install.
- Idle cost: about 1 MB of RAM and 0 CPU. There is no timer and no polling; the process sleeps
  in the Windows message loop until you click it (numbers below).
- Windows 10 / 11 only.

## Install

1. Download `mod-updater.exe` from the [latest release](../../releases/latest) and put it anywhere.
2. Run it. An icon appears in the notification area (click the `^` if Windows hid it).
3. Right-click the icon, choose **Start with Windows** if you want it at login.

The EXE is **not code-signed**, so Windows SmartScreen may say "Windows protected your PC" on first
run. Choose *More info* then *Run anyway*. You can verify the download against
`mod-updater.exe.sha256` on the release page, or build it yourself (see below).

## Use

| Action | What happens |
| --- | --- |
| Starts | One automatic check. A toast appears only if something was updated. |
| Left-click | Check now (a click during the startup check still gets its toast); install if newer. Toast: "Updated Claude SMP to 1.9.8, restart the game to use it" or "Already up to date". |
| Right-click | Menu (below). |

Tooltip: `Mod Updater: up to date`, `update available`, `updating` (or `last check failed (see log)`).
The icon colour follows it: green, orange, blue, red.

Menu:

- **Check for updates now**: same as left-click.
- **Last updated: 2026-12-01 20:00:22 (1.9.9)**: when and which version was last installed (or `never`).
  A `Pending` line appears when an update is waiting on a locked file.
- **Settings...**: opens `config.json` in your default editor (no settings window; see below).
- **Game folder**: lists the Modrinth App profiles, Prism instances and `.minecraft` it found; click one
  to use it. The current one is ticked.
- **Start with Windows**: toggles a `HKCU\...\Run` entry (no admin needed).
- **Open mods folder**
- **Quit**

If the game is running and a jar is locked, nothing is changed, the menu shows *Pending: close the
game, then check again*, and the next click retries. The old and new version of a mod are never left
side by side.

## Configuration

Files live in `%APPDATA%\ModUpdater\` (set `MOD_UPDATER_HOME` to use another folder):

| File | Purpose |
| --- | --- |
| `config.json` | Your settings. Created with defaults on first run; re-read on every check, no restart needed. |
| `state.json` | Last installed version and times. Safe to delete: files are re-verified by hash anyway. |
| `updater.log` | Small log, rotated at 128 KB to `updater.log.1`. |

```json
{
  "manifest_url": "https://mc.sirbepy.dev/updater/manifest.json",
  "game_dir": "",
  "instance_hint": "Claude SMP",
  "allow_insecure_loopback": false
}
```

- `manifest_url`: the manifest to follow. Use any HTTPS URL, for example a GitHub raw link.
- `game_dir`: the folder that contains `mods/`. Leave empty to autodetect (below), or set it
  (use `\\` or `/` in JSON), e.g. `C:\\Users\\you\\AppData\\Roaming\\.minecraft`.
- `instance_hint`: autodetect picks the launcher instance whose name contains this text, ignoring case
  and treating `-`/`_` as spaces (Modrinth names folders like `Claude-SMP-26.3`). With several
  matches the shortest name wins. If empty, the manifest's `name` is used instead.
- `allow_insecure_loopback`: testing only. Allows plain `http://` to `127.0.0.1` / `localhost`.

Autodetect looks in `%APPDATA%\ModrinthApp\profiles\*`, `%APPDATA%\PrismLauncher\instances\*\minecraft`
and `%APPDATA%\.minecraft`. It never guesses: no match means an error toast, and you pick a folder
under **Game folder** or set `game_dir`. Plain `.minecraft` is only used if you pick it.

## Manifest format (schema 1)

```json
{
  "schema": 1,
  "name": "Claude SMP",
  "version": "1.9.8",
  "files": [
    {
      "path": "mods/classes-tree-1.1.0.jar",
      "url": "https://mc.sirbepy.dev/downloads/classes-tree-1.1.0.jar",
      "sha256": "<64 hex characters>",
      "size": 152938
    }
  ],
  "remove": ["mods/classes-tree-*.jar"]
}
```

| Field | Rules |
| --- | --- |
| `schema` | Must be `1`. Other values are refused. Unknown extra fields are ignored. |
| `name` | Shown in toasts. Also the autodetect hint if `instance_hint` is empty. |
| `version` | Dotted version (`1.9.8`, `2.0.0-beta.1`). Shown in the menu and used to word the toast. |
| `files[].path` | Relative to the game folder, `/` separators. See "Allowed paths". |
| `files[].url` | `https` only. Redirects are followed (max 5, never downgraded to http). |
| `files[].sha256` | Hex digest of the file. The download is rejected if it does not match. |
| `files[].size` | Exact size in bytes (1 to 256 MiB). Also the hard download cap for that file. |
| `remove` | Optional globs (`*`, `?` in the file name only) of old files to delete, e.g. `mods/old-*.jar`. |

**Behaviour.** On each check the updater downloads the manifest, then for every file compares size and
SHA-256 of what is on disk. Missing or different files are downloaded to a staging folder inside the game
folder (`.modupdater`), verified, and only then swapped into place together with the `remove` deletions.
A deleted or corrupted mod is therefore restored on the next check even if the version did not change.
A `remove` glob never deletes a file the manifest installs (so `mods/classes-tree-*.jar` next to
`mods/classes-tree-1.1.0.jar` is fine). If the manifest version is older than the installed one, the
folder is rolled back to match and the toast says so.

**Allowed paths.** A path must be relative, have no `..`, `.`, empty, `\`, `:` or drive parts, no
Windows device names (`CON`, `NUL`...), and live in one of three folders with an allowed extension:

- `mods/`: `.jar`,
- `config/`: `json json5 toml properties cfg conf yml yaml txt ini`,
- `resourcepacks/`: `.zip`.

Everything else (other folders such as `versions/` or `libraries/`, `.exe`, `.dll`, `.bat`, ...) is
rejected when the manifest is read. `remove` patterns follow the same rules, must have a literal
allowed extension, and need at least 3 literal characters before the first wildcard, so `mods/*` and
`mods/*.jar` are refused but `mods/classes-tree-*.jar` is fine. Nothing the updater downloads is
ever executed.

### Hosting a manifest for another modpack

You only need two things on the internet: the manifest and the files it points to. Free GitHub options:

1. Make a repo, for example `you/my-modpack`. Put `manifest.json` in it.
2. Host the jars as **release assets**: create a release `v1.0.0`, attach the jars. Each file's URL is
   `https://github.com/you/my-modpack/releases/download/v1.0.0/my-mod-1.0.jar`.
3. Get each hash and size: `Get-FileHash my-mod-1.0.jar -Algorithm SHA256` and the file length in bytes.
4. The manifest URL is the raw link:
   `https://raw.githubusercontent.com/you/my-modpack/main/manifest.json`.
   Set that as `manifest_url` (or give players a `config.json` containing it).

To ship an update: upload the new jars to a new release, edit `manifest.json` (new `version`, new `files`,
old names in `remove`), commit. Players pick it up on their next check. GitHub's raw host can cache a file
for a few minutes. The same manifest works from any static host (GitHub Pages, S3, your own site).

## Security model

- HTTPS only, for the manifest and every file. A redirect to plain http is refused. TLS is Windows' own
  (WinHTTP, system certificate store and proxy settings).
- Hard limits: 1 MiB manifest, 500 files, 256 MiB per file, 1 GiB total; each download is capped at its
  declared size.
- SHA-256 and size are checked before a file goes live; a mismatch deletes the download and leaves your
  current files alone.
- Writes and deletions are confined to the game folder by path validation (see Allowed paths). It
  follows the manifest's author, so only point it at manifests you trust: they decide which mods you run.
- The EXE is unsigned. Releases are built by GitHub Actions from this repo.

## Why Rust + raw Win32 + WinHTTP

The brief was smallest footprint and lowest idle RAM, with no polling loop.

- **No GUI framework.** The tray is a hidden window, `Shell_NotifyIconW` and `TrackPopupMenu` through
  `windows-sys` (Microsoft's raw bindings, no runtime). Crates like `tray-icon` + `tao`/`winit` add an event
  loop and menu layer that this app does not need.
- **No bundled TLS.** WinHTTP ships with Windows, so there is no `rustls`/`ring`/`openssl` in the binary,
  and it uses the OS trust store and proxy settings.
- **Blocked, not polling.** The main thread sits in `GetMessageW`. A worker thread exists only during a
  check. After each action the working set is trimmed (`EmptyWorkingSet`).
- Go and C# Native AOT were the alternatives; both embed a runtime (garbage collector, scheduler) in the
  EXE and typically land at a few MB. That was not measured here: the Rust build was simply small enough
  not to need the comparison.

Dependencies (all pinned with `=` in `Cargo.toml`, `Cargo.lock` committed): `windows-sys` 0.101.0,
`serde` 1.0.229, `serde_json` 1.0.154, `sha2` 0.11.3. The resolved tree is 24 crates and `cargo audit`
reports no advisories (checked 2026-12-01 against 1594 RustSec advisories).

## Measurements

Release build (`opt-level = "z"`, LTO, `panic = "abort"`, stripped), Windows 11, measured 2026-12-01 after
a completed check, over 30 s of idle:

| | |
| --- | --- |
| EXE size | 293,888 bytes (287 KB) |
| Working set | 0.82 MB at the end of a 30 s idle window (1.0 to 1.1 MB in an earlier run) |
| Private working set | 0.58 MB (earlier run; private bytes committed: 2.5 MB) |
| CPU time used | 0 ms over 30 s, both runs |
| Threads / handles | 7 / 218 (earlier run) |

## Build and test

```
cargo test                       # 35 unit tests + 10 integration tests
cargo test -- --ignored          # also hits the real internet (HTTPS + redirect)
cargo build --release            # target\release\mod-updater.exe
```

The integration tests run the real install against an HTTP server on `127.0.0.1` and temp game folders:
fresh install, upgrade with removal of the old jar, restoring a deleted/corrupted mod, tampered hash,
wrong or oversized download, a jar locked by another process, redirect loop, and a hostile manifest.

Try the real EXE against a local pack (`scripts/`):

```
python scripts/make_pack.py C:\tmp\pack 8765 1.0.0      # manifest.json + a jar
python scripts/serve_for.py C:\tmp\pack 8765 600         # serves it for 10 minutes, then exits
# put {"manifest_url":"http://127.0.0.1:8765/manifest.json","game_dir":"C:\\tmp\\game",
#      "allow_insecure_loopback":true} in %MOD_UPDATER_HOME%\config.json, then run the EXE
powershell scripts\tray-drive.ps1 -Action left           # same as a left-click
powershell scripts\tray-drive.ps1 -Action menu -Out menu.png
```

## Releasing

Push a tag (`git tag v0.1.0 && git push --tags`). The `release` workflow runs the tests, builds the EXE on
`windows-latest`, and attaches `mod-updater.exe` and `mod-updater.exe.sha256` to a GitHub release.

## License

MIT, see [LICENSE](LICENSE).
