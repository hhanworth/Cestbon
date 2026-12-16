"""Check offline ABI calls and loader failures without changing the runtime."""
from pathlib import Path
import subprocess
import sys
import tempfile


def check_call(executable, runtime):
    with tempfile.TemporaryDirectory() as scratch:
        result = subprocess.run([executable, "--runtime", runtime, "--call"], text=True,
                                env={"TMPDIR": scratch}, capture_output=True, timeout=15)
        if any(Path(scratch).iterdir()):
            sys.exit(f"call: Apple request context left scratch data\n{result.stdout}{result.stderr}")
    expected = {
        "loaded=libCoreFP.so",
        "loaded=libCoreLSKD.so",
        "loaded=libCoreADI.so",
        "android_jni_on_load=resolved",
        "same_pid=1 android_string=1 apple_http_header=1 android_exception=1",
        "account_object=empty",
        "request_context=signed_out",
        "aac_sample_rate=48000 aac_channels=1 aac_pcm_frames=1024",
        "render_pcm_rate=48000 render_pcm_channels=1 render_pcm_frames=20480",
        "load=ready account=unavailable playback=unavailable",
    }
    missing = expected.difference(result.stdout.splitlines())
    if result.returncode != 0 or missing:
        sys.exit(f"call: exit={result.returncode}, missing={sorted(missing)}\n{result.stdout}{result.stderr}")


def check_error(case, executable, runtime, clang):
    with tempfile.TemporaryDirectory() as temp:
        libs = Path(temp) / "lib64"
        libs.mkdir()
        first = libs / "libc++_shared.so"
        if case == "missing-dependency":
            first.symlink_to(runtime / "lib64" / first.name)
            expected = ("load libc++_shared.so", "libc.so")
        elif case == "wrong-isa":
            with (runtime / "lib64" / first.name).open("rb") as f:
                header = bytearray(f.read(64))
            header[18:20] = (183).to_bytes(2, "little")  # EM_AARCH64
            first.write_bytes(header)
            expected = ("expected x86_64", first.name)
        elif case == "missing-symbol":
            # Matching ELF architecture, but no Apple account export.
            subprocess.run([clang, "--target=x86_64-linux-android22", "-fuse-ld=bfd",
                            "-nostdlib", "-shared", "-x", "c", "-", "-o", first],
                           input="int cestbon_fixture(void) { return 1; }\n", text=True, check=True)
            runtime_libs = runtime / "lib64"
            # Android root publication uses Bionic even when the fake C++ DSO does not.
            for source in runtime_libs.iterdir():
                if source.name not in (first.name, "libmediaplatform.so", "libstoreservicescore.so"):
                    (libs / source.name).symlink_to(source)
            for name in ("libmediaplatform.so", "libstoreservicescore.so"):
                (libs / name).symlink_to(first.name)
            expected = ("resolve", "AuthenticateFlow")
        elif case == "missing-fairplay-core":
            for source in (runtime / "lib64").iterdir():
                if source.name != "libCoreFP.so":
                    (libs / source.name).symlink_to(source)
            expected = ("library missing or unreadable", "libCoreFP.so")
        else:
            raise ValueError(case)
        result = subprocess.run([executable, "--runtime", temp, "--call"], text=True,
                                capture_output=True, timeout=10)
        if (result.returncode != 1 or not all(part in result.stderr for part in expected)
                or "load=ready" in result.stdout):
            sys.exit(f"{case}: exit={result.returncode}\n{result.stdout}{result.stderr}")


if __name__ == "__main__":
    case, executable, runtime, clang = sys.argv[1:]
    if case == "call":
        check_call(executable, Path(runtime))
    else:
        check_error(case, executable, Path(runtime), clang)
