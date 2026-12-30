"""Print the license texts of everything that is linked into the app, for the given targets."""

import json
import pathlib
import subprocess
import sys

filters = [a for t in sys.argv[1:] for a in ("--filter-platform", t)]
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version=1", "--locked", *filters]))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# Follow normal dependencies only: build and test tools are not part of the app.
todo = [i for i in meta["workspace_members"] if packages[i]["name"] in ("baudbench", "bbench-ingest", "bbench-probe-sigrok", "bbench-probe-digilent")]
used = set()
while todo:
    i = todo.pop()
    if i not in used:
        used.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]

texts, bare = {}, []
for p in sorted((packages[i] for i in used if packages[i]["source"]), key=lambda p: p["name"]):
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
if bare:
    print("Published without a license file, under the license named here:\n  " + "\n  ".join(bare) + "\n")
for text, users in texts.items():
    print("=" * 80 + "\n" + "\n".join(users) + "\n" + "-" * 80 + "\n" + text + "\n")
