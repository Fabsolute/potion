#!/bin/sh
# Copy the grammar's queries into the Zed extension and point the extension at
# the last commit of this repository that changed editors/tree-sitter-potion.
# Zed builds the grammar from that commit, so commit grammar changes first.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
grammar="$here/../tree-sitter-potion"
repo=$(git -C "$grammar" rev-parse --show-toplevel)
subdir=$(cd "$grammar" && pwd)
subdir=${subdir#"$repo"/}
rev=$(git -C "$repo" log -1 --format=%H -- "$subdir")
if [ -z "$rev" ]; then
  echo "error: $subdir is not committed yet; commit it first" >&2
  exit 1
fi
if [ -n "$(git -C "$repo" status --porcelain -- "$subdir/grammar.js" "$subdir/src" "$subdir/queries")" ]; then
  # Copying new queries next to an older grammar makes Zed fail to load
  # the language, so refuse until the grammar is committed.
  echo "error: $subdir has uncommitted changes; commit them first (Zed builds commit $rev)" >&2
  exit 1
fi
cp "$grammar"/queries/*.scm "$here/potion/languages/potion/"
# Only the [grammars.potion] section (up to its blank line): the TOML grammar
# for potion.lock keeps its own repository and rev.
sed -i '' -e "/^\[grammars\.potion\]/,/^$/{
s|^repository = \".*\"|repository = \"file://$repo\"|
s/^rev = \".*\"/rev = \"$rev\"/
s|^path = \".*\"|path = \"$subdir\"|
}" "$here/potion/extension.toml"
echo "potion extension -> grammar $rev ($subdir)"
echo "In Zed: Extensions -> Potion -> Rebuild (or reinstall the dev extension)."
