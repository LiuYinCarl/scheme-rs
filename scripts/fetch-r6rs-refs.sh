#!/usr/bin/env bash
# Fetch the R6RS specification documents into references/r6rs/.
#
# The directory is gitignored: these are large third-party PDFs/HTML, not
# project source. The sha256 sums below are pinned so a corrupted or
# substituted download is caught instead of silently becoming the reference
# we implement against.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dest="$root/references/r6rs"
base="https://r6rs.org/final"
html_base="https://r6rs.org/final/html"

mkdir -p "$dest"

if command -v sha256sum >/dev/null 2>&1; then
  sha256() { sha256sum "$1" | awk '{print $1}'; }
elif command -v shasum >/dev/null 2>&1; then
  sha256() { shasum -a 256 "$1" | awk '{print $1}'; }
else
  echo "fetch-r6rs-refs: need sha256sum or shasum (Perl Digest::SHA)" >&2
  exit 1
fi

fetch() {
  local url="$1" out="$2" want="$3"
  printf 'fetch %-24s' "$(basename "$out")"
  curl -fsSL "$url" -o "$out"
  local got
  got="$(sha256 "$out")"
  if [ "$got" != "$want" ]; then
    printf ' SHA256 MISMATCH\n  want %s\n  got  %s\n' "$want" "$got" >&2
    exit 1
  fi
  printf ' ok (%s bytes)\n' "$(wc -c <"$out" | tr -d ' ')"
}

# Pinned 2026-10-05.
fetch "$base/r6rs.pdf"          "$dest/r6rs.pdf"          b9886df0d0b7cafe5b125835d29320a989576ea6d3f2044b93ce36c1d2ba7116
fetch "$base/r6rs-lib.pdf"      "$dest/r6rs-lib.pdf"      fd742580927e41d95e4120bfdf3d44648c23baf72d75aab70d8e607ac6bf32ea
fetch "$base/r6rs-app.pdf"      "$dest/r6rs-app.pdf"      c32342ff4eb21e9a50de925b45f84bd8e680f7b2700527785826af0f74c1e08f
fetch "$base/r6rs-rationale.pdf" "$dest/r6rs-rationale.pdf" b6b699b631725d48c859d3bc61bf4a865d9cba1d81ee709d44ec79afb15e36e4
fetch "$base/r6rs.tar.gz"       "$dest/r6rs.tar.gz"       0d5d02cf6065f2edfc0d4be341729fc3ec25532a7fc5ec1ef4ee416b6d179b39

# The tarball carries the split HTML and the LaTeX sources; unpack them so
# `rg` can search the normative text without a PDF reader.
if [ ! -d "$dest/src" ]; then
  mkdir -p "$dest/src"
  tar xzf "$dest/r6rs.tar.gz" -C "$dest/src" --strip-components=1
fi

# Convenience: the four top-level HTML framesets link the per-section pages.
for doc in r6rs r6rs-lib r6rs-app r6rs-rationale; do
  if [ ! -f "$dest/html/$doc/$doc.html" ] && [ -d "$dest/src/html/$doc-html" ]; then
    mkdir -p "$dest/html/$doc"
    cp "$dest/src/html/$doc-html/"*.html "$dest/html/$doc/"
  fi
done

echo "R6RS reference material in $dest"
