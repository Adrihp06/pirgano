use crate::cli::Options;
use crate::control::check_control;
use crate::error::{Failure, Result};
use crate::util::py_repr_str;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::Read;
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

fn has_url_scheme(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let mut i = 1;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'+' | b'.' | b'-'))
    {
        i += 1;
    }
    i >= 2 && bytes[i..].starts_with(b"://")
}

fn strerror(errno: i32) -> String {
    unsafe {
        let ptr = libc::strerror(errno);
        if ptr.is_null() {
            return format!("Errno {errno}");
        }
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

fn path_denied_open(path: &str, errno: i32) -> Failure {
    Failure::new(
        "path_denied",
        format!("cannot open {}: {}", py_repr_str(path), strerror(errno)),
    )
}

fn path_denied_message(path: &str, reason: &str) -> Failure {
    Failure::new(
        "path_denied",
        format!("cannot open {}: {reason}", py_repr_str(path)),
    )
}

fn cstring(bytes: &[u8]) -> std::result::Result<CString, i32> {
    CString::new(bytes).map_err(|_| libc::EINVAL)
}

fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if let Some(last) = parts.last()
                && *last != ".."
            {
                parts.pop();
                continue;
            }
            if !absolute {
                parts.push("..");
            }
        } else {
            parts.push(part);
        }
    }
    let joined = parts.join("/");
    if absolute {
        if joined.is_empty() {
            "/".to_string()
        } else {
            format!("/{joined}")
        }
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

fn abspath(path: &str) -> String {
    if path.starts_with('/') {
        normpath(path)
    } else {
        let cwd = std::env::current_dir()
            .map(|p| String::from_utf8_lossy(p.as_os_str().as_bytes()).into_owned())
            .unwrap_or_else(|_| "/".to_string());
        let cwd_path = Path::new(&cwd);
        let joined_bytes = if path.is_empty() {
            cwd_path.as_os_str().as_bytes().to_vec()
        } else {
            let mut b = cwd_path.as_os_str().as_bytes().to_vec();
            if !b.ends_with(b"/") {
                b.push(b'/');
            }
            b.extend_from_slice(path.as_bytes());
            b
        };
        let joined = String::from_utf8_lossy(&joined_bytes).into_owned();
        normpath(&joined)
    }
}

fn realpath(path: &str) -> String {
    let candidate = if path.is_empty() { "." } else { path };
    match std::fs::canonicalize(candidate) {
        Ok(p) => String::from_utf8_lossy(p.as_os_str().as_bytes()).into_owned(),
        Err(_) => abspath(path),
    }
}

enum OpenFailure {
    Rule(Failure),
    Os(i32),
}

fn open_beneath(
    root: &str,
    path: &str,
    flags: libc::c_int,
) -> std::result::Result<libc::c_int, OpenFailure> {
    let real_root = realpath(root);
    let mut parts: Vec<String> = Vec::new();
    if path.split('/').any(|p| p == "..") {
        return Err(OpenFailure::Rule(Failure::new(
            "path_denied",
            "'..' is not allowed with --root",
        )));
    }
    if path.starts_with('/') {
        let mut found = false;
        for base in [real_root.clone(), abspath(root)] {
            let prefix = format!("{}/", base.trim_end_matches('/'));
            if let Some(rest) = path.strip_prefix(&prefix) {
                parts = rest.split('/').map(|s| s.to_string()).collect();
                found = true;
                break;
            }
        }
        if !found {
            return Err(OpenFailure::Rule(Failure::new(
                "path_denied",
                "path is outside --root",
            )));
        }
    } else {
        parts = path.split('/').map(|s| s.to_string()).collect();
    }
    parts.retain(|p| !p.is_empty() && p != ".");
    if parts.is_empty() {
        return Err(OpenFailure::Rule(Failure::new(
            "path_denied",
            "path does not name a file",
        )));
    }
    if real_root.as_bytes().contains(&0) {
        return Err(OpenFailure::Os(libc::EINVAL));
    }
    let root_c = cstring(real_root.as_bytes()).map_err(|_| OpenFailure::Os(libc::EINVAL))?;
    let current = unsafe {
        libc::open(
            root_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if current < 0 {
        return Err(OpenFailure::Os(unsafe { *libc::__errno_location() }));
    }
    let mut current = current;
    for part in &parts[..parts.len() - 1] {
        if part.as_bytes().contains(&0) {
            unsafe { libc::close(current) };
            return Err(OpenFailure::Os(libc::EINVAL));
        }
        let part_c = cstring(part.as_bytes()).map_err(|_| {
            unsafe { libc::close(current) };
            OpenFailure::Os(libc::EINVAL)
        })?;
        let step = unsafe {
            libc::openat(
                current,
                part_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            )
        };
        let err = if step < 0 {
            Some(unsafe { *libc::__errno_location() })
        } else {
            None
        };
        unsafe { libc::close(current) };
        if let Some(errno) = err {
            return Err(OpenFailure::Os(errno));
        }
        current = step;
    }
    let last = &parts[parts.len() - 1];
    if last.as_bytes().contains(&0) {
        unsafe { libc::close(current) };
        return Err(OpenFailure::Os(libc::EINVAL));
    }
    let last_c = cstring(last.as_bytes()).map_err(|_| {
        unsafe { libc::close(current) };
        OpenFailure::Os(libc::EINVAL)
    })?;
    let fd = unsafe { libc::openat(current, last_c.as_ptr(), flags | libc::O_NOFOLLOW) };
    let err = if fd < 0 {
        Some(unsafe { *libc::__errno_location() })
    } else {
        None
    };
    unsafe { libc::close(current) };
    match err {
        Some(errno) => Err(OpenFailure::Os(errno)),
        None => Ok(fd),
    }
}

fn open_raw(path: &str, opts: &Options) -> Result<(File, u64)> {
    check_control()?;
    if has_url_scheme(path) {
        return Err(Failure::new(
            "path_denied",
            "only local file paths are accepted",
        ));
    }
    let flags = libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC;
    let fd = match &opts.root {
        None => {
            if path.as_bytes().contains(&0) {
                return Err(path_denied_message(path, "embedded null byte"));
            }
            let path_c = cstring(path.as_bytes())
                .map_err(|_| path_denied_message(path, "embedded null byte"))?;
            let fd = unsafe { libc::open(path_c.as_ptr(), flags) };
            if fd < 0 {
                let errno = unsafe { *libc::__errno_location() };
                return Err(path_denied_open(path, errno));
            }
            fd
        }
        Some(root) => match open_beneath(root, path, flags) {
            Ok(fd) => fd,
            Err(OpenFailure::Rule(f)) => return Err(f),
            Err(OpenFailure::Os(errno)) => {
                if errno == libc::EINVAL {
                    return Err(path_denied_message(path, "embedded null byte"));
                }
                return Err(path_denied_open(path, errno));
            }
        },
    };
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    let stat_result = unsafe { libc::fstat(fd, &mut info) };
    if stat_result < 0 {
        let errno = unsafe { *libc::__errno_location() };
        unsafe { libc::close(fd) };
        return Err(path_denied_open(path, errno));
    }
    if (info.st_mode & libc::S_IFMT) != libc::S_IFREG {
        unsafe { libc::close(fd) };
        return Err(Failure::new("path_denied", "input is not a regular file"));
    }
    let size = if info.st_size < 0 {
        0
    } else {
        info.st_size as u64
    };
    if size > opts.max_input_bytes {
        unsafe { libc::close(fd) };
        return Err(Failure::limit(format!(
            "input is larger than {} bytes",
            opts.max_input_bytes
        )));
    }
    let file = unsafe { File::from_raw_fd(fd) };
    Ok((file, size))
}

pub fn read_all(path: &str, opts: &Options) -> Result<Vec<u8>> {
    let (file, _) = open_raw(path, opts)?;
    read_bounded(file, opts.max_input_bytes)
}

pub fn read_bounded(mut file: File, max_input_bytes: u64) -> Result<Vec<u8>> {
    let limit = max_input_bytes.saturating_add(1);
    let mut data = Vec::new();
    let mut handle = file.by_ref().take(limit);
    let mut buf = [0u8; 65536];
    loop {
        check_control()?;
        match handle.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(Failure::tool_failed_code(
                    "internal_error",
                    format!("OSError: {err}"),
                ));
            }
        }
    }
    if data.len() as u64 > max_input_bytes {
        return Err(Failure::limit(format!(
            "input is larger than {max_input_bytes} bytes"
        )));
    }
    Ok(data)
}

pub fn read_whole(path: &str, opts: &Options) -> Result<Vec<u8>> {
    let (file, _) = open_raw(path, opts)?;
    read_bounded(file, opts.max_input_bytes)
}
