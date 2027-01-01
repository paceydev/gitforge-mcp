#!/usr/bin/env python3
"""Generate WinGet manifests from verified native GitHub release archives."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import zipfile

import notices

IDENTIFIER = "paceydev.gitforge-mcp"
REPOSITORY = "paceydev/gitforge-mcp"
SCHEMA_VERSION = "1.28.0"
TARGETS = (("x64", "x86_64", 0x8664), ("arm64", "aarch64", 0xAA64))


def checksum_manifest(path):
    result = {}
    for line in path.read_text().splitlines():
        match = re.fullmatch(r"([a-fA-F0-9]{64})  ([A-Za-z0-9_.-]+)", line)
        if not match or match[2] in result:
            raise ValueError("Invalid or duplicate SHA256SUMS entry")
        result[match[2]] = match[1].lower()
    return result


def executable_machine(data):
    if len(data) < 64 or data[:2] != b"MZ":
        raise ValueError("Nested executable has no DOS header")
    offset = struct.unpack_from("<I", data, 0x3C)[0]
    if offset + 6 > len(data) or data[offset:offset + 4] != b"PE\0\0":
        raise ValueError("Nested executable has no PE header")
    return struct.unpack_from("<H", data, offset + 4)[0]


def inspect_archives(version, release_dir):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("Expected a stable MAJOR.MINOR.PATCH release version")
    sums = checksum_manifest(release_dir / "SHA256SUMS")
    installers = []
    archives = []
    for architecture, target, machine in TARGETS:
        stem = f"gitforge-mcp-{version}-{target}-pc-windows-msvc"
        archive = release_dir / (stem + ".zip")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        if sums.get(archive.name) != digest:
            raise ValueError(f"Missing or mismatched checksum: {archive.name}")
        nested = stem + "/gitforge-mcp.exe"
        expected = {nested, *(stem + "/" + name for name in ("LICENSE-MIT", "LICENSE-APACHE", "README.md"))}
        notice = stem + "/" + notices.FILE.name
        if tuple(map(int, version.split("."))) >= (0, 2, 5):
            expected.add(notice)
        with zipfile.ZipFile(archive) as package:
            names = package.namelist()
            if len(names) != len(expected) or set(names) != expected:
                raise ValueError(f"Unexpected archive layout: {archive.name}")
            if notice in expected:
                notices.check(package.read(notice))
            if package.getinfo(nested).file_size > 256 * 1024 * 1024:
                raise ValueError("Unexpected executable size")
            if executable_machine(package.read(nested)) != machine:
                raise ValueError(f"Wrong PE architecture: {archive.name}")
        installers.append({
            "Architecture": architecture,
            "InstallerUrl": f"https://github.com/{REPOSITORY}/releases/download/v{version}/{archive.name}",
            "InstallerSha256": digest.upper(),
            "NestedInstallerFiles": [{"RelativeFilePath": nested.replace("/", "\\"), "PortableCommandAlias": "gitforge-mcp.exe"}],
        })
        archives.append(archive)
    return installers, archives


def verify_provenance(archives, version):
    for archive in archives:
        subprocess.run([
            "gh", "attestation", "verify", str(archive), "--repo", REPOSITORY,
            "--signer-workflow", f"{REPOSITORY}/.github/workflows/release.yml",
            "--source-ref", f"refs/tags/v{version}",
        ], check=True, capture_output=True)


def yaml_lines(value, indent=0):
    """Write the JSON subset of YAML using only the standard library."""
    prefix = " " * indent
    lines = []
    if isinstance(value, dict):
        for key, item in value.items():
            if isinstance(item, (dict, list)):
                lines.append(prefix + key + ":")
                lines.extend(yaml_lines(item, indent + 2))
            else:
                lines.append(prefix + key + ": " + json.dumps(item, ensure_ascii=False))
    elif isinstance(value, list):
        for item in value:
            if isinstance(item, dict):
                child = yaml_lines(item, indent + 2)
                lines.append(prefix + "- " + child[0][indent + 2:])
                lines.extend(child[1:])
            else:
                lines.append(prefix + "- " + json.dumps(item, ensure_ascii=False))
    return lines


def manifests(version, installers):
    package_url = f"https://github.com/{REPOSITORY}"
    common = {"PackageIdentifier": IDENTIFIER, "PackageVersion": version}
    return {
        IDENTIFIER + ".yaml": dict(common, DefaultLocale="en-US", ManifestType="version", ManifestVersion=SCHEMA_VERSION),
        IDENTIFIER + ".installer.yaml": dict(
            common, InstallerType="zip", NestedInstallerType="portable",
            UpgradeBehavior="uninstallPrevious", Commands=["gitforge-mcp"],
            Dependencies={"PackageDependencies": [{"PackageIdentifier": "Git.Git"}]}, Installers=installers,
            ManifestType="installer", ManifestVersion=SCHEMA_VERSION,
        ),
        IDENTIFIER + ".locale.en-US.yaml": dict(
            common, PackageLocale="en-US", Publisher="paceydev",
            PublisherUrl="https://github.com/paceydev",
            PublisherSupportUrl=f"https://github.com/{REPOSITORY}/issues",
            PackageName="gitforge-mcp", PackageUrl=package_url,
            PrivacyUrl=f"{package_url}/blob/main/PRIVACY.md",
            License="MIT OR Apache-2.0",
            ShortDescription="Forge-aware MCP tools for CI, pull requests and repository settings",
            Moniker="gitforge-mcp", Tags=["mcp", "ci", "github", "gitea", "forgejo", "jenkins", "woodpecker"],
            ReleaseNotesUrl=f"https://github.com/{REPOSITORY}/releases/tag/v{version}",
            ManifestType="defaultLocale", ManifestVersion=SCHEMA_VERSION,
        ),
    }


def write_manifests(output, version, documents):
    directory = output / "p" / "paceydev" / "gitforge-mcp" / version
    rendered = {}
    for name, doc in documents.items():
        kind = doc["ManifestType"]
        header = f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.{kind}.{SCHEMA_VERSION}.schema.json\n\n"
        rendered[name] = header + "\n".join(yaml_lines(doc)) + "\n"
    for name, content in rendered.items():
        path = directory / name
        if path.exists() and path.read_text() != content:
            raise ValueError(f"Refusing to overwrite a different existing manifest: {path}")
    directory.mkdir(parents=True, exist_ok=True)
    for name, content in rendered.items():
        (directory / name).write_text(content)
    return directory


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    parser.add_argument("release_dir", type=Path, help="Downloaded release archives and SHA256SUMS")
    parser.add_argument("--output", type=Path, default=Path("target/winget/manifests"))
    args = parser.parse_args()
    try:
        installers, archives = inspect_archives(args.version, args.release_dir)
        verify_provenance(archives, args.version)
        directory = write_manifests(args.output, args.version, manifests(args.version, installers))
    except (OSError, ValueError, zipfile.BadZipFile, subprocess.CalledProcessError) as error:
        parser.exit(1, f"WinGet generation failed: {error}\nNo submission was attempted.\n")
    print(directory.resolve())


if __name__ == "__main__":
    main()
