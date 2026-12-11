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

use std::{fs, path::Path};

/// Opens `path` for writing secret material, emptied and owner-only (0600) on unix. `mode()` only applies when the
/// file is created and is subject to the umask, so an existing file is fchmod'ed to 0600 through the open handle
/// before it is truncated. Only the mode bits are set; extended ACLs (e.g. inherited ACLs on macOS) are not cleared.
/// On unix, a symlink, a hard-linked or foreign-owned file, or a non-regular destination that is neither a character
/// device (`/dev/null`, a tty) nor ours is refused and left untouched; non-regular files are never chmod'ed. On Windows
/// the file inherits the directory's ACL.
pub fn create_owner_only(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    // Unix truncates only after the ownership checks, so a refused destination is not destroyed.
    options.write(true).create(true).truncate(cfg!(not(unix)));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
        let meta = file.metadata()?;
        // SAFETY: geteuid takes no arguments and cannot fail.
        let ours = meta.uid() == unsafe { libc::geteuid() };
        let refused = if meta.is_file() {
            !ours || meta.nlink() != 1
        } else {
            !ours && !meta.file_type().is_char_device()
        };
        if refused {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refusing to write secrets to a hard-linked or foreign-owned destination",
            ));
        }
        if meta.is_file() {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
            file.set_len(0)?;
        }
    }
    Ok(file)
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
    }
}
