// Copyright 2026. The Tari Project
//
// Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
// following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
// disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
// following disclaimer in the documentation and/or other materials provided with the distribution.
//
// 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
// products derived from this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
// INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use std::{fs, io, path::Path};

/// Opens `path` for writing secret material, emptied and owner-only (0600), never through a symlink. A file this call
/// creates is trusted. An existing file is reused only if it is ours and single-linked: it is fchmod'ed to 0600 through
/// the open handle (`mode()` only applies on create) and only then truncated, so a refused file is left untouched.
/// Non-regular destinations are allowed unchanged only if they are character devices (`/dev/null`, a tty) or ours. A
/// filesystem that cannot hold 0600 (e.g. FAT) makes this fail rather than leak. Only the final path component and its
/// mode bits are protected: every directory on the path must be private to the user, since one another user can write
/// lets them redirect the file, e.g. into a directory whose inherited ACL (macOS, not cleared here) grants them read.
#[cfg(unix)]
pub fn create_owner_only(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};

    let open = |options: &mut fs::OpenOptions| {
        options
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    };
    let tighten = |file: &fs::File| {
        let cannot_hold = |kind, detail: &str| {
            io::Error::new(
                kind,
                format!("the destination filesystem cannot hold owner-only (0600) permissions: {detail}"),
            )
        };
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| cannot_hold(e.kind(), &e.to_string()))?;
        // Some filesystems (e.g. FAT, CIFS with noperm) ignore chmod without reporting an error.
        if file.metadata()?.mode() & 0o077 != 0 {
            return Err(cannot_hold(
                io::ErrorKind::PermissionDenied,
                "group/other permission bits are still set",
            ));
        }
        Ok(())
    };
    match open(fs::OpenOptions::new().create_new(true)) {
        Ok(file) => {
            if file.metadata()?.mode() & 0o077 != 0 &&
                let Err(e) = tighten(&file)
            {
                drop(file);
                // Best effort: the original error is the one worth reporting.
                fs::remove_file(path).ok();
                return Err(e);
            }
            Ok(file)
        },
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let file = open(&mut fs::OpenOptions::new())?;
            let meta = file.metadata()?;
            let refuse = |why: &str| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing to write secrets to {}: {why}", path.display()),
                )
            };
            // SAFETY: geteuid takes no arguments and cannot fail.
            if meta.uid() != unsafe { libc::geteuid() } && !meta.file_type().is_char_device() {
                return Err(refuse("it is not owned by the current user"));
            }
            if meta.is_file() {
                if meta.nlink() != 1 {
                    return Err(refuse("it is hard-linked"));
                }
                tighten(&file)?;
                file.set_len(0)?;
            }
            Ok(file)
        },
        Err(e) => Err(e),
    }
}

/// Opens `path` for writing secret material, created or truncated. The file inherits the directory's ACL.
#[cfg(not(unix))]
pub fn create_owner_only(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

#[cfg(all(test, unix))]
mod test {
    use std::{io::Write, os::unix::fs::PermissionsExt};

    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn creates_new_file_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        create_owner_only(&path).unwrap().write_all(b"secret").unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"secret");
    }

    #[test]
    fn tightens_and_truncates_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        fs::write(&path, "old content that is longer").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        create_owner_only(&path).unwrap().write_all(b"new").unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn refuses_hard_linked_file() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original");
        fs::write(&original, "original content").unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(0o644)).unwrap();
        let link = dir.path().join("link");
        fs::hard_link(&original, &link).unwrap();
        assert!(create_owner_only(&link).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"original content");
        assert_eq!(mode(&original), 0o644);
    }

    #[test]
    fn leaves_device_permissions_unchanged() {
        let dev_null = Path::new("/dev/null");
        let before = mode(dev_null);
        create_owner_only(dev_null).unwrap();
        assert_eq!(mode(dev_null), before);
    }

    #[test]
    fn refuses_symlink_destination() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::write(&target, "target content").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(create_owner_only(&link).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"target content");
        assert_eq!(mode(&target), 0o644);

        let dangling = dir.path().join("dangling");
        let missing = dir.path().join("missing");
        std::os::unix::fs::symlink(&missing, &dangling).unwrap();
        assert!(create_owner_only(&dangling).is_err());
        assert!(!missing.exists());
    }
}
