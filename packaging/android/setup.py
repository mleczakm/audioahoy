"""One-time owner setup. Run inside your persistent local clone on macOS or Linux."""
import base64
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
PRIVATE = ROOT / ".android-signing"
REPO = "mleczakm/audioahoy"
ALIAS = "audioahoy"
STORE = "release.jks"
NAMES = ("ANDROID_KEYSTORE_PASSWORD", "ANDROID_KEY_PASSWORD", "ANDROID_KEY_ALIAS", "ANDROID_KEYSTORE_BASE64")


def command(*args, data=None):
    return subprocess.run(args, cwd=ROOT, input=data, stdout=subprocess.PIPE, check=True).stdout


def gh(*args, data=None):
    return command("gh", *args, "--repo", "github.com/" + REPO, data=data)


def certificate(folder):
    der = command("keytool", "-exportcert", "-keystore", folder / STORE, "-alias", ALIAS,
                  "-storepass:file", folder / "store.pass")
    return hashlib.sha256(der).hexdigest()


def generate(folder):
    for name in ("store.pass", "key.pass"):
        with (folder / name).open("x") as f:
            f.write(secrets.token_urlsafe(36) + "\n")
    command("keytool", "-genkeypair", "-storetype", "JKS", "-keystore", folder / STORE,
            "-storepass:file", folder / "store.pass", "-keypass:file", folder / "key.pass",
            "-alias", ALIAS, "-keyalg", "RSA", "-keysize", "4096", "-validity", "10000",
            "-dname", "CN=AudioAhoy and GrajTam, O=mleczakm")
    (folder / "certificate.sha256").write_text(certificate(folder) + "\n")


def main():
    os.umask(0o077)
    for tool in ("git", "gh", "keytool"):
        if not shutil.which(tool):
            sys.exit("Missing " + tool + ". Install Git, GitHub CLI and JDK 17+.")
    if Path(command("git", "rev-parse", "--show-toplevel").decode().strip()).resolve() != ROOT:
        sys.exit("Run this in the AudioAhoy clone.")
    if PRIVATE.is_symlink() or command("git", "ls-files", "--", ".android-signing"):
        sys.exit("Unsafe signing directory. Do not track or symlink signing material.")
    command("git", "check-ignore", "-q", ".android-signing/store.pass")
    os.environ.pop("GH_DEBUG", None)
    if command("gh", "api", "--hostname", "github.com", "repos/" + REPO, "--jq", ".id").strip() != b"1517393454":
        sys.exit("Unexpected repository.")
    existing = {s["name"] for s in json.loads(gh("secret", "list", "--json", "name"))}
    if not PRIVATE.exists():
        if existing.intersection(NAMES):
            sys.exit("Signing secrets already exist. Restore the original .android-signing backup.")
        PRIVATE.mkdir(mode=0o700)
        try:
            generate(PRIVATE)
        except Exception:
            # Nothing has been uploaded yet. Never overwrite an existing key.
            sys.exit("Key generation failed before upload. Inspect .android-signing locally.")
    PRIVATE.chmod(0o700)
    for file in (STORE, "key.pass", "store.pass", "certificate.sha256"):
        path = PRIVATE / file
        if path.is_symlink() or not path.is_file():
            sys.exit("Incomplete key backup. Restore .android-signing before continuing.")
        path.chmod(0o600)
    fingerprint = certificate(PRIVATE)
    if fingerprint != (PRIVATE / "certificate.sha256").read_text().strip():
        sys.exit("Signing certificate mismatch. No changes were made to GitHub.")
    print("Signing certificate SHA-256:", fingerprint)
    print("Keep a separate encrypted backup of", PRIVATE)
    values = [(PRIVATE / "store.pass").read_bytes().strip(), (PRIVATE / "key.pass").read_bytes().strip(),
              ALIAS.encode(), base64.b64encode((PRIVATE / STORE).read_bytes())]
    for name, value in zip(NAMES, values):
        marker = PRIVATE / (name + ".uploaded")
        if name in existing:
            if marker.is_symlink() or not marker.exists() or marker.read_text() != fingerprint:
                sys.exit("Existing signing secret belongs to an unknown setup: " + name)
            continue
        gh("secret", "set", name, data=value)
        marker.write_text(fingerprint)
        print("Configured", name)
    gh("workflow", "run", "release.yml", "--ref", "main", "-f", "android_certificate=" + fingerprint)
    print("Requested both Android builds for v0.1.0. Follow https://github.com/" + REPO + "/actions/workflows/release.yml")


if __name__ == "__main__":
    main()
