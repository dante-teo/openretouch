use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use clap::{CommandFactory, Subcommand, ValueEnum};
use openretouch_engine::{Error, ErrorCode, Result};
use tempfile::NamedTempFile;

use crate::{commands::Cli, discovery::CapabilityIndex};

pub(crate) fn photo_retoucher() -> String {
    let command = Cli::command();
    let name = command.get_name();
    let index = CapabilityIndex::new();
    format!(
        concat!(
            "---\n",
            "name: photo-retoucher\n",
            "description: Discover OpenRetouch photo editing commands and typed inputs.\n",
            "---\n\n",
            "# Photo Retoucher\n\n",
            "```sh\n",
            "{name} --help\n",
            "{name} capabilities\n",
            "{name} {category}\n",
            "{name} {schema}\n",
            "```\n",
            "\n## Projects\n\n",
            "Create with `{name} --project project.json project create`, then import one or more originals. ",
            "Import references originals by default. Use `photos relink PHOTO PATH` when an original moves. ",
            "Masks and external patch inputs are embedded. Use `project extract-asset ASSET OUTPUT` to write an embedded input for an external editor. ",
            "The local render, review, and automatic inspection cache shares a 1 GB limit and evicts the least recently used entries.\n\n",
            "## Migrating a legacy .orp folder\n\n",
            "Keep the folder and use the previous OpenRetouch release to inventory the photos and export the edited results you need to preserve. ",
            "Save each active graph with `history show`. Create a JSON project, import the originals, and replay compatible adjustments in graph order using `op add`. ",
            "Recreate masks and other asset-backed edits in the new project, or import a rendered TIFF from the old project to preserve its exact pixels. ",
            "When the only original is in the legacy folder, copy it to a stable location with the correct file extension before importing. ",
            "Validate the new project and compare rendered outputs before retiring the old folder.\n",
        ),
        name = name,
        category = index.category_query,
        schema = index.schema_query,
    )
}

#[derive(Subcommand)]
pub enum SkillCommand {
    /// Print the Photo Retoucher skill without installing it.
    Show,
    /// Install the Photo Retoucher skill in the current directory.
    Install {
        /// Agent that will discover the project-local skill.
        #[arg(long, value_enum, default_value = "codex")]
        agent: Agent,
        /// Replace an existing SKILL.md with the generated version.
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
    let content = photo_retoucher();
    if already_installed(&path, content.as_bytes(), force)? {
        return Ok(path);
    }

    let mut staged = NamedTempFile::new_in(directory)?;
    staged.write_all(content.as_bytes())?;
    if force {
        staged.persist(&path).map_err(|error| error.error)?;
    } else {
        match staged.persist_noclobber(&path) {
            Ok(_) => {}
            Err(error)
                if error.error.kind() == ErrorKind::AlreadyExists
                    && already_installed(&path, content.as_bytes(), false)? => {}
            Err(error) => return Err(error.error.into()),
        }
    }
    Ok(path)
}

fn already_installed(path: &Path, content: &[u8], force: bool) -> Result<bool> {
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
    if fs::read(path)? == content {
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
