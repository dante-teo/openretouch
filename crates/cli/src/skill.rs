use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use clap::{Subcommand, ValueEnum};
use openretouch_engine::{Error, ErrorCode, Result};
use tempfile::NamedTempFile;

const PHOTO_RETOUCHER: &[u8] = include_bytes!("../../../skills/photo-retoucher/SKILL.md");

#[derive(Subcommand)]
pub enum SkillCommand {
    /// Install the Photo Retoucher skill in the current directory.
    Install {
        /// Agent that will discover the project-local skill.
        #[arg(long, value_enum, default_value = "codex")]
        agent: Agent,
        /// Replace an existing SKILL.md with the bundled version.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Agent {
    /// Install under .agents/skills.
    Codex,
    /// Install under .claude/skills for Claude Code.
    Claude,
}

pub fn install(agent: Agent, force: bool) -> Result<PathBuf> {
    let agent_dir = match agent {
        Agent::Codex => ".agents",
        Agent::Claude => ".claude",
    };
    let mut directory = env::current_dir()?;
    for component in [agent_dir, "skills", "photo-retoucher"] {
        directory.push(component);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&directory)?.is_dir() {
                    return Err(Error::new(
                        ErrorCode::OutputCollision,
                        format!("{} must be a regular directory", directory.display()),
                    ));
                }
            }
            Err(error) => return Err(error.into()),
        }
    }

    let path = directory.join("SKILL.md");
    if already_installed(&path, force)? {
        return Ok(path);
    }

    let mut staged = NamedTempFile::new_in(directory)?;
    staged.write_all(PHOTO_RETOUCHER)?;
    if force {
        staged.persist(&path).map_err(|error| error.error)?;
    } else {
        match staged.persist_noclobber(&path) {
            Ok(_) => {}
            Err(error)
                if error.error.kind() == ErrorKind::AlreadyExists
                    && already_installed(&path, false)? => {}
            Err(error) => return Err(error.error.into()),
        }
    }
    Ok(path)
}

fn already_installed(path: &Path, force: bool) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() {
        return Err(Error::new(
            ErrorCode::OutputCollision,
            format!("{} must be a regular file", path.display()),
        ));
    }
    if fs::read(path)? == PHOTO_RETOUCHER {
        return Ok(true);
    }
    if force {
        return Ok(false);
    }
    Err(Error::new(
        ErrorCode::OutputCollision,
        format!(
            "{} already exists with different contents. Use --force to replace it.",
            path.display()
        ),
    ))
}
