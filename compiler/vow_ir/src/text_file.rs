//! Shared implementation of the filesystem intrinsics. The first tuple
//! element selects an FsError in std/fs.vow. On success the second contains
//! file content. InvalidPath carries the offending operand, and Other
//! carries its original OS message.
use std::fs::{self, OpenOptions};
use std::io::{self, Write};

pub fn execute(op: i64, path: &str, text: &[u8]) -> (i64, String) {
    if path.is_empty() || path.contains('\0') {
        return (7, path.to_owned());
    }
    let result = match op {
        0 => fs::read_to_string(path),
        1 => fs::write(path, text).map(|()| String::new()),
        2 => OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| file.write_all(text))
            .map(|()| String::new()),
        3 => {
            let destination = std::str::from_utf8(text).expect("Vow Str is UTF-8");
            if destination.is_empty() || destination.contains('\0') {
                return (7, destination.to_owned());
            }
            fs::rename(path, destination).map(|()| String::new())
        }
        _ => unreachable!("unknown filesystem operation"),
    };
    result.map(|value| (0, value)).unwrap_or_else(|error| {
        if op == 0 && error.kind() == io::ErrorKind::InvalidData {
            (8, String::new())
        } else {
            failure(path, error)
        }
    })
}

pub fn execute_bytes(write: bool, path: &str, data: &[u8]) -> (i64, Vec<u8>) {
    if path.is_empty() || path.contains('\0') {
        return (7, path.as_bytes().to_vec());
    }
    let result = if write {
        fs::write(path, data).map(|()| Vec::new())
    } else {
        fs::read(path)
    };
    result.map(|value| (0, value)).unwrap_or_else(|error| {
        let (status, message) = failure(path, error);
        (status, message.into_bytes())
    })
}

fn failure(path: &str, error: io::Error) -> (i64, String) {
    use io::ErrorKind::*;
    let code = match error.kind() {
        NotFound => 1,
        PermissionDenied => 2,
        AlreadyExists => 3,
        NotADirectory => 4,
        IsADirectory => 5,
        DirectoryNotEmpty => 6,
        InvalidInput => 7,
        _ => return (9, error.to_string()),
    };
    (
        code,
        if code == 7 {
            path.to_owned()
        } else {
            String::new()
        },
    )
}
