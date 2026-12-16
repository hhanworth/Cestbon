"""Verify native ALAC PCM against synthetic 16/24-bit mono/stereo ramps.

Usage: python3 alac_matrix.py NATIVE_EXECUTABLE PRIVATE_RUNTIME
Requires the existing FFmpeg installation and unprivileged network namespaces.
"""
from pathlib import Path
import subprocess
import sys
import tempfile

executable, runtime = (str(Path(arg).resolve()) for arg in sys.argv[1:])
with tempfile.TemporaryDirectory(prefix="cestbon-alac-") as directory:
    for bits in (16, 24):
        for channels in (1, 2):
            pcm = bytearray()
            for frame in range(8197):
                for channel in range(channels):
                    value = (frame * 1733 + channel * 4400) % (1 << bits) - (1 << (bits - 1))
                    pcm.extend(value.to_bytes(bits // 8, "little", signed=True))
            for rate in (44100, 48000, 96000, 192000):
                fixture = Path(directory) / f"{bits}-{channels}-{rate}.m4a"
                subprocess.run([
                    "ffmpeg", "-v", "error", "-f", f"s{bits}le", "-ar", str(rate),
                    "-ac", str(channels), "-i", "pipe:0", "-c:a", "alac", "-bitexact", str(fixture),
                ], input=pcm, check=True)
                subprocess.run([
                    "unshare", "-Urn", "env", "-i", "PATH=/usr/bin:/bin",
                    executable, runtime, str(fixture),
                ], check=True, timeout=20)
