#!/usr/bin/env python3
"""Turns Microsoft's Fluent UI System Icons (24px Regular) into the icons Z95 uses.

1. Download https://github.com/microsoft/fluentui-system-icons (MIT licence) and copy its
   contents into assets/fluent/. Any folder layout works; the script searches recursively.
2. From the project root, run:  python3 tools/prepare_icons.py

For each Z95 icon the script finds ic_fluent_<name>_24_regular.svg, recolours it white (the
app tints icons at run time, which needs white), removes metadata, and writes
assets/icons/<name>.svg. It also copies the MIT licence next to the icons, as the licence requires.
"""
import glob
import os
import re
import shutil
import sys

# Z95 file name -> Fluent icon name (the 24px Regular variant is used).
ICONS = {
    "folder": "folder",
    "folder_add": "folder_add",
    "arrow_clockwise": "arrow_clockwise",
    "arrow_sync": "arrow_sync",
    "checkmark": "checkmark",
    "checkmark_circle": "checkmark_circle",
    "warning": "warning",
    "error_circle": "error_circle",
    "info": "info",
    "arrow_circle_up": "arrow_circle_up",
    "delete": "delete",
    "dismiss": "dismiss",
    "settings": "settings",
    "open": "open",
    "subtract": "subtract",
    "maximize": "maximize",
    "square_multiple": "square_multiple",
}


def recolour(svg):
    svg = re.sub(r"<metadata>.*?</metadata>", "", svg, flags=re.S)
    svg = re.sub(r'\s+xmlns:c2pa="[^"]*"', "", svg)
    svg = re.sub(r'(fill|stroke)="(#[0-9A-Fa-f]{3,8}|currentColor)"', r'\1="#FFFFFF"', svg)
    return svg.strip() + "\n"


def main():
    os.makedirs("assets/icons", exist_ok=True)
    missing = []
    for out_name, fluent_name in ICONS.items():
        matches = glob.glob(f"assets/fluent/**/ic_fluent_{fluent_name}_24_regular.svg", recursive=True)
        if not matches:
            missing.append(fluent_name)
            continue
        with open(matches[0], encoding="utf-8") as f:
            svg = f.read()
        with open(f"assets/icons/{out_name}.svg", "w", encoding="utf-8") as f:
            f.write(recolour(svg))
        print(f"{out_name}.svg  <-  {os.path.basename(matches[0])}")

    licences = glob.glob("assets/fluent/**/LICENSE*", recursive=True)
    if licences:
        shutil.copy(licences[0], "assets/icons/LICENSE-fluentui-system-icons.txt")
    else:
        print("warning: no LICENSE file found in assets/fluent (the MIT licence must be kept)")

    if missing:
        print("missing from assets/fluent:", ", ".join(missing))
        sys.exit(1)
    print("done")


if __name__ == "__main__":
    main()
