//! Errors that a host file system reports by errno name.

use std::io::{Error as IoError, ErrorKind};

/// The error a script sees for an errno name (`"EACCES"`: "Permission
/// denied"), for bindings whose host reports one. By name, since the numbers
/// differ between platforms. `None` for a name that is not in the table.
#[doc(hidden)]
pub fn from_errno_name(name: &str) -> Option<IoError> {
    let (kind, text) = match name {
        "ENOENT" => (ErrorKind::NotFound, "No such file or directory"),
        "EEXIST" => (ErrorKind::AlreadyExists, "File exists"),
        "EACCES" => (ErrorKind::PermissionDenied, "Permission denied"),
        "EPERM" => (ErrorKind::PermissionDenied, "Operation not permitted"),
        "EISDIR" => (ErrorKind::IsADirectory, "Is a directory"),
        "ENOTDIR" => (ErrorKind::NotADirectory, "Not a directory"),
        "ENOTEMPTY" => (ErrorKind::DirectoryNotEmpty, "Directory not empty"),
        "EXDEV" => (ErrorKind::CrossesDevices, "Invalid cross-device link"),
        "EROFS" => (ErrorKind::ReadOnlyFilesystem, "Read-only file system"),
        "EFBIG" => (ErrorKind::FileTooLarge, "File too large"),
        "ENOSPC" => (ErrorKind::StorageFull, "No space left on device"),
        "EDQUOT" => (ErrorKind::QuotaExceeded, "Disk quota exceeded"),
        "EINVAL" => (ErrorKind::InvalidInput, "Invalid argument"),
        "ETIMEDOUT" => (ErrorKind::TimedOut, "Connection timed out"),
        "EBUSY" => (ErrorKind::ResourceBusy, "Device or resource busy"),
        "ELOOP" => (ErrorKind::Other, "Too many levels of symbolic links"),
        "ENAMETOOLONG" => (ErrorKind::InvalidInput, "File name too long"),
        "ENOSYS" => (ErrorKind::Unsupported, "Function not implemented"),
        "ENOTSUP" | "EOPNOTSUPP" => (ErrorKind::Unsupported, "Operation not supported"),
        "EIO" => (ErrorKind::Other, "Input/output error"),
        _ => return None,
    };
    Some(IoError::new(kind, text))
}

/// The errno name of `error`, for bindings that give one to their host.
/// `None` for a kind without one of its own.
#[doc(hidden)]
pub fn errno_name(error: &IoError) -> Option<&'static str> {
    Some(match error.kind() {
        ErrorKind::NotFound => "ENOENT",
        ErrorKind::AlreadyExists => "EEXIST",
        ErrorKind::PermissionDenied => "EACCES",
        ErrorKind::IsADirectory => "EISDIR",
        ErrorKind::NotADirectory => "ENOTDIR",
        ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
        ErrorKind::CrossesDevices => "EXDEV",
        ErrorKind::ReadOnlyFilesystem => "EROFS",
        ErrorKind::FileTooLarge => "EFBIG",
        ErrorKind::StorageFull => "ENOSPC",
        ErrorKind::QuotaExceeded => "EDQUOT",
        ErrorKind::InvalidInput => "EINVAL",
        ErrorKind::TimedOut => "ETIMEDOUT",
        ErrorKind::ResourceBusy => "EBUSY",
        ErrorKind::Unsupported => "ENOTSUP",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_kinds_lead_back_to_the_kind() {
        for name in [
            "ENOENT",
            "EEXIST",
            "EACCES",
            "EISDIR",
            "ENOTDIR",
            "ENOTEMPTY",
            "EXDEV",
            "EROFS",
            "EFBIG",
            "ENOSPC",
            "EDQUOT",
            "EINVAL",
            "ETIMEDOUT",
            "EBUSY",
            "ENOTSUP",
        ] {
            let error = from_errno_name(name).expect(name);
            assert_eq!(errno_name(&error), Some(name));
        }
        assert!(from_errno_name("EWHATEVER").is_none());
        assert_eq!(errno_name(&IoError::other("x")), None);
    }
}
