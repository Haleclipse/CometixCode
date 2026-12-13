use super::super::SugarPath;
use super::test_utils::assert_eq_str;
#[cfg(target_family = "windows")]
use super::test_utils::pb;
use std::path::PathBuf;
#[cfg(any(target_family = "unix", target_family = "windows"))]
use std::{borrow::Cow, path::Path};

fn get_cwd() -> PathBuf {
    std::env::current_dir().unwrap()
}

#[cfg(target_family = "unix")]
#[test]
fn unix() {
    assert_eq_str!("/var/lib/../file/".absolutize(), "/var/file");
    assert_eq!("a/b/c/../../..".absolutize(), get_cwd());
    assert_eq!(".".absolutize(), get_cwd());
    assert_eq!("".absolutize(), get_cwd());
    assert_eq!("a".absolutize(), get_cwd().join("a"));
    assert_eq_str!("/absolute/".absolutize(), "/absolute");
    assert_eq_str!(
        "/foo/tmp.3/../tmp.3/cycles/root.js".absolutize(),
        "/foo/tmp.3/cycles/root.js"
    );
    assert_eq_str!("/../file/".absolutize(), "/file");
}

#[cfg(target_family = "windows")]
#[test]
fn windows() {
    assert_eq!(".".absolutize(), get_cwd());
    assert_eq!("".absolutize(), get_cwd());
    // Fixed Node win32.resolve oracle: ambient per-drive state is covered separately.
    for (input, expected) in [
        ("c:../a", r"c:\base\a"),
        ("c:./a", r"c:\base\deep\a"),
        ("../a", r"C:\base\a"),
        ("./a", r"C:\base\deep\a"),
    ] {
        assert_eq_str!(input.absolutize_with(r"C:\base\deep"), expected);
    }
    assert_eq!("a".absolutize(), get_cwd().join("a"));

    assert_eq_str!("c:/ignore".absolutize(), "c:\\ignore");
    assert_eq_str!("c:\\some\\file".absolutize(), "c:\\some\\file");
    assert_eq!(
        "some/dir//".absolutize(),
        get_cwd().join("some").join("dir")
    );
    assert_eq_str!(
        "//server/share/../relative\\".absolutize(),
        "\\\\server\\share\\relative"
    );
    {
        let mut right = get_cwd();
        right.pop();
        right = right.join(pb!("tmp.3\\cycles\\root.js"));
        assert_eq!("..\\tmp.3\\cycles\\root.js".absolutize(), right);
    }
}
