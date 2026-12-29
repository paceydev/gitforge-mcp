"""Generate the six-target notice bundle from locked registry sources."""
import argparse
from collections import defaultdict
import hashlib
import html
import json
import re
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
FILE = ROOT / 'THIRD-PARTY-NOTICES.txt'
DIGEST = Path(__file__).with_name('notices.sha256')
TARGETS = [arch + '-' + system
           for system in ('apple-darwin', 'unknown-linux-gnu', 'pc-windows-msvc')
           for arch in ('aarch64', 'x86_64')]


def cargo(*args):
    return subprocess.check_output(['cargo', '+1.100.1', *args, '--locked'],
                                   cwd=ROOT, encoding='utf-8')


def generate():
    metadata = json.loads(cargo('metadata', '--format-version', '1'))
    packages = {p['name'] + ' v' + p['version']: p for p in metadata['packages']}
    graph = defaultdict(list)
    for target in TARGETS:
        rows = cargo('tree', '--color', 'never', '--target', target, '--edges', 'normal,no-proc-macro',
                     '--prefix', 'none', '--format', '{p}|{f}').splitlines()
        for row in sorted(set(line.removesuffix(' (*)') for line in rows[1:])):
            name, features = row.split('|')
            graph[name].append(target + ' ' + features)

    index = ['Third-party notices for the locked release builds',
             'All six targets combined. Numbers refer to texts below.',
             'Unmodified MPL-2.0 source for option-ext is available at',
             'https://static.crates.io/crates/option-ext/option-ext-0.2.0.crate']
    texts = {}
    for name, targets in sorted(graph.items()):
        pkg = packages[name]
        directory = Path(pkg['manifest_path']).parent
        if not pkg['source'].startswith('registry+') or not pkg['license']:
            raise ValueError('Review source and terms for ' + name)
        index.extend(['', name + ' | ' + pkg['license'], *targets])
        files = sorted((p for p in directory.rglob('*') if p.is_file() and
                        # granit-parser names the files in .licenses by author.
                        (p.parent.name in ('.licenses', 'licenses', 'LICENSES') or
                         p.name.lower().startswith(('license', 'licence', 'copying',
                                                    'copyright', 'notice', 'unlicense')))),
                       key=lambda p: p.relative_to(directory).as_posix())
        if not files:
            raise ValueError('No licence for ' + name)
        for path in files:
            body = path.read_text(encoding='utf-8').strip()
            if not body:
                raise ValueError('Empty licence for ' + name)
            number = texts.setdefault(body, len(texts) + 1)
            index.append(f'[{number}] ' + path.relative_to(directory).as_posix())
    for body, number in texts.items():
        index.extend(['', f'===== [{number}] =====', '', body])
    # The standard library and its bundled dependencies aren't in Cargo.lock.
    sysroot = subprocess.check_output(
        ['rustc', '+1.100.1', '--print', 'sysroot'], encoding='utf-8').strip()
    docs = Path(sysroot) / 'share/doc/rust'
    library = (docs / 'COPYRIGHT-library.html').read_text(encoding='utf-8')
    plain = html.unescape(re.sub(r'<[^>]+>', '', library))
    index.extend(['', 'Rust 1.100.1 standard library', plain])
    for term in ('MIT', 'Apache-2.0', 'LLVM-exception', 'BSD-2-Clause', 'Unicode-3.0'):
        index.append((docs / 'licenses' / (term + '.txt')).read_text(encoding='utf-8'))
    return ('\n'.join(index) + '\n').encode()


def check(data):
    if hashlib.sha256(data).hexdigest() != DIGEST.read_text().strip():
        raise ValueError('Unreviewed notices. Regenerate with --candidate and review the diff.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--candidate', type=Path, help='write unapproved output for review')
    args = parser.parse_args()
    data = generate()
    if args.candidate:
        args.candidate.write_bytes(data)
        print(hashlib.sha256(data).hexdigest())
    else:
        check(data)
        FILE.write_bytes(data)
