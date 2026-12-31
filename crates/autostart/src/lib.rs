//! Register the running executable for the current user's Windows sign-in.
//!
//! Use a stable, unique ID across versions. Read a fresh [`Entry`] when opening
//! the settings UI. Only change it in response to an explicit user action.
//! Registration describes the Run value. Windows Startup Apps and system
//! policy can still prevent execution. This crate never overrides either.
//!
//! ```no_run
//! use app_autostart::{Entry, Status};
//! let entry = Entry::read("example-app")?;
//! if entry.status() == &Status::Missing {
//!     // Only after the user requests startup.
//!     entry.enable()?;
//! }
//! # Ok::<(), app_autostart::Error>(())
//! ```

use std::path::PathBuf;

#[cfg(windows)]
mod windows;

/// State of the named Run value at the time of the read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Status {
    /// No registration.
    Missing,
    /// Exactly the quoted current executable, without arguments.
    Registered,
    /// A quoted absolute path with the same executable name in another location.
    /// This could be a second installed copy. Ask before replacing it.
    OtherLocation(PathBuf),
    /// A different program, arguments, unsupported type or malformed data.
    Conflict,
}

/// Failure to inspect or change a registration.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Use an ID of 1–200 ASCII letters, digits, dots, underscores or hyphens.")]
    InvalidId,
    #[error("Sign-in registration is only supported on Windows.")]
    Unsupported,
    #[error("The executable path cannot fit in a quoted Windows Run command.")]
    InvalidPath,
    #[error("The startup entry belongs to another command. It was left unchanged.")]
    Conflict,
    #[error("The startup entry changed. Reopen the menu and try again.")]
    Changed,
    #[error("Could not access the startup entry: {0}")]
    System(#[from] std::io::Error),
}

/// Snapshot for one application ID. Changes consume it so callers must reread
/// the registration before making another decision.
#[derive(Debug)]
pub struct Entry {
    status: Status,
    #[cfg(windows)]
    registration: windows::Registration,
}

impl Entry {
    /// Inspect the current user's Run entry without creating a key or value.
    ///
    /// # Errors
    /// Rejects invalid IDs, unsupported platforms and system errors.
    pub fn read(id: &str) -> Result<Self, Error> {
        if !(1..=200).contains(&id.len())
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(Error::InvalidId);
        }
        #[cfg(windows)]
        {
            let registration = windows::Registration::new(id, std::env::current_exe()?);
            Ok(Self {
                status: registration.read()?,
                registration,
            })
        }
        #[cfg(not(windows))]
        Err(Error::Unsupported)
    }

    /// The observed registration, independent of Windows startup policy.
    #[must_use]
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Register this copy. For [`Status::OtherLocation`], obtain confirmation
    /// from the user first. Rechecks the snapshot immediately before writing.
    ///
    /// # Errors
    /// Returns an error on conflict, changed state, excessive length or OS failure.
    pub fn enable(self) -> Result<(), Error> {
        self.apply(true)
    }

    /// Remove only this copy's registration. Missing entries are a no-op.
    ///
    /// # Errors
    /// Returns an error on conflict, changed state or OS failure.
    pub fn disable(self) -> Result<(), Error> {
        self.apply(false)
    }

    fn apply(self, enabled: bool) -> Result<(), Error> {
        #[cfg(windows)]
        return self.registration.apply(&self.status, enabled);
        #[cfg(not(windows))]
        {
            let _ = (self, enabled);
            Err(Error::Unsupported)
        }
    }
}

#[cfg(any(windows, test))]
fn change(before: &Status, now: &Status, enable: bool) -> Result<bool, Error> {
    // Path equality normalizes separators and dot components. Compare the
    // exact command the user approved, even for another installation.
    let unchanged = match (before, now) {
        (Status::OtherLocation(a), Status::OtherLocation(b)) => a.as_os_str() == b.as_os_str(),
        _ => before == now,
    };
    if !unchanged {
        return Err(Error::Changed);
    }
    match (now, enable) {
        (Status::Missing | Status::OtherLocation(_), true) | (Status::Registered, false) => {
            Ok(true)
        }
        (Status::Missing, false) | (Status::Registered, true) => Ok(false),
        _ => Err(Error::Conflict),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_before_accessing_registry() {
        for id in ["", "a\0b", "a/b", "a b", &"x".repeat(201)] {
            assert!(matches!(Entry::read(id), Err(Error::InvalidId)));
        }
        #[cfg(not(windows))]
        assert!(matches!(
            Entry::read("example.app-1_2"),
            Err(Error::Unsupported)
        ));
    }

    #[test]
    fn changes_only_the_observed_registration() {
        use Status::{Conflict, Missing, OtherLocation, Registered};
        let other = OtherLocation("old".into());
        for (state, enabled) in [(&Missing, false), (&Registered, true)] {
            assert!(!change(state, state, enabled).unwrap());
            assert!(change(state, state, !enabled).unwrap());
        }
        assert!(change(&other, &other, true).unwrap());
        assert!(matches!(
            change(&other, &other, false),
            Err(Error::Conflict)
        ));
        assert!(matches!(
            change(&other, &OtherLocation("./old".into()), true),
            Err(Error::Changed)
        ));
        for enable in [true, false] {
            assert!(matches!(
                change(&Conflict, &Conflict, enable),
                Err(Error::Conflict)
            ));
            assert!(matches!(
                change(&Registered, &other, enable),
                Err(Error::Changed)
            ));
        }
    }
}

#[cfg(all(windows, test))]
mod windows_tests {
    use super::{
        Status,
        windows::{classify, command},
    };
    use std::path::Path;

    #[test]
    fn quoted_paths_only() {
        let exe = Path::new(r"C:\My Apps\батарея.exe");
        let value = command(exe).unwrap();
        assert_eq!(classify(exe, &value), Status::Registered);
        assert_eq!(classify(exe, &value[..value.len() - 1]), Status::Conflict);
        let old = Path::new(r"D:\old\батарея.exe");
        assert_eq!(
            classify(exe, &command(old).unwrap()),
            Status::OtherLocation(old.into())
        );
        for bad in [
            r#""батарея.exe""#,
            r#""C:\tool.exe""#,
            r#""C:\tool.exe" "D:\батарея.exe""#,
            "\"C:\\a\0b\\батарея.exe\"",
        ] {
            assert_eq!(
                classify(exe, &bad.encode_utf16().chain([0]).collect::<Vec<_>>()),
                Status::Conflict
            );
        }
        for n in [254, 255] {
            let path = format!("C:\\{}", "x".repeat(n));
            assert_eq!(command(Path::new(&path)).is_ok(), n == 254);
        }
    }
}
