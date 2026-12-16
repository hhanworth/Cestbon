#!/usr/bin/env python3
"""Prepare pinned sources and a private, static Android dependency closure."""
import argparse
import base64
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import urllib.request

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
WRAPPER_REVISION = "bf6543eea84a9759db2343c53508b9bb7f970b3c"
HYBRIS_REVISION = "7079712a42ea2754adf747e70c6cc75764c8596e"
HEADERS_REVISION = "4e65f03beb300e92b8692c01ead91f2aec2e4cf5"
ROOTS = ("libandroidappmusic.so", "libstoreservicescore.so", "libmediaplatform.so", "libCoreLSKD.so")


def download(url):
    with urllib.request.urlopen(url, timeout=60) as response:
        return response.read()


def source(directory, repository, revision):
    marker = directory / ".cestbon-revision"
    if marker.exists() and marker.read_text().strip() == revision:
        return
    archive = download(f"https://codeload.github.com/{repository}/tar.gz/{revision}")
    directory.mkdir(parents=True, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as package:
        prefix = package.getmembers()[0].name + "/"
        for member in package.getmembers():
            if member.name.startswith(prefix):
                member.name = member.name[len(prefix):]
                if member.name:
                    package.extract(member, directory, filter="data")
    marker.write_text(revision + "\n")


def apply_patch(directory, filename):
    patch = HERE / "patches" / filename
    command = ["patch", "--force", "--fuzz=0", "--no-backup-if-mismatch", "-p1", "-i", str(patch)]
    # A second prepare run uses the already adapted fixed source tree.
    reverse = subprocess.run(command + ["--reverse", "--dry-run"], cwd=directory,
                             capture_output=True, text=True)
    if reverse.returncode == 0:
        return
    subprocess.run(command, cwd=directory, check=True)


def elf_dependencies(path):
    with path.open("rb") as file:
        header = file.read(20)
    if (len(header) != 20 or header[:6] != b"\x7fELF\x02\x01"
            or header[16:20] != b"\x03\x00\x3e\x00"):
        raise ValueError(f"expected x86_64 ELF DSO: {path}")
    result = subprocess.run(["readelf", "-dW", str(path)], check=True, capture_output=True,
                            text=True, env={**os.environ, "LC_ALL": "C"})
    return re.findall(r"\(NEEDED\).*?\[(.*?)\]", result.stdout)


def copy_runtime(wrapper, runtime):
    library_source = wrapper / "rootfs/system/lib64"
    pending = list(ROOTS)
    libraries = {}
    # libdl is the synthetic DSO supplied by libhybris's Android loader.
    while pending:
        name = pending.pop(0)
        if name in libraries or name == "libdl.so":
            continue
        libraries[name] = elf_dependencies(library_source / name)
        pending.extend(libraries[name])
    destination = runtime / "lib64"
    destination.mkdir(parents=True, exist_ok=True)
    for name in libraries:
        shutil.copy2(library_source / name, destination / name)
    manifest = {
        "source": "https://github.com/SyngUp/wrapper",
        "branch": "lite", "commit": WRAPPER_REVISION,
        "scope": "local loading and offline ABI calls; redistribution not established",
        "apk_version": None,
        "roots": ROOTS, "loader_provided": ["libdl.so"],
        "libraries": dict(sorted(libraries.items())),
    }
    (runtime / "dependencies.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return len(libraries)


def prepare_wrapper(wrapper, runtime):
    # The GitHub source archive's top-level directory includes the commit.
    # A local git checkout may have any name. Do not guess an APK version.
    if wrapper.name == "wrapper-" + WRAPPER_REVISION:
        revision = WRAPPER_REVISION
    elif (wrapper / ".git").exists():
        revision = subprocess.check_output(["git", "-C", str(wrapper), "rev-parse", "HEAD"], text=True).strip()
    else:
        raise ValueError(f"supply a local checkout or the extracted wrapper-{WRAPPER_REVISION} source directory")
    if revision != WRAPPER_REVISION:
        raise ValueError(f"unsupported wrapper source {revision}; expected {WRAPPER_REVISION}")
    count = copy_runtime(wrapper, runtime)
    print(f"runtime={runtime}\ncopied_libraries={count}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wrapper", type=Path, help="local pinned wrapper source with rootfs/system/lib64")
    parser.add_argument("--sources", type=Path, default=REPO / "target/apple-abi-sources")
    parser.add_argument("--runtime", type=Path, default=HERE.parent / "runtime")
    args = parser.parse_args()
    sources, runtime = args.sources.resolve(), args.runtime.resolve()
    if args.wrapper:
        prepare_wrapper(args.wrapper.resolve(), runtime)
    elif not (runtime / "dependencies.json").is_file():
        parser.error("first build requires --wrapper with the permitted local wrapper-lite source")
    source(sources / "libhybris", "libhybris/libhybris", HYBRIS_REVISION)
    headers = sources / "android-headers/cutils/native_handle.h"
    if not headers.exists():
        url = ("https://android.googlesource.com/platform/system/core/+/"
               f"{HEADERS_REVISION}/include/cutils/native_handle.h?format=TEXT")
        headers.parent.mkdir(parents=True, exist_ok=True)
        headers.write_bytes(base64.b64decode(download(url)))
    apply_patch(sources / "libhybris", "libhybris-native.patch")
    apply_patch(sources / "libhybris", "libhybris-in-process.patch")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"prepare: {error}")
