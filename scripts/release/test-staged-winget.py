"""Install and remove this CI build on a disposable native Windows runner."""
from functools import partial
import hashlib
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading

import winget


def main():
    version = sys.argv[1]
    current = re.search(r'^version = "([^"]+)"', Path("Cargo.toml").read_text(), re.M)[1]
    if version != current:
        raise SystemExit("Staged version must match this checkout")
    assets = Path("target/staged-zips")
    archives = sorted(assets.glob("*.zip"))
    if len(archives) != 2:
        raise SystemExit("Expected both native Windows ZIPs")
    sums = "".join(hashlib.sha256(p.read_bytes()).hexdigest() + "  " + p.name + "\n"
                   for p in archives)
    (assets / "SHA256SUMS").write_text(sums)
    installers, files = winget.inspect_archives(version, assets)
    # Never upload these temporary manifests or use them for catalog submission.
    handler = partial(SimpleHTTPRequestHandler, directory=str(assets.resolve()))
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, tempfile.TemporaryDirectory() as tmp:
        for entry, archive in zip(installers, files):
            entry["InstallerUrl"] = f"http://127.0.0.1:{server.server_port}/{archive.name}"
        directory = winget.write_manifests(Path(tmp), version, winget.manifests(version, installers))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            subprocess.run(["pwsh", "-NoProfile", "-File", "scripts/release/test-winget.ps1",
                            "-ManifestDirectory", str(directory), "-Install"], check=True)
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
