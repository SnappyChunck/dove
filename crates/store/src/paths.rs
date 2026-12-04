//! Where Dove keeps its data: one root folder, everything else derived from it.

use std::path::{Path, PathBuf};

use crate::Error;

const APP_NAME: &str = "Dove";
const ENV_OVERRIDE: &str = "DOVE_DATA_DIR";

#[derive(Debug, Clone)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    /// # Errors
    ///
    /// Returns [`Error::NoDataDir`] if the platform-specific data directory cannot be determined.
    pub fn default_location() -> Result<Self, Error> {
        if let Some(dir) = std::env::var_os(ENV_OVERRIDE) {
            return Ok(Self::at(dir));
        }
        let dirs = directories::ProjectDirs::from("", "", APP_NAME).ok_or(Error::NoDataDir)?;
        Ok(Self::at(dirs.data_local_dir()))
    }

    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn database(&self) -> PathBuf {
        self.root.join("dove.db")
    }

    #[must_use]
    pub fn mail_dir(&self) -> PathBuf {
        self.root.join("mail")
    }

    /// # Errors
    ///
    /// Returns an I/O error if either directory cannot be created, for example due to insufficient permissions or filesystem errors.
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.root)?;
        builder.create(self.mail_dir())
    }
}
