# /// script
# requires-python = ">=3.9"
# dependencies = ["imageio-ffmpeg"]
# ///
"""Generate synthetic test inputs (RGB test card, colour bars, numbered pattern).

Run:  uv run testdata/make.py [outdir]      (default: testdata/)

Uses the ffmpeg binary that ships with imageio-ffmpeg, so nothing else needs
installing. The files are generated, never committed.
"""
import subprocess
import sys
from pathlib import Path

import imageio_ffmpeg

FFMPEG = imageio_ffmpeg.get_ffmpeg_exe()
OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent
OUT.mkdir(parents=True, exist_ok=True)


def run(*args):
    subprocess.run([FFMPEG, "-loglevel", "error", "-y", *args], check=True)


def vid(name, src, size, secs=4):
    run("-f", "lavfi", "-i", f"{src}=size={size}:rate=30", "-t", str(secs),
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "26", str(OUT / f"{name}.mp4"))


def still(name, src, size):
    run("-f", "lavfi", "-i", f"{src}=size={size}:rate=1", "-frames:v", "1", str(OUT / f"{name}.png"))


# Same resolution and aspect ratio: the ideal case (1920x1080, 16:9).
for name, src in [("rgb_1080p", "rgbtestsrc"), ("testsrc2_1080p", "testsrc2"), ("bars_1080p", "smptehdbars")]:
    vid(name, src, "1920x1080")
    still(name, src, "1920x1080")

# Mismatches, to check the warnings and the crop/scale behaviour.
vid("rgb_720p", "rgbtestsrc", "1280x720")        # same aspect, smaller
still("testsrc2_4x3", "testsrc2", "1600x1200")   # different aspect (4:3)
still("rgb_portrait", "rgbtestsrc", "1080x1920") # portrait
print(f"wrote test files to {OUT}")
