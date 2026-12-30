"""Check packaging inputs without building native code or signing anything."""
from pathlib import Path
import json
import re
import os
import plistlib
import subprocess
import sys
import xml.etree.ElementTree as ET

root = Path(__file__).resolve().parents[1]
seen = set()
for brand in ("audioahoy", "grajtam"):
    kit = root / "brands" / brand
    config = dict(line.split("=", 1) for line in (kit / "brand.properties").read_text().splitlines() if "=" in line)
    assert config["name"].lower() == brand
    assert config["id"] not in seen
    seen.add(config["id"])
    for key in ("background", "card", "field", "accent", "tile", "muted"):
        assert len(bytes.fromhex(config[key])) == 3
    for icon in ("icon.png", "icon.ico", "icon-1024.png"):
        assert (kit / icon).stat().st_size > 100
    for icon in ("ic_foreground", "ic_notification"):
        ET.parse(kit / "res" / "drawable" / (icon + ".xml"))
    subprocess.run([sys.executable, root / "packaging/render.py"], env=dict(os.environ, BRAND=brand), check=True)
    dist = root / "target" / brand
    bundle = plistlib.loads((dist / "Info.plist").read_bytes())
    assert bundle["CFBundleIdentifier"] == config["id"] and bundle["CFBundleExecutable"] == brand
    setup = (dist / "app.iss").read_text(encoding="utf-8-sig")
    assert f'AppId={config["id"]}\n' in setup and f'{brand}.exe' in setup
    assert f'Exec={brand}\n' in (dist / f"{brand}.desktop").read_text()
    assert f'/usr/bin/{brand},' in (dist / "nfpm.yaml").read_text()
    print("OK", brand)

# The Android and desktop builds use exactly the same resource file.
languages = json.loads((root / "i18n/catalog.json").read_text(encoding="utf-8"))
codes = {lang["code"] for lang in languages}
assert languages[0]["code"] == "en" and len(codes) == len(languages)
required = set(languages[0]["strings"])
for tree in ("desktop/src", "android/app/src/main/kotlin"):
    for file in (root / tree).rglob("*"):
        if file.suffix in (".rs", ".kt"):
            keys = set(re.findall(r'\btr\("([^"]+)"\)', file.read_text(encoding="utf-8")))
            assert keys <= required, (file, keys - required)
for lang in languages:
    assert set(lang["strings"]) == required, lang["code"]
    assert lang["name"] and all(s.strip() for s in lang["strings"].values())
for kit in (root / "brands").glob("*/brand.properties"):
    assert re.search(r"^locale=(.+)$", kit.read_text(), re.M)[1] in codes
print("OK", len(languages), "languages,", len(required), "messages each")
