# Two brands, one codebase

| Distribution | App ID | Website | Artwork |
| --- | --- | --- | --- |
| AudioAhoy · English | `app.audioahoy` | [AudioAhoy](https://mleczakm.github.io/aplikacje/audioahoy/) | [Kit](../brands/audioahoy/) · [Social preview](../brands/audioahoy/github.jpg) |
| GrajTam · Polish | `pl.grajtam` | [GrajTam](https://mleczakm.github.io/aplikacje/grajtam/) | [Kit](../brands/grajtam/) · [Social preview](../brands/grajtam/github.jpg) |

Each kit contains the symbol, outlined Manrope wordmarks for dark and light backgrounds, desktop icons and Android vectors. Use the 1280 × 640 JPEG for the GitHub social preview. The landing pages supply their own 1200 × 630 and square share images.

## Maintaining the variants

- Keep one directory per brand in `brands/`. Its lowercase directory name is the CLI command and website slug. Use simple ASCII `key=value` lines in `brand.properties`. Keep the application ID and slug stable across updates.
- Desktop reads the selected brand at compile time. The installer renderer writes to `target/<slug>/`. Android discovers the same brand directories as Gradle flavors and compiles one common JNI library. The Kotlin namespace, internal Rust target names and protocol identifiers are deliberately stable.
- UI strings use English and Polish pairs. Third-party errors, device names, some technical diagnostics and command-line help remain in English. Edit both translations when adding a control.
- The two editions work across separate devices. If two apps run on the same host only one can claim the default port. Use the second app’s displayed address including its port for manual connections.
- For a new edition, add its assets and metadata, add the slug to the check and release matrices and publish its player at `/aplikacje/<slug>/app/` before shipping. Keep the browser handshake identifier identical across editions.

## Smoke test

Run `python3 packaging/check_brands.py` from the repository root. Start the AudioAhoy host on one computer and GrajTam on another, enable sharing, test discovery and audio, then reverse roles. Scan each host’s QR code and check that its own web player opens. Test the microphone separately.
