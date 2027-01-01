"""WinGet packaging integrity and architecture regression tests."""
import hashlib
import io
import subprocess
from unittest import mock
from pathlib import Path
import struct
import tempfile
import unittest
import zipfile

import winget


def release(root, version="0.2.1", wrong_machine=False, notices=None):
    sums = []
    for _, target, machine in winget.TARGETS:
        stem = f"gitforge-mcp-{version}-{target}-pc-windows-msvc"
        path = root / (stem + ".zip")
        exe = bytearray(128)
        exe[:2] = b"MZ"
        struct.pack_into("<I", exe, 0x3C, 64)
        exe[64:68] = b"PE\0\0"
        struct.pack_into("<H", exe, 68, 0x8664 if wrong_machine else machine)
        with zipfile.ZipFile(path, "w") as archive:
            archive.writestr(stem + "/gitforge-mcp.exe", exe)
            if notices is not None:
                archive.writestr(stem + "/THIRD-PARTY-NOTICES.txt", notices)
            for name in ("LICENSE-MIT", "LICENSE-APACHE", "README.md"):
                archive.writestr(stem + "/" + name, "example fixture")
        sums.append(hashlib.sha256(path.read_bytes()).hexdigest() + "  " + path.name)
    (root / "SHA256SUMS").write_text("\n".join(sums) + "\n")


class Packaging(unittest.TestCase):
    def test_notice_required_for_new_archives(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            release(root, "0.2.5")
            with self.assertRaisesRegex(ValueError, "layout"):
                winget.inspect_archives("0.2.5", root)
            release(root, "0.2.5", notices=b"stale")
            with self.assertRaisesRegex(ValueError, "Unreviewed"):
                winget.inspect_archives("0.2.5", root)
            with mock.patch.object(winget.notices, "DIGEST") as digest:
                digest.read_text.return_value = hashlib.sha256(b"stale").hexdigest()
                installers, _ = winget.inspect_archives("0.2.5", root)
                self.assertEqual(len(installers), 2)

    def test_both_architectures_and_layout_are_encoded(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            release(root)
            installers, archives = winget.inspect_archives("0.2.1", root)
            self.assertEqual([i["Architecture"] for i in installers], ["x64", "arm64"])
            self.assertEqual(len(archives), 2)
            for item in installers:
                self.assertIn("/v0.2.1/", item["InstallerUrl"])
                self.assertTrue(item["NestedInstallerFiles"][0]["RelativeFilePath"].endswith("\\gitforge-mcp.exe"))
            documents = winget.manifests("0.2.1", installers)
            locale = documents[winget.IDENTIFIER + ".locale.en-US.yaml"]
            self.assertEqual(locale["PrivacyUrl"], locale["PackageUrl"] + "/blob/main/PRIVACY.md")
            self.assertTrue((Path(winget.__file__).resolve().parents[2] / "PRIVACY.md").is_file())
            out = winget.write_manifests(root / "out", "0.2.1", documents)
            self.assertNotIn("Scope:", (out / (winget.IDENTIFIER + ".installer.yaml")).read_text())
            for path in out.glob("*.yaml"):
                self.assertIn(".1.28.0.schema.json", path.read_text())
                self.assertIn('ManifestVersion: "1.28.0"', path.read_text())
            before = {p.name: p.read_bytes() for p in out.iterdir()}
            winget.write_manifests(root / "out", "0.2.1", documents)
            self.assertEqual(before, {p.name: p.read_bytes() for p in out.iterdir()})

    def test_mismatch_missing_archive_and_wrong_machine_fail(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            release(root, wrong_machine=True)
            with self.assertRaisesRegex(ValueError, "Wrong PE architecture"):
                winget.inspect_archives("0.2.1", root)
            release(root)
            archive = root / "gitforge-mcp-0.2.1-x86_64-pc-windows-msvc.zip"
            archive.write_bytes(archive.read_bytes() + b"changed")
            with self.assertRaisesRegex(ValueError, "checksum"):
                winget.inspect_archives("0.2.1", root)
            archive.unlink()
            with self.assertRaises(FileNotFoundError):
                winget.inspect_archives("0.2.1", root)
            self.assertFalse((root / "out").exists())

    def test_missing_021_assets_are_not_replaced_by_020(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            release(root, version="0.2.0")
            with self.assertRaises(FileNotFoundError):
                winget.inspect_archives("0.2.1", root)

    def test_checksum_duplicates_and_bad_versions_are_rejected(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            release(root)
            sums = root / "SHA256SUMS"
            sums.write_text(sums.read_text() * 2)
            with self.assertRaisesRegex(ValueError, "duplicate"):
                winget.inspect_archives("0.2.1", root)
            with self.assertRaisesRegex(ValueError, "version"):
                winget.inspect_archives("../0.2.1", root)

    def test_provenance_failure_prevents_output(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            release(root)
            output = root / "out"
            failure = subprocess.CalledProcessError(1, ["gh", "attestation", "verify"])
            with mock.patch("sys.argv", ["winget.py", "0.2.1", str(root), "--output", str(output)]), \
                    mock.patch.object(winget, "verify_provenance", side_effect=failure), \
                    mock.patch("sys.stderr", io.StringIO()), self.assertRaises(SystemExit) as error:
                winget.main()
            self.assertEqual(error.exception.code, 1)
            self.assertFalse(output.exists())

    def test_layout_and_existing_manifest_changes_are_rejected(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            release(root)
            installers, _ = winget.inspect_archives("0.2.1", root)
            docs = winget.manifests("0.2.1", installers)
            out = winget.write_manifests(root / "out", "0.2.1", docs)
            altered = out / (winget.IDENTIFIER + ".yaml")
            altered.write_text("# local changes\n")
            with self.assertRaisesRegex(ValueError, "overwrite"):
                winget.write_manifests(root / "out", "0.2.1", docs)
            self.assertEqual(altered.read_text(), "# local changes\n")
            archive = root / "gitforge-mcp-0.2.1-x86_64-pc-windows-msvc.zip"
            with zipfile.ZipFile(archive, "a") as package:
                package.writestr("unexpected.exe", "example")
            sums = root / "SHA256SUMS"
            lines = [line for line in sums.read_text().splitlines() if not line.endswith(archive.name)]
            lines.append(hashlib.sha256(archive.read_bytes()).hexdigest() + "  " + archive.name)
            sums.write_text("\n".join(lines) + "\n")
            with self.assertRaisesRegex(ValueError, "layout"):
                winget.inspect_archives("0.2.1", root)


if __name__ == "__main__":
    unittest.main()
