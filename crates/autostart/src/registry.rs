//! The two registry values behind an entry: its command, and whether the user
//! turned it off in Windows.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE, WIN32_ERROR,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};

use super::{Error, Status};

/// The parent of both keys, under the current user.
pub(super) const CURRENT_VERSION: &str = r"Software\Microsoft\Windows\CurrentVersion";

/// The longest command that Windows runs at sign-in, including the quotes and
/// the NUL.
const MAX_COMMAND: usize = 260;
const QUOTE: u16 = b'"' as u16;

#[derive(Debug)]
pub(super) struct Entry {
    /// The key with the commands.
    run: Vec<u16>,
    /// The key where Windows records what the user turned off.
    approved: Vec<u16>,
    name: Vec<u16>,
    executable: PathBuf,
}

/// What a registry value holds.
enum Value<T> {
    Missing,
    /// It has another type, or more data than expected.
    Unexpected,
    Data(T),
}

impl Entry {
    pub(super) fn new(parent: &str, name: &str, executable: PathBuf) -> Self {
        Self {
            run: wide(&format!(r"{parent}\Run")),
            approved: wide(&format!(r"{parent}\Explorer\StartupApproved\Run")),
            name: wide(name),
            executable,
        }
    }

    pub(super) fn status(&self) -> Result<Status, Error> {
        let mut command = [0u16; MAX_COMMAND];
        let status = match self.read(&self.run, RRF_RT_REG_SZ, &mut command)? {
            Value::Missing => Status::Off,
            Value::Unexpected => Status::Foreign,
            Value::Data(command) => classify(&self.executable, command),
        };
        if status == Status::On && self.is_turned_off()? {
            return Ok(Status::TurnedOffInWindows);
        }
        Ok(status)
    }

    /// Windows writes a binary value here once the user changes the entry. An
    /// odd first byte means off.
    fn is_turned_off(&self) -> Result<bool, Error> {
        let mut value = [0u8; 12];
        Ok(
            match self.read(&self.approved, RRF_RT_REG_BINARY, &mut value)? {
                Value::Data([first, ..]) => first % 2 == 1,
                Value::Data([]) | Value::Missing | Value::Unexpected => false,
            },
        )
    }

    pub(super) fn write(&self) -> Result<(), Error> {
        let command = command(&self.executable)?;
        let bytes: Vec<u8> = command.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        Ok(self.set(&self.run, REG_SZ, &bytes)?)
    }

    pub(super) fn remove(&self) -> Result<(), Error> {
        // SAFETY: the key and the name end with NUL.
        let result =
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, self.run.as_ptr(), self.name.as_ptr()) };
        Ok(check(result)?)
    }

    fn set(&self, key: &[u16], kind: REG_VALUE_TYPE, bytes: &[u8]) -> io::Result<()> {
        let size = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        // SAFETY: the key and the name end with NUL, and `bytes` has `size`
        // bytes.
        check(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                self.name.as_ptr(),
                kind,
                bytes.as_ptr().cast(),
                size,
            )
        })
    }

    /// Reads the value named after the app, and returns the part of `buffer`
    /// that it fills. Windows adds a NUL to a string that has none.
    fn read<'a, T>(
        &self,
        key: &[u16],
        kind: u32,
        buffer: &'a mut [T],
    ) -> io::Result<Value<&'a [T]>> {
        let mut size = u32::try_from(size_of_val(buffer)).map_err(io::Error::other)?;
        // SAFETY: the key and the name end with NUL, and `buffer` has `size`
        // writable bytes. Every byte pattern is valid for the integers in it.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                self.name.as_ptr(),
                kind,
                null_mut(),
                buffer.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        match result {
            ERROR_FILE_NOT_FOUND => Ok(Value::Missing),
            ERROR_MORE_DATA | ERROR_UNSUPPORTED_TYPE => Ok(Value::Unexpected),
            _ => {
                check(result)?;
                Ok(Value::Data(&buffer[..size as usize / size_of::<T>()]))
            }
        }
    }
}

/// The command for an executable, ending with NUL.
fn command(executable: &Path) -> Result<Vec<u16>, Error> {
    let path = executable.as_os_str().encode_wide();
    let command: Vec<u16> = [QUOTE].into_iter().chain(path).chain([QUOTE, 0]).collect();
    if command.len() > MAX_COMMAND {
        return Err(Error::PathTooLong(executable.to_owned()));
    }
    Ok(command)
}

/// Decides whose a command is. `command` ends with NUL.
fn classify(executable: &Path, command: &[u16]) -> Status {
    let [QUOTE, path @ .., QUOTE, 0] = command else {
        return Status::Foreign;
    };
    // A quote inside means that arguments follow the path.
    if path.contains(&QUOTE) {
        return Status::Foreign;
    }
    let path = PathBuf::from(OsString::from_wide(path));
    if is_same(&path, executable) {
        Status::On
    } else if path.is_absolute()
        && let (Some(name), Some(own_name)) = (path.file_name(), executable.file_name())
        && name.eq_ignore_ascii_case(own_name)
    {
        Status::OtherCopy(path)
    } else {
        Status::Foreign
    }
}

