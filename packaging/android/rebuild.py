"""Replace only the original v0.1.0 debug APKs and their checksums."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

TAG = "v0.1.0"
REPO = "mleczakm/audioahoy"
SOURCE = "9b19c294131a638d0c3bb5572d0a383868fc6d7f"
APKS = ["AudioAhoy-android.apk", "GrajTam-android.apk"]
SUMS = "SHA256SUMS.txt"
WARNING = """**Android:** These APKs use a temporary debug signing key. A future update may require uninstalling the app and pairing again.

**Android:** Te pliki APK mają tymczasowy podpis testowy. Aktualizacja może wymagać odinstalowania aplikacji i ponownego sparowania urządzeń."""
NOTE = """**Android:** Both APKs now use the permanent release certificate. If you installed the first test-signed APK, uninstall it before installing this build. This will remove local app data.

**Android:** Oba APK mają teraz stały podpis. Jeśli używasz pierwszej wersji z podpisem testowym, odinstaluj ją przed instalacją tej wersji. Odinstalowanie usunie lokalne dane aplikacji."""


def api(path):
    return json.loads(subprocess.check_output(["gh", "api", "repos/" + REPO + "/" + path]))


def digest(path):
    return "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()


def release():
    data = api("releases/tags/" + TAG)
    if data["draft"] or data.get("immutable") or data["tag_name"] != TAG:
        sys.exit("Expected the mutable v0.1.0 release.")
    if api("git/ref/tags/" + TAG)["object"]["sha"] != SOURCE:
        sys.exit("Refusing to replace files for a different source commit.")
    files = {a["name"]: a["digest"] for a in data["assets"] if a["state"] == "uploaded"}
    if not set([SUMS] + APKS) <= files.keys() or len(files) != 25:
        sys.exit("Incomplete release. No automatic changes.")
    return data["body"].replace("\r\n", "\n"), files


def main():
    body, files = release()
    if WARNING not in body or NOTE in body:
        sys.exit("This release is no longer marked as test-signed.")
    updated = body.replace(WARNING, NOTE)
    command = ["gh", "release"]
    args = [TAG, "--repo", REPO]
    with tempfile.TemporaryDirectory() as tmp:
        backup = Path(tmp)
        names = APKS + [SUMS]
        subprocess.run(command + ["download", *args, "--dir", tmp] +
                       [arg for name in names for arg in ("--pattern", name)], check=True)
        for name in names:
            if digest(backup / name) != files[name]:
                sys.exit("Backup checksum mismatch for " + name)
        expected = files.copy()
        for name in APKS:
            expected[name] = digest(Path("dist") / name)
        checksum = Path("dist") / SUMS
        checksum.write_text("".join(f"{expected[n][7:]}  {n}\n" for n in sorted(files) if n != SUMS))
        expected[SUMS] = digest(checksum)
        if release() != (body, files):
            sys.exit("Release changed during verification.")
        upload = command + ["upload", *args, "--clobber"]
        try:
            subprocess.run(upload + ["dist/" + name for name in names], check=True)
            if release() != (body, expected):
                raise RuntimeError("Uploaded assets do not match.")
            subprocess.run(command + ["edit", *args, "--notes-file", "-"], input=updated, text=True, check=True)
        except (Exception, SystemExit):
            subprocess.run(upload + [str(backup / name) for name in names], check=True)
            raise
        print("Verified both APKs, SHA256SUMS and all 22 unchanged desktop files.")


if __name__ == "__main__":
    main()
