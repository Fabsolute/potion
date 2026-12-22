//! Zed glue: start the `potion-lsp` binary for Potion files.
//! Looks for `potion-lsp` on the PATH of the worktree's shell, then falls
//! back to ~/.local/bin/potion-lsp.

use zed_extension_api::{self as zed, LanguageServerId, Result};

struct PotionLsp;

impl zed::Extension for PotionLsp {
    fn new() -> Self {
        PotionLsp
    }

    fn language_server_command(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let env = worktree.shell_env();
        let command = worktree
            .which("potion-lsp")
            .or_else(|| {
                let home = env.iter().find(|(k, _)| k == "HOME").map(|(_, v)| v.clone())?;
                // `which` only searches PATH; fall back to the documented
                // install location (`cargo install --root ~/.local`).
                Some(format!("{home}/.local/bin/potion-lsp"))
            })
            .ok_or_else(|| {
                "potion-lsp not found: run `cargo install --path editors/potion-lsp --root ~/.local`"
                    .to_string()
            })?;
        Ok(zed::Command { command, args: vec![], env })
    }
}

zed::register_extension!(PotionLsp);
