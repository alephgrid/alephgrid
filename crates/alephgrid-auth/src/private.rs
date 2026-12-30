//! Files and directories only the current user can open: keys, tickets, launch pages.
//!
//! On Unix the caller's own options carry the mode (0600, 0700), and these functions only
//! pass them on. On Windows there are no modes, so the file is created with an access list
//! that names the current user alone and takes nothing from the folder above it. The list is
//! part of the creation, so there is no moment at which another user could open the file. A
//! volume that keeps no access lists (FAT, exFAT) is refused before anything is written.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::path::Path;

/// Create the new file `path` for writing. `options` must ask for `create_new` and, on Unix,
/// mode 0600.
#[cfg(not(windows))]
pub fn open_new(options: &OpenOptions, path: &Path) -> io::Result<File> {
    options.open(path)
}

/// Create the directory `dir`, and those above it, with `builder` (recursive, mode 0700 on
/// Unix). One that exists is left as it is.
#[cfg(not(windows))]
pub fn create_dir(builder: &DirBuilder, dir: &Path) -> io::Result<()> {
    builder.create(dir)
}

/// Create the directory `dir` itself with `builder` (not recursive; the mode on Unix). Anything
/// that is already there is an error (`AlreadyExists`), so the directory is always one made here.
#[cfg(not(windows))]
pub fn create_new_dir(builder: &DirBuilder, dir: &Path) -> io::Result<()> {
    builder.create(dir)
}

