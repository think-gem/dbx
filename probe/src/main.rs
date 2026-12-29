//! Throwaway probe: runs, on Windows, exactly the calls `folder.rs` uses to turn
//! an opened descriptor into a path, and checks the normalization the hand-off
//! test applies. The dbx test binary cannot start on a stock runner
//! (STATUS_ENTRYPOINT_NOT_FOUND from an unrelated DLL), so the same code is
//! exercised here with no dependency besides `windows-sys`.

#![cfg(windows)]

use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    NtCreateFile, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
};
use windows_sys::Win32::Foundation::{HANDLE, UNICODE_STRING};
use windows_sys::Win32::Storage::FileSystem::{
    GetFinalPathNameByHandleW, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, SYNCHRONIZE,
    VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

/// Mirrors `folder.rs::open_dir_handle` on Windows.
fn open_dir(path: &Path) -> std::fs::File {
    OpenOptions::new()
        .read(true)
        .access_mode(FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(0x0200_0000)
        .open(path)
        .expect("open directory")
}

/// Mirrors `folder.rs::nt_open_child`.
fn nt_open_child(parent: &std::fs::File, name: &str) -> std::fs::File {
    const OBJ_CASE_INSENSITIVE: u32 = 0x40;
    let wide: Vec<u16> = name.encode_utf16().collect();
    let mut object_name = UNICODE_STRING {
        Length: (wide.len() * 2) as u16,
        MaximumLength: (wide.len() * 2) as u16,
        Buffer: wide.as_ptr() as *mut u16,
    };
    let mut attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle() as HANDLE,
        ObjectName: &mut object_name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    let mut handle: HANDLE = std::ptr::null_mut();
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE | DELETE,
            &mut attributes,
            &mut status_block,
            std::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    };
    assert!(status >= 0, "NtCreateFile failed: {status:#010x}");
    unsafe { std::fs::File::from_raw_handle(handle as _) }
}

/// Mirrors `folder.rs::descriptor_path` on Windows.
fn descriptor_path(file: &std::fs::File) -> PathBuf {
    let mut buffer = vec![0u16; 512];
    loop {
        let written = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle() as _,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        };
        assert!(written != 0, "GetFinalPathNameByHandleW failed");
        if (written as usize) < buffer.len() {
            let path = String::from_utf16_lossy(&buffer[..written as usize]);
            let stripped = path.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}"));
            return PathBuf::from(
                stripped.unwrap_or_else(|| path.strip_prefix(r"\\?\").unwrap_or(&path).to_string()),
            );
        }
        buffer.resize(written as usize + 1, 0);
    }
}

/// Mirrors the normalization the hand-off test applies to both sides.
fn normalize(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    let stripped = text
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .unwrap_or_else(|| text.strip_prefix(r"\\?\").unwrap_or(&text).to_string());
    PathBuf::from(stripped)
}

fn main() {
    let dir = std::env::temp_dir().join("dbx-descriptor-probe");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create probe dir");
    std::fs::write(dir.join("doc.sql"), "select 1;").expect("write entry");

    let root = open_dir(&dir);
    let file = nt_open_child(&root, "doc.sql");
    let handed_off = descriptor_path(&file);
    let expected = dir.join("doc.sql");

    println!("descriptor   : {}", handed_off.display());
    println!("canonicalize : {}", std::fs::canonicalize(&expected).unwrap().display());
    println!("normalized   : {}", normalize(&handed_off).display());

    assert_eq!(normalize(&handed_off), normalize(&expected), "normalized paths must match");
    // Compare normalized forms: `temp_dir()` may hand back a short (8.3) name
    // while the descriptor path is the long form for the same entry.
    assert!(
        normalize(&handed_off).starts_with(normalize(&dir)),
        "the descriptor path must stay inside the grant"
    );

    // A nested entry exercises a longer relative name.
    std::fs::create_dir_all(dir.join("sub")).expect("create sub dir");
    std::fs::write(dir.join("sub").join("nested.sql"), "select 2;").expect("write nested entry");
    let nested_dir = open_dir(&dir.join("sub"));
    let nested = nt_open_child(&nested_dir, "nested.sql");
    assert_eq!(
        normalize(&descriptor_path(&nested)),
        normalize(&dir.join("sub").join("nested.sql")),
        "nested descriptor path must match"
    );

    println!("PASS: descriptor paths normalize to the opened entry");
}
