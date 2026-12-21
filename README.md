# Grid Bleed

Cells from neighbouring images bleed into each other through a square grid, so
a row of images reads like one strip that has been shuffled at the seams. Use
the live editor to tune it, or the command line to render files.

Each source cell is shown at most once. At every seam between image A and
image B, each position holds one cell from A and one from B. One output shows
one of them and the other output shows the other.

## Download

Get the build for your system from the
[Releases](https://github.com/BilakshanP/gridbleed/releases) page:

| System | File |
|---|---|
| Windows | `GridBleed-windows-x64.exe` |
| macOS, Apple Silicon (M1 and later) | `GridBleed-macos-apple-silicon.dmg` |
| macOS, Intel | `GridBleed-macos-intel.dmg` |
| Linux (x86-64) | `GridBleed-linux-x64.tar.gz` |

Then start the app as described below.

### These apps are not signed

The builds are not code-signed or notarised, because that needs paid developer
accounts. Your system will warn you the first time. The source is in this repo,
and you can build it yourself (see below) if you prefer.

**macOS** ("GridBleed can't be opened" or "is damaged")

1. Open the `.dmg` and drag `GridBleed.app` onto the Applications shortcut.
2. Right-click (or Control-click) `GridBleed.app`, choose **Open**, then
   **Open** again in the dialog. You only need to do this once.
3. If macOS still refuses, remove the download quarantine flag in Terminal:
   ```
   xattr -cr /path/to/GridBleed.app
   ```
   Then open it normally. On macOS 15 and later you may instead need to go to
   **System Settings, Privacy & Security** and click **Open Anyway** next to
   the blocked-app message.

**Windows** ("Windows protected your PC")

1. Double-click the downloaded `.exe`.
2. In the SmartScreen window click **More info**, then **Run anyway**.

**Linux**

```
tar xzf GridBleed-linux-x64.tar.gz
./gridbleed
```
If it does not start, make it executable with `chmod +x gridbleed`. It needs a
desktop with OpenGL (X11 or Wayland).

## Using the editor

1. Click **Add images…** or **Open folder…**, or drag image or video files
   onto the window. The images are shown in the order listed. Use the arrows to reorder.
2. Drag the picture with the mouse to swipe through the carousel. Stop halfway
   to see a seam between two images.
3. Adjust the settings on the left. They update live.

No photos are included, only the generated test patterns below. Use your own photos (JPEG, PNG or WebP) or
videos (MP4, MOV, WebM, MKV or M4V). Videos loop and play in step with each other.

### Test files

Generate test patterns (RGB test card, colour bars and a numbered pattern) so
you can try the editor without your own media. You need
[uv](https://docs.astral.sh/uv/); it fetches a copy of ffmpeg for the script, so
nothing else needs installing:

```
uv run testdata/make.py
```

This writes into `testdata/` (not tracked by git):

- `*_1080p.mp4` and `*_1080p.png`: matching 1920 x 1080 files (the ideal case).
- `rgb_720p.mp4`: same aspect ratio, smaller (gets scaled).
- `testsrc2_4x3.png` and `rgb_portrait.png`: different aspect ratios (get cropped).

Open them in the editor by passing the paths (videos need ffmpeg):

```
# three matching 1080p videos
cargo run --release --features app --bin app -- testdata/rgb_1080p.mp4 testdata/testsrc2_1080p.mp4 testdata/bars_1080p.mp4

# the same patterns as stills
cargo run --release --features app --bin app -- testdata/rgb_1080p.png testdata/testsrc2_1080p.png testdata/bars_1080p.png

# mixed sizes, to see the crop and scale warnings
cargo run --release --features app --bin app -- testdata/rgb_1080p.png testdata/testsrc2_4x3.png testdata/rgb_portrait.png testdata/rgb_720p.mp4
```

You can also drag the files onto the window, or use **Add images…**.

### Resolution and quality

Nothing is downsized unless you ask. The output uses the **first file's own
resolution**, and the **Output size** section lets you pick a lower one (2160p,
1440p, 1080p, 720p or 480p, keeping the first file's aspect ratio). Lower sizes
preview and export faster.

For the best results use files that share **the same resolution and the same
aspect ratio**. Any file that differs is scaled to fill the output and then
cropped in the centre to fit. The file list marks these files with a yellow
note, so you can see which ones are being cropped.

Two more things to know:

- The output is trimmed to a whole number of cells (centred), so a 1080p
  video with 24 px cells stays 1920 x 1080 but with 36 px cells becomes
  1908 x 1080. The size is shown under the cell size slider.
- Outputs are capped at 8192 px on the longest side.

Main settings:

- **from previous / from next:** which neighbours bleed in. Both on gives the
  complementary swap described above.
- **overlap:** how wide the seam block is.
- **density:** the mix. At 0.5 each side keeps about half of its own cells.
- **fade:** tapers the mix toward both ends of the seam block.
- **shape:** block (uniform), band, wave, circle or crescent.
- **cell size, grid lines, hold times, seed:** look and animation speed.
- **Copy CLI flags:** copies the command-line flags for the current look.

## Video and export

Videos and MP4 export need [ffmpeg](https://ffmpeg.org), which is not bundled.
Install it once:

| System | Command |
|---|---|
| macOS | `brew install ffmpeg` |
| Windows | `winget install Gyan.FFmpeg` |
| Debian or Ubuntu | `sudo apt install ffmpeg` |

The editor looks for it on your PATH and in the usual install folders. If it
cannot find it, the **Export** section shows the install command and a
**Locate ffmpeg…** button.

Click **Export…** to write the current look. Pick PNG stills (the frame shown
now) or tick **export MP4 videos** and set the length. Videos as input always
export as MP4. Files are named `out_1`, `out_2`, and so on, in the folder you
choose. PNG export needs no ffmpeg.

## Command line

The command-line tool renders PNG stills or MP4 videos with the same settings.
The output size defaults to the first input's own size (`--size WxH` or
`--height N` change it).
It is not in the downloads, so build it from source (see below). It needs
ffmpeg for MP4 output and for video inputs.

```
# stills
cargo run --release -- output/stills a.jpg b.jpg c.jpg

# animated videos, 5 seconds each
cargo run --release -- output/video --secs 5 a.jpg b.jpg c.jpg

# use every image and video in a folder, in natural name order (2 before 10)
cargo run --release -- output/stills --folder photos/

# keep the originals' size (the default), or choose one
cargo run --release -- output/video --height 1080 --fps 24 a.mp4 b.mp4 c.mp4

# see every option
cargo run --release -- --help
```

## Build from source

You need [Rust](https://rustup.rs). On Linux also install the development
libraries for xkbcommon, Wayland, X11 and OpenGL
(`libxkbcommon-dev libwayland-dev libx11-dev libgl1-mesa-dev` on Debian or
Ubuntu).

```
git clone https://github.com/BilakshanP/gridbleed
cd gridbleed

# the editor
cargo run --release --features app --bin app

# the command-line tool (the grid-transition binary)
cargo run --release -- output/stills a.jpg b.jpg c.jpg
```

The editor also accepts `--folder DIR` (alias `--dir`, same as the CLI), a bare
folder path, and image and video paths: `cargo run --release --features app --bin app -- a.jpg b.jpg`.
If a folder named `assets/` exists next to where you run it, the editor loads
up to four images from it at start.

## Publishing a release

Pushing a tag that starts with `v` builds all four downloads (`.exe`, two `.dmg` files and a `.tar.gz`) and attaches them
to a GitHub Release:

```
git tag v0.1.0
git push origin v0.1.0
```

## License

MIT, see [LICENSE](LICENSE).