#[cfg(windows)]
pub use windows::{create_dir, create_new_dir, is_private, open_new};

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};

    use windows_sys::core::PWSTR;
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, GetVolumeInformationByHandleW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// `FILE_PERSISTENT_ACLS`: the volume keeps and enforces access lists.
    const PERSISTENT_ACLS: u32 = 0x8;

    /// Memory the system allocated for us, given back with `LocalFree`.
    struct Local(*mut core::ffi::c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: allocated by a function that documents `LocalFree`; freed once.
            unsafe { LocalFree(self.0) };
        }
    }

    /// `path` for the system: absolute, in the form that has no 260 character limit.
    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let full: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().collect();
        if full.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the path holds a zero character"));
        }
        let slash = b'\\' as u16;
        let text = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let mut out = if full.starts_with(&text(r"\\?\")) || full.starts_with(&text(r"\\.\")) {
            full
        } else if full.starts_with(&[slash, slash]) {
            [text(r"\\?\UNC\"), full[2..].to_vec()].concat()
        } else {
            [text(r"\\?\"), full].concat()
        };
        out.push(0);
        Ok(out)
    }

    /// SAFETY: `p` is a zero-terminated UTF-16 string.
    unsafe fn string(p: PWSTR) -> String {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }

    /// The security identifier (SID) of the user this process runs as, as text.
    fn current_user() -> io::Result<String> {
        // SAFETY: each call gets valid, sized buffers; the token is closed by `OwnedHandle`.
        unsafe {
            let mut token = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let token = OwnedHandle::from_raw_handle(token as _);
            let mut size = 0u32;
            GetTokenInformation(token.as_raw_handle() as _, TokenUser, null_mut(), 0, &mut size);
            if size == 0 {
                return Err(io::Error::last_os_error());
            }
            // u64s: TOKEN_USER holds a pointer and must be aligned.
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            if GetTokenInformation(token.as_raw_handle() as _, TokenUser, buf.as_mut_ptr() as _, size, &mut size) == 0 {
                return Err(io::Error::last_os_error());
            }
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut text: PWSTR = null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let _free = Local(text as _);
            Ok(string(text))
        }
    }

    fn descriptor(sddl: &str) -> io::Result<Local> {
        let sddl: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `sddl` is zero-terminated and `sd` is written on success.
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Local(sd))
    }

    /// Owned by the current user, protected from inheritance (`P`), full access for the
    /// current user and nobody else. `flags` are those of the one entry (`OICI`: what is
    /// made inside a directory gets it too).
    fn only_me(flags: &str) -> io::Result<Local> {
        let me = current_user()?;
        descriptor(&format!("O:{me}D:P(A;{flags};FA;;;{me})"))
    }

    fn attributes(sd: &Local) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: 0 }
    }

    fn check_volume(f: &File, path: &Path) -> io::Result<()> {
        let mut flags = 0u32;
        // SAFETY: a live handle; every buffer not asked for is null with length zero.
        let ok = unsafe { GetVolumeInformationByHandleW(f.as_raw_handle() as _, null_mut(), 0, null_mut(), null_mut(), &mut flags, null_mut(), 0) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if flags & PERSISTENT_ACLS == 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} is on a drive that cannot keep files private (such as FAT or exFAT); keep the data directory on an NTFS drive", path.display()),
            ));
        }
        Ok(())
    }

    /// Create the new file `path` for writing, open to the current user only.
    pub fn open_new(_options: &OpenOptions, path: &Path) -> io::Result<File> {
        let sd = only_me("")?;
        let sa = attributes(&sd);
        let name = wide(path)?;
        // SAFETY: `name` is zero-terminated; `sa` and the descriptor it names outlive the call.
        let f = unsafe {
            let h = CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, &sa, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, null_mut());
            if h == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            File::from_raw_handle(h as _)
        };
        if let Err(e) = check_volume(&f, path) {
            drop(f);
            let _ = std::fs::remove_file(path);
            return Err(e);
        }
        Ok(f)
    }

    /// Create the directory `dir`, and those above it that are missing, open to the current
    /// user only. One that exists is left as it is.
    pub fn create_dir(builder: &DirBuilder, dir: &Path) -> io::Result<()> {
        if dir.as_os_str().is_empty() || dir.is_dir() {
            return Ok(());
        }
        if let Some(parent) = dir.parent() {
            create_dir(builder, parent)?;
        }
        match create_new_dir(builder, dir) {
            // Another process made it first.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
            made => made,
        }
    }

    /// Create the directory `dir` itself, open to the current user only. Anything that is already
    /// there is an error (`AlreadyExists`): the system refuses it while it makes the directory.
    pub fn create_new_dir(_builder: &DirBuilder, dir: &Path) -> io::Result<()> {
        let sd = only_me("OICI")?;
        let sa = attributes(&sd);
        let name = wide(dir)?;
        // SAFETY: as in `open_new`.
        if unsafe { CreateDirectoryW(name.as_ptr(), &sa) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: as in `open_new`; a directory is opened with backup semantics.
        let made = unsafe {
            let h = CreateFileW(name.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, null_mut());
            if h == INVALID_HANDLE_VALUE {
                let e = io::Error::last_os_error();
                let _ = std::fs::remove_dir(dir);
                return Err(e);
            }
            File::from_raw_handle(h as _)
        };
        if let Err(e) = check_volume(&made, dir) {
            drop(made);
            let _ = std::fs::remove_dir(dir);
            return Err(e);
        }
        Ok(())
    }

    /// The access list in `sd`, as text (SDDL).
    fn dacl(sd: PSECURITY_DESCRIPTOR) -> io::Result<String> {
        let mut text: PWSTR = null_mut();
        // SAFETY: `sd` is a valid descriptor; `text` is written on success.
        unsafe {
            if ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &mut text, null_mut()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let _free = Local(text as _);
            Ok(string(text))
        }
    }

    /// The access and the user of each entry of an access list in text form.
    fn entries(dacl: &str) -> Vec<(String, String, String)> {
        dacl.split('(')
            .skip(1)
            .map(|e| {
                let f: Vec<&str> = e.trim_end_matches(')').split(';').collect();
                let at = |i: usize| f.get(i).unwrap_or(&"").to_string();
                (at(0), at(2), at(5))
            })
            .collect()
    }

    /// Whether the access list of `path` lets the current user in and nobody else.
    pub fn is_private(path: &Path) -> io::Result<bool> {
        let name = wide(path)?;
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `name` is zero-terminated; `sd` is written on success and freed below.
        let rc = unsafe { GetNamedSecurityInfoW(name.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), null_mut(), null_mut(), &mut sd) };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let sd = Local(sd);
        // Compared with our own list as the system spells it: it abbreviates some users.
        let mine = entries(&dacl(only_me("")?.0)?);
        let found = entries(&dacl(sd.0)?);
        Ok(mine.len() == 1 && !found.is_empty() && found.iter().all(|e| *e == mine[0]))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::Write;

        #[test]
        fn private_files_and_directories_name_only_the_current_user() {
            let root = tempfile::tempdir().unwrap();
            let open = OpenOptions::new();
            let dir = root.path().join("a").join("b");
            create_dir(&DirBuilder::new(), &dir).unwrap();
            create_dir(&DirBuilder::new(), &dir).unwrap();
            assert!(is_private(&dir).unwrap() && is_private(dir.parent().unwrap()).unwrap());

            let file = root.path().join("key");
            open_new(&open, &file).unwrap().write_all(b"secret").unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), b"secret");
            assert!(is_private(&file).unwrap());
            assert_eq!(open_new(&open, &file).unwrap_err().kind(), io::ErrorKind::AlreadyExists, "never replaced");

            // It stays private when renamed over an ordinary file, and what is made inside a
            // private directory is private too.
            let target = root.path().join("ordinary");
            std::fs::write(&target, b"x").unwrap();
            std::fs::rename(&file, &target).unwrap();
            assert!(is_private(&target).unwrap());
            std::fs::write(dir.join("inside"), b"x").unwrap();
            assert!(is_private(&dir.join("inside")).unwrap());
        }

        /// `create_dir` takes a directory that exists; `create_new_dir` must not, whoever made
        /// it and whatever its access list says: the system refuses it while making it, so
        /// nobody can put one there in between.
        #[test]
        fn issue_336_a_new_private_directory_is_never_one_that_was_there() {
            let root = tempfile::tempdir().unwrap();
            let new = root.path().join("new");
            create_new_dir(&DirBuilder::new(), &new).unwrap();
            assert!(is_private(&new).unwrap());
            let private = root.path().join("private");
            create_dir(&DirBuilder::new(), &private).unwrap();
            let ordinary = root.path().join("ordinary");
            std::fs::create_dir(&ordinary).unwrap();
            let file = root.path().join("file");
            std::fs::write(&file, b"x").unwrap();
            for there in [&new, &private, &ordinary, &file] {
                let e = create_new_dir(&DirBuilder::new(), there).unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{}: {e}", there.display());
                assert!(there.exists(), "{} is left alone", there.display());
            }
        }

        #[test]
        fn a_list_that_names_others_is_not_private() {
            // The Windows folder is readable by every user.
            assert!(!is_private(Path::new(&std::env::var("SystemRoot").unwrap())).unwrap());
        }
    }
}
