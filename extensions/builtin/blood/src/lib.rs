use zed_extension_api::{Command, Extension, LanguageServerId, Result, Worktree, register_extension};

struct Blood;

impl Extension for Blood {
    fn new() -> Self {
        Blood
    }

    fn language_server_command(&mut self, _id: &LanguageServerId, worktree: &Worktree) -> Result<Command> {
        let command = worktree.which("blood").ok_or("`blood` is not on the PATH. Install Blood from https://blood-lang.org or set blood.binary.path.")?;
        Ok(Command { command, args: vec!["lsp".to_owned()], env: Vec::new() })
    }
}

register_extension!(Blood);
