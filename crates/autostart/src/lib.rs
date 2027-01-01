//! Starting the app when its user signs in to Windows, as an opt-in setting.
//!
//! [`Autostart`] manages one value, named after the app, under the current
//! user's `Run` registry key. Nothing is cached: each method looks at the
//! registry again, because the user can change the entry in Windows Settings
//! or start another copy of the app at any time. Read [`Autostart::status`]
//! whenever the setting comes into view.
//!
//! ```no_run
//! use app_autostart::{Autostart, Status};
//!
//! let autostart = Autostart::new("win-toolkit")?;
//! // In response to the user's click, never on the app's own initiative:
//! match autostart.status()? {
//!     Status::Off => autostart.enable()?,
//!     Status::On => autostart.disable()?,
//!     // Ask first, and show the path. It may be a second copy in use.
//!     Status::OtherCopy(_path) => autostart.replace_other_copy()?,
//!     // Only the user can turn these on: open `ms-settings:startupapps`.
//!     Status::TurnedOffInWindows => {}
//!     Status::Foreign => {}
//! }
//! # Ok::<(), app_autostart::Error>(())
//! ```
//!
//! # What counts as the app's own entry
//!
//! The crate writes the full path of the running executable in quotes, without
//! arguments, and recognizes only that form. A quoted path to an executable
//! with the same file name in another folder is [`Status::OtherCopy`]. The user
//! moved the app, or has two copies. Anything else is [`Status::Foreign`], and
//! no method changes it.

use std::io;
use std::path::PathBuf;

#[cfg(windows)]
mod registry;

/// Off Windows, [`Autostart::new`] fails, so no entry ever exists.
#[cfg(not(windows))]
mod registry {
    use super::{Error, Status};

    #[derive(Debug)]
    pub(super) enum Entry {}

    impl Entry {
        pub(super) fn status(&self) -> Result<Status, Error> {
            match *self {}
        }

        pub(super) fn write(&self) -> Result<(), Error> {
            match *self {}
        }

        pub(super) fn remove(&self) -> Result<(), Error> {
            match *self {}
        }
    }
}

/// The `Run` value names that other tools show are file names or product names.
/// This is far above either.
const MAX_ID_LEN: usize = 200;

/// What Windows does with the app at the next sign-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// There is no entry.
    Off,
    /// Windows starts this executable.
    On,
    /// The entry is there, but the user turned it off in Windows Settings or
    /// Task Manager. Windows keeps that choice apart from the entry, and
    /// neither [`Autostart::enable`] nor [`Autostart::disable`] changes it.
    TurnedOffInWindows,
    /// Windows starts the same executable in another folder.
    OtherCopy(PathBuf),
    /// The value holds a command that this crate did not write.
    Foreign,
}

/// Why a status could not be read or changed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The app ID is empty, too long, or has a character outside the set.
    #[error("{0:?} cannot name a startup entry: use 1 to 200 letters, digits, or any of . _ -")]
    InvalidId(String),
    /// Windows ignores a `Run` command longer than 260 characters.
    #[error("the path {0} is too long for a startup entry")]
    PathTooLong(PathBuf),
    /// The entry names another copy, or a command that is not the app's.
    #[error("the startup entry belongs to another program")]
    NotOurs,
    #[error("starting at sign-in is only available on Windows")]
    Unsupported,
    #[error("could not access the startup entry: {0}")]
    Io(#[from] io::Error),
}

/// The startup entry of the running executable.
#[derive(Debug)]
pub struct Autostart {
    entry: registry::Entry,
}

impl Autostart {
    /// Names the entry. Use the same ID in every version of the app, or an
    /// update leaves the old entry behind. This does not touch the registry.
    ///
    /// # Errors
    ///
    /// Fails for an ID that is not 1 to 200 ASCII letters, digits, dots,
    /// underscores, or hyphens, and on systems other than Windows.
    pub fn new(app_id: &str) -> Result<Self, Error> {
        let is_valid = (1..=MAX_ID_LEN).contains(&app_id.len())
            && app_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
        if !is_valid {
            return Err(Error::InvalidId(app_id.to_owned()));
        }
        #[cfg(windows)]
        return Ok(Self {
            entry: registry::Entry::new(
                registry::CURRENT_VERSION,
                app_id,
                std::env::current_exe()?,
            ),
        });
        #[cfg(not(windows))]
        Err(Error::Unsupported)
    }

    /// # Errors
    ///
    /// Fails when the registry cannot be read.
    pub fn status(&self) -> Result<Status, Error> {
        self.entry.status()
    }

    /// Adds the entry. Does nothing if this executable already has one.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::NotOurs`] if the entry names anything else, and when
    /// the registry cannot be changed.
    pub fn enable(&self) -> Result<(), Error> {
        match self.status()? {
            Status::Off => self.entry.write(),
            Status::On | Status::TurnedOffInWindows => Ok(()),
            Status::OtherCopy(_) | Status::Foreign => Err(Error::NotOurs),
        }
    }

    /// Like [`enable`](Self::enable), but also takes the entry over from
    /// another copy. Ask the user first.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::NotOurs`] on [`Status::Foreign`], and when the
    /// registry cannot be changed.
    pub fn replace_other_copy(&self) -> Result<(), Error> {
        match self.status()? {
            Status::OtherCopy(_) => self.entry.write(),
            _ => self.enable(),
        }
    }

    /// Removes this executable's entry. Does nothing if there is none.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::NotOurs`] if the entry names anything else, and when
    /// the registry cannot be changed.
    pub fn disable(&self) -> Result<(), Error> {
        match self.status()? {
            Status::Off => Ok(()),
            Status::On | Status::TurnedOffInWindows => self.entry.remove(),
            Status::OtherCopy(_) | Status::Foreign => Err(Error::NotOurs),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_must_be_a_plain_name() {
        let too_long = "x".repeat(MAX_ID_LEN + 1);
        for id in ["", "a b", r"a\b", "a\0b", "é", &too_long] {
            assert!(
                matches!(Autostart::new(id), Err(Error::InvalidId(rejected)) if rejected == id),
                "{id:?}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn other_systems_are_unsupported() {
        assert!(matches!(
            Autostart::new("win-toolkit"),
            Err(Error::Unsupported)
        ));
    }
}
