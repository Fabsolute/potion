#!/bin/sh
# Copy the grammar's queries into the Zed extension and point the extension at
# the grammar repo's latest commit. Run after committing in tree-sitter-potion.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
grammar="$here/../tree-sitter-potion"
rev=$(git -C "$grammar" rev-parse HEAD)
if [ -n "$(git -C "$grammar" status --porcelain -- grammar.js src queries)" ]; then
  echo "warning: tree-sitter-potion has uncommitted changes; Zed only sees commit $rev" >&2
fi
cp "$grammar"/queries/*.scm "$here/potion/languages/potion/"
grammar_abs=$(cd "$grammar" && pwd)
sed -i '' -e "s|^repository = \".*\"|repository = \"file://$grammar_abs\"|" \
          -e "s/^rev = \".*\"/rev = \"$rev\"/" "$here/potion/extension.toml"
echo "potion extension -> grammar $rev"
echo "In Zed: Extensions -> Potion -> Rebuild (or reinstall the dev extension)."
