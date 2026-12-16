"""Regenerate stereo-24.m4a from two synthetic 24-bit ramps (FFmpeg, no media input)."""
from pathlib import Path
import subprocess

pcm = bytearray()
for frame in range(8197):
    for channel in range(2):
        value = (frame * 1733 + channel * 4400) % (1 << 24) - (1 << 23)
        pcm.extend(value.to_bytes(3, "little", signed=True))
subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "s24le", "-ar", "48000", "-ac", "2",
                "-i", "pipe:0", "-c:a", "alac", "-bitexact", str(Path(__file__).with_name("stereo-24.m4a"))],
               input=pcm, check=True)