/// Windows paths differ in case without naming different files.
fn is_same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn check(result: WIN32_ERROR) -> io::Result<()> {
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result.cast_signed()))
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::{REG_BINARY, RegDeleteTreeW};

    use super::*;
    use crate::Autostart;

    const EXECUTABLE: &str = r"C:\My Apps\батарея.exe";

    /// A registry key of its own for each test, which is deleted afterwards.
    /// The real `Run` key is never touched.
    struct TestKey(String);

    impl TestKey {
        fn new(test: &str) -> Self {
            Self(format!(
                r"Software\app-autostart-test-{}-{test}",
                std::process::id()
            ))
        }

        fn autostart(&self, executable: &str) -> Autostart {
            Autostart {
                entry: Entry::new(&self.0, "app", executable.into()),
            }
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            // SAFETY: the key ends with NUL and belongs to this test.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&self.0).as_ptr()) };
        }
    }

    #[test]
    fn an_entry_can_be_added_and_removed() {
        let key = TestKey::new("round-trip");
        let autostart = key.autostart(EXECUTABLE);
        assert_eq!(autostart.status().unwrap(), Status::Off);
        autostart.disable().unwrap();
        for _ in 0..2 {
            autostart.enable().unwrap();
            assert_eq!(autostart.status().unwrap(), Status::On);
        }
        autostart.disable().unwrap();
        assert_eq!(autostart.status().unwrap(), Status::Off);
    }

    #[test]
    fn another_copy_keeps_its_entry_until_it_is_replaced() {
        let key = TestKey::new("other-copy");
        let old = r"D:\old\батарея.exe";
        key.autostart(old).enable().unwrap();
        let autostart = key.autostart(EXECUTABLE);
        let other = Status::OtherCopy(old.into());
        assert!(matches!(autostart.enable(), Err(Error::NotOurs)));
        assert!(matches!(autostart.disable(), Err(Error::NotOurs)));
        assert_eq!(autostart.status().unwrap(), other);
        autostart.replace_other_copy().unwrap();
        assert_eq!(autostart.status().unwrap(), Status::On);
    }

    #[test]
    fn a_foreign_value_is_never_changed() {
        let key = TestKey::new("foreign");
        let autostart = key.autostart(EXECUTABLE);
        let entry = &autostart.entry;
        // A binary value, and then a string that is too long to be ours.
        for (kind, size) in [(REG_BINARY, 4), (REG_SZ, 2 * MAX_COMMAND + 2)] {
            entry.set(&entry.run, kind, &vec![b'x'; size]).unwrap();
            assert_eq!(autostart.status().unwrap(), Status::Foreign);
            assert!(matches!(autostart.enable(), Err(Error::NotOurs)));
            assert!(matches!(
                autostart.replace_other_copy(),
                Err(Error::NotOurs)
            ));
            assert!(matches!(autostart.disable(), Err(Error::NotOurs)));
        }
    }

    #[test]
    fn an_entry_that_windows_turned_off_is_not_on() {
        let key = TestKey::new("turned-off");
        let autostart = key.autostart(EXECUTABLE);
        let entry = &autostart.entry;
        autostart.enable().unwrap();
        for (first, expected) in [
            (0x03, Status::TurnedOffInWindows),
            (0x07, Status::TurnedOffInWindows),
            (0x02, Status::On),
        ] {
            let mut value = [0; 12];
            value[0] = first;
            entry.set(&entry.approved, REG_BINARY, &value).unwrap();
            assert_eq!(autostart.status().unwrap(), expected);
        }
    }

    #[test]
    fn only_a_quoted_path_without_arguments_is_ours() {
        let executable = Path::new(EXECUTABLE);
        let status = |command: &str| classify(executable, &wide(command));
        assert_eq!(status(r#""C:\My Apps\батарея.exe""#), Status::On);
        assert_eq!(status(r#""c:\my apps\батарея.EXE""#), Status::On);
        for foreign in [
            "",
            r#"""#,
            r"C:\My Apps\батарея.exe",
            r#""C:\My Apps\батарея.exe" --hidden"#,
            r#""C:\My Apps\батарея.exe" "D:\батарея.exe""#,
            r#""батарея.exe""#,
            r#""C:\My Apps\other.exe""#,
        ] {
            assert_eq!(status(foreign), Status::Foreign, "{foreign}");
        }
    }

    #[test]
    fn the_command_fits_what_windows_runs() {
        let path = |length: usize| PathBuf::from(format!(r"C:\{}", "x".repeat(length - 3)));
        // Two quotes and the NUL leave 257.
        assert_eq!(command(&path(257)).unwrap().len(), MAX_COMMAND);
        assert!(matches!(command(&path(258)), Err(Error::PathTooLong(_))));
    }
}
