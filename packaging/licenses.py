"""Print the license texts of everything in the app, for the given targets, and in the probe firmware it carries."""

import json
import pathlib
import subprocess
import sys



def linked(folder, roots, targets, *options):
    """The packages from elsewhere that end up in these programs."""
    filters = [a for t in targets for a in ("--filter-platform", t)]
    meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version=1", "--locked", *filters, *options], cwd=folder))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    # Follow normal dependencies only: build and test tools are not part of the result.
    todo = [i for i in meta["workspace_members"] if packages[i]["name"] in roots]
    assert len(todo) == len(roots), f"{folder} has not all of {roots}"
    used = set()
    while todo:
        i = todo.pop()
        if i not in used:
            used.add(i)
            todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    return {i: packages[i] for i in used if packages[i]["source"]}


used = {
    **linked(".", ["baudbench", "bbench-ingest", "bbench-probe-sigrok", "bbench-probe-digilent"], sys.argv[1:]),
    **linked("fw/targets/rp2040", ["bbench-fw-rp2040"], ["thumbv6m-none-eabi"]),
    **linked("fw/targets/rp2040", ["bbench-fw-rp2040"], ["thumbv8m.main-none-eabihf"], "--no-default-features", "--features=rp2350"),
    **linked("fw/targets/esp32s3", ["bbench-fw-esp32s3"], ["xtensa-esp32s3-none-elf"]),
}

texts, bare = {}, []
for p in sorted(used.values(), key=lambda p: (p["name"], p["version"])):
    label = f"{p['name']} {p['version']} ({p['license'] or 'see text'})"
    folder = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(folder.iterdir()) if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT", "UNLICENSE"))]
    for f in files:
        texts.setdefault(f.read_text("utf-8", "replace").strip(), []).append(label)
    if not files:
        bare.append(f"{label} {p['repository'] or ''}")

for font in pathlib.Path("host/ui-timeline/assets/fonts").glob("OFL.txt"):
    texts[font.read_text().strip()] = ["IBM Plex Sans and IBM Plex Mono (OFL-1.1)"]

print("BaudBench contains the following software and fonts.\n")
print("The ESP32-S3 firmware also contains the boot loader of ESP-IDF, (c) Espressif Systems, under the Apache License 2.0.\n")
if bare:
    print("Published without a license file, under the license named here:\n  " + "\n  ".join(bare) + "\n")
for text, users in texts.items():
    print("=" * 80 + "\n" + "\n".join(users) + "\n" + "-" * 80 + "\n" + text + "\n")
