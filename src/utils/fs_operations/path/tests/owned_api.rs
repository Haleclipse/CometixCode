use std::path::{Path, PathBuf};

use super::super::{SugarPath, SugarPathBuf};

fn buffer_identity(path: &PathBuf) -> (*const u8, usize) {
    (
        path.as_os_str().as_encoded_bytes().as_ptr(),
        path.capacity(),
    )
}

fn owned_path_with_capacity(path: &str) -> PathBuf {
    let mut owned = PathBuf::with_capacity(256);
    owned.push(path);
    owned
}

#[cfg(target_family = "unix")]
#[test]
fn owned_apis_preserve_and_replace_invalid_unix_encoding() {
    use std::{
        ffi::OsString,
        os::unix::ffi::{OsStrExt, OsStringExt},
    };

    let input = PathBuf::from(OsString::from_vec(b"dir/invalid-\x80/./file".to_vec()));
    let normalized = input.clone().into_normalized();
    assert_eq!(normalized.as_os_str().as_bytes(), b"dir/invalid-\x80/file");
    let returned = input
        .clone()
        .try_into_slash()
        .expect_err("invalid Unix encoding must be returned unchanged");
    assert_eq!(
        returned.as_os_str().as_bytes(),
        input.as_os_str().as_bytes()
    );
    assert_eq!(input.into_slash_lossy(), "dir/invalid-\u{fffd}/./file");
}

#[cfg(target_family = "windows")]
#[test]
fn owned_apis_preserve_and_replace_invalid_windows_encoding() {
    use std::{
        ffi::OsString,
        os::windows::ffi::{OsStrExt, OsStringExt},
    };

    let mut input_wide: Vec<u16> = r"C:\workspace\invalid-".encode_utf16().collect();
    input_wide.push(0xd800);
    input_wide.extend(r"\.\file".encode_utf16());
    let input = PathBuf::from(OsString::from_wide(&input_wide));

    let mut expected_wide: Vec<u16> = r"C:\workspace\invalid-".encode_utf16().collect();
    expected_wide.push(0xd800);
    expected_wide.extend(r"\file".encode_utf16());
    assert_eq!(
        input
            .clone()
            .into_normalized()
            .as_os_str()
            .encode_wide()
            .collect::<Vec<_>>(),
        expected_wide,
    );
    let returned = input
        .clone()
        .try_into_slash()
        .expect_err("invalid Windows encoding must be returned unchanged");
    assert_eq!(
        returned.as_os_str().encode_wide().collect::<Vec<_>>(),
        input_wide
    );
    assert_eq!(
        input.into_slash_lossy(),
        "C:/workspace/invalid-\u{fffd}/./file"
    );
}
