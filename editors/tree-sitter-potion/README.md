# tree-sitter-potion

Tree-sitter grammar for Potion. Used by the Zed extension in `../zed/potion`.

```bash
npm install          # local tree-sitter CLI
npx tree-sitter generate
npx tree-sitter test
```

Zed loads this grammar from a git commit, so after changing `grammar.js`:
generate, commit here, then run `../zed/sync.sh` (updates `rev` and copies the queries).
