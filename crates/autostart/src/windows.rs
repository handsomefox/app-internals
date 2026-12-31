use super::{Error, Status, change};
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS},
        System::Registry::{
            HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_SZ, RegCloseKey, RegDeleteKeyValueW,
            RegOpenKeyExW, RegQueryValueExW, RegSetKeyValueW,
        },
    },
    core::w,
};

const RUN: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
// Include the terminator in the limit to avoid truncation at sign-in.
const LIMIT: usize = 260;
const QUOTE: u16 = 34;

#[derive(Debug)]
pub(super) struct Registration {
    name: Vec<u16>,
    exe: PathBuf,
}

fn check(code: u32) -> Result<(), Error> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(code.cast_signed()).into())
    }
}

pub(super) fn command(exe: &Path) -> Result<Vec<u16>, Error> {
    let path: Vec<_> = exe.as_os_str().encode_wide().collect();
    if !exe.is_absolute()
        || exe.file_name().is_none()
        || path.len() + 3 > LIMIT
        || path.contains(&QUOTE)
        || path.contains(&0)
    {
        return Err(Error::InvalidPath);
    }
    Ok([QUOTE].into_iter().chain(path).chain([QUOTE, 0]).collect())
}

pub(super) fn classify(exe: &Path, value: &[u16]) -> Status {
    let [QUOTE, body @ .., QUOTE, 0] = value else {
        return Status::Conflict;
    };
    if body.contains(&0) || body.contains(&QUOTE) {
        return Status::Conflict;
    }
    let path = PathBuf::from(OsString::from_wide(body));
    if path.as_os_str() == exe.as_os_str() {
        Status::Registered
    } else if path.is_absolute() && path.file_name() == exe.file_name() && path != exe {
        Status::OtherLocation(path)
    } else {
        Status::Conflict
    }
}

impl Registration {
    pub(super) fn new(id: &str, exe: PathBuf) -> Self {
        Self {
            name: id.encode_utf16().chain([0]).collect(),
            exe,
        }
    }

    pub(super) fn read(&self) -> Result<Status, Error> {
        let mut key = null_mut();
        // SAFETY: RUN is terminated and key receives the opened handle.
        let result =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN, 0, KEY_QUERY_VALUE, &raw mut key) };
        if result == ERROR_FILE_NOT_FOUND {
            return Ok(Status::Missing);
        }
        check(result)?;
        let mut value = [0u16; LIMIT];
        let mut bytes = u32::try_from(size_of_val(&value)).unwrap();
        let mut kind = 0;
        // SAFETY: key is open, name is terminated and bytes is the actual buffer capacity.
        let code = unsafe {
            RegQueryValueExW(
                key,
                self.name.as_ptr(),
                null(),
                &raw mut kind,
                value.as_mut_ptr().cast(),
                &raw mut bytes,
            )
        };
        // SAFETY: close the handle returned by RegOpenKeyExW exactly once.
        unsafe { RegCloseKey(key) };
        match code {
            ERROR_FILE_NOT_FOUND => Ok(Status::Missing),
            ERROR_MORE_DATA => Ok(Status::Conflict),
            _ => {
                check(code)?;
                if kind != REG_SZ || bytes % 2 != 0 {
                    return Ok(Status::Conflict);
                }
                Ok(classify(&self.exe, &value[..bytes as usize / 2]))
            }
        }
    }

    pub(super) fn apply(&self, before: &Status, enable: bool) -> Result<(), Error> {
        if !change(before, &self.read()?, enable)? {
            return Ok(());
        }
        if enable {
            let data = command(&self.exe)?;
            let bytes = u32::try_from(data.len() * 2).unwrap();
            // SAFETY: subkey, name and quoted command are terminated, bytes includes the NUL.
            check(unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    RUN,
                    self.name.as_ptr(),
                    REG_SZ,
                    data.as_ptr().cast(),
                    bytes,
                )
            })
        } else {
            // SAFETY: both strings are terminated and only this value is removed.
            check(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, self.name.as_ptr()) })
        }
    }
}
