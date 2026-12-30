"""Render only installer metadata. Never rewrite the checkout or protocol strings."""
import os
from pathlib import Path
import re

root = Path(__file__).resolve().parents[1]
slug = os.environ.get("BRAND", "audioahoy")
if not re.fullmatch("[a-z][a-z0-9]*", slug):
    raise SystemExit("Invalid BRAND")
properties = (root / "brands" / slug / "brand.properties").read_text().splitlines()
brand = dict(line.split("=", 1) for line in properties if "=" in line)
out = root / "target" / slug
out.mkdir(exist_ok=True, parents=True)
for path in ["windows/app.iss", "macos/Info.plist", "linux/app.desktop", "linux/install.sh", "linux/nfpm.yaml"]:
    template = root / "packaging" / path
    data = template.read_text(encoding="utf-8").replace("@slug@", slug)
    for key in ["name", "id"]:
        data = data.replace(f"@{key}@", brand[key])
    destination = out / template.name.replace("app.desktop", slug + ".desktop")
    destination.write_bytes(data.encode("utf-8"))
    if path.endswith(".sh"):
        destination.chmod(0o755)
