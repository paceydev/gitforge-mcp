#!/usr/bin/env python3
"""Package a native release build and run the extracted executable."""

import argparse
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import zipfile

import notices


def archive_metadata(info):
    info.uid = info.gid = 0
    info.uname = info.gname = ''
    return info


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('target', choices=notices.TARGETS)
    args = parser.parse_args()
    expected = notices.generate()
    notices.check(expected)
    if notices.FILE.read_bytes() != expected:
        raise SystemExit('Stale third-party notices')
    root = Path(__file__).resolve().parents[2]
    version = re.search(r'^version = "([^"]+)"', (root / 'Cargo.toml').read_text(), re.M).group(1)
    binary_name = 'gitforge-mcp.exe' if 'windows' in args.target else 'gitforge-mcp'
    binary = root / 'target' / args.target / 'release' / binary_name
    name = 'gitforge-mcp-' + version + '-' + args.target
    output = root / 'dist'
    output.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='gitforge package ') as temporary:
        package = Path(temporary) / name
        package.mkdir()
        for source in [binary, notices.FILE, root / 'LICENSE-MIT', root / 'LICENSE-APACHE', root / 'README.md']:
            shutil.copy2(source, package / source.name)
        if 'linux' in args.target:
            archive = output / (name + '.tar.gz')
            with tarfile.open(archive, 'w:gz') as bundle:
                bundle.add(package, arcname=name, filter=archive_metadata)
            extracted = Path(temporary) / 'extracted'
            with tarfile.open(archive) as bundle:
                bundle.extractall(extracted)
        else:
            archive = output / (name + '.zip')
            with zipfile.ZipFile(archive, 'w', zipfile.ZIP_DEFLATED) as bundle:
                for item in package.iterdir():
                    bundle.write(item, name + '/' + item.name)
            extracted = Path(temporary) / 'extracted'
            with zipfile.ZipFile(archive) as bundle:
                bundle.extractall(extracted)
        executable = extracted / name / binary_name
        if (executable.parent / notices.FILE.name).read_bytes() != expected:
            raise SystemExit('Archive notices differ from reviewed texts')
        executable.chmod(0o755)
        if subprocess.check_output([str(executable), '--licenses']) != expected:
            raise SystemExit('Embedded notices differ from reviewed texts')
        result = subprocess.check_output([str(executable), '--version'], text=True).strip()
        if result != 'gitforge-mcp ' + version:
            raise SystemExit('Packaged executable reported an unexpected version: ' + result)
        installed = Path(temporary) / binary_name
        shutil.copy2(executable, installed)
        shutil.rmtree(extracted)
        if subprocess.check_output([str(installed), '--licenses'], cwd=temporary) != expected:
            raise SystemExit('Standalone installation lost third-party notices')
        subprocess.run([str(installed), '--help'], check=True, stdout=subprocess.DEVNULL)
        installed.unlink()
    print(hashlib.sha256(archive.read_bytes()).hexdigest() + '  ' + archive.name)


if __name__ == '__main__':
    main()
