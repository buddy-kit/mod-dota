#!/usr/bin/env python3
"""Buddy plugin build hook: compile the Dota executable and adjacent native layer."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def run(*args):
    return subprocess.run(args, cwd=ROOT, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True)
    parser.add_argument("--stage", required=True, type=Path)
    args = parser.parse_args()
    metadata = json.loads((ROOT / "plugin.json").read_text(encoding="utf-8"))
    target = args.target
    if target not in metadata["entrypoints"]:
        parser.error(f"Unsupported native target: {target}")
    entrypoint = metadata["entrypoints"][target]
    stage = args.stage.resolve()
    stage.mkdir(parents=True, exist_ok=True)
    is_windows = target.endswith("windows-msvc")
    is_linux = target.endswith("linux-gnu")
    packages = ["-p", "dk2b"]
    if is_windows or is_linux:
        packages += ["-p", "dk2b-vulkan-layer"]
    # Match the existing Windows package build; allow host-provided flags.
    env = os.environ.copy()
    if is_windows and "+crt-static" not in env.get("RUSTFLAGS", ""):
        env["RUSTFLAGS"] = (env.get("RUSTFLAGS", "") + " -C target-feature=+crt-static").strip()
    subprocess.run(
        ["cargo", "build", "--release", "--locked", "--target", target, *packages],
        cwd=ROOT, env=env, check=True,
    )
    # Exercise the packaged binary's real process protocol before publication.
    # This intentionally tests only the native compatibility entrypoint, not the
    # lengthy desktop/replay suite, with the exact release/target flags.
    subprocess.run(
        ["cargo", "test", "--release", "--locked", "--target", target,
         "-p", "dk2b", "--test", "plugin_ui"],
        cwd=ROOT, env=env, check=True,
    )
    cargo = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
        cwd=ROOT, env=env,
    ))
    artifacts = Path(cargo["target_directory"]) / target / "release"
    shutil.copy2(ROOT.parent / "Buddy" / "app" / "assets" / "dota2-fallback.png", stage / "buddy-icon.png")
    shutil.copy2(ROOT / "buddy-share.json", stage / "buddy-share.json")
    shutil.copy2(ROOT / "buddy-notifications.json", stage / "buddy-notifications.json")
    exe = stage / entrypoint
    exe.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(artifacts / ("dk2b.exe" if is_windows else "dk2b"), exe)
    if not is_windows:
        exe.chmod(0o755)
    if is_windows:
        shutil.copy2(artifacts / "dk2b_vulkan_layer.dll", exe.parent)
        shutil.copy2(ROOT / "buddy-overlay-v1.json", stage / "buddy-overlay-v1.json")
        # Separate marker ensures Windows hosts never enable old UI-only packages.
        (stage / "buddy-background-v1").write_text("dota-vulkan-windows-v1\n", encoding="utf-8")
    elif is_linux:
        shutil.copy2(artifacts / "libdk2b_vulkan_layer.so", exe.parent)
        # Host may preserve this child across game UI switches.
        (stage / "buddy-background-v1").write_text("dota-vulkan\n", encoding="utf-8")
        # Arch ships a newer libxdo SONAME than Ubuntu builders. Neither
        # game interaction nor our tray menu uses libxdo, so reject a
        # reintroduced native dependency before publishing the immutable ZIP.
        for binary in (exe, exe.parent / "libdk2b_vulkan_layer.so"):
            dynamic = subprocess.check_output(["readelf", "-d", str(binary)], text=True)
            if "[libxdo.so" in dynamic:
                raise RuntimeError(f"Unexpected libxdo dependency in {binary.name}")
    # The font assets are embedded in the executable; retain license notices.
    licenses = stage / "licenses"
    licenses.mkdir(exist_ok=True)
    for directory, filename, output in (
        ("cormorant-sc", "OFL.txt", "CormorantSC-OFL.txt"),
        ("noto-sans-jp", "OFL.txt", "NotoSansJP-OFL.txt"),
        ("phosphor", "LICENSE", "Phosphor-LICENSE.txt"),
    ):
        shutil.copy2(ROOT / "rust/app/assets" / directory / filename, licenses / output)
    print(f"Built Dota 2 plugin for {target}: {exe}")


if __name__ == "__main__":
    main()
