#!/bin/sh
# Exercise the tagged Linux installer against this runner's staged archive.
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export staged_release="$work/assets"
mkdir "$staged_release"
cp dist/*.tar.gz "$staged_release/"
(cd "$staged_release" && sha256sum ./*.tar.gz | sed 's|  ./|  |' > SHA256SUMS)
cat > "$work/curl" <<'CURL'
#!/bin/sh
set -eu
while [ "$1" != "-o" ]; do url=$1; shift; done
cp "$staged_release/${url##*/}" "$2"
CURL
chmod +x "$work/curl"
export GITFORGE_INSTALL_DIR="$work/bin"
PATH="$work:$PATH" sh install.sh
"$work/bin/gitforge-mcp" --licenses | cmp - THIRD-PARTY-NOTICES.txt
rm "$work/bin/gitforge-mcp"
rmdir "$work/bin"
