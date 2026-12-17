//! Check the exact release set on the Linux publisher. Uses the runner's unzip and sha256sum.
use std::{
    env, fs,
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

fn require(ok: bool, what: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(what))
    }
}
fn digest(p: &Path) -> io::Result<String> {
    let out = Command::new("sha256sum").arg(p).output()?;
    require(out.status.success(), "sha256sum failed")?;
    let hash = out
        .stdout
        .get(..64)
        .ok_or_else(|| io::Error::other("no digest"))?;
    require(hash.iter().all(u8::is_ascii_hexdigit), "invalid digest")?;
    Ok(String::from_utf8_lossy(hash).into_owned())
}

// Each matrix entry builds one architecture. Check the header independently
// of the filename so two consistently mislabeled artifacts cannot pass.
fn binary_platform(mut binary: impl Read + Seek) -> io::Result<&'static str> {
    let mut h = [0; 64];
    binary.read_exact(&mut h)?;
    let target = if h.starts_with(b"\x7fELF\x02\x01") {
        // Little-endian ELF64, executable or PIE.
        match (
            u16::from_le_bytes([h[16], h[17]]),
            u16::from_le_bytes([h[18], h[19]]),
        ) {
            (2 | 3, 62) => Some("linux-x64"),
            (2 | 3, 183) => Some("linux-arm64"),
            _ => None,
        }
    } else if h.starts_with(b"\xcf\xfa\xed\xfe") && h[12..16] == 2u32.to_le_bytes() {
        // Mach-O 64, MH_EXECUTE.
        match u32::from_le_bytes(h[4..8].try_into().unwrap()) {
            0x01000007 => Some("darwin-x64"),
            0x0100000c => Some("darwin-arm64"),
            _ => None,
        }
    } else if h.starts_with(b"MZ") {
        let pos = u32::from_le_bytes(h[60..64].try_into().unwrap());
        binary.seek(SeekFrom::Start(pos.into()))?;
        let mut pe = [0; 6];
        binary.read_exact(&mut pe)?;
        (pe == *b"PE\0\0\x64\x86").then_some("win32-x64")
    } else {
        None
    };
    target.ok_or_else(|| io::Error::other("unexpected executable format or architecture"))
}

fn wheel_tag<'a>(name: &'a str, version: &str, platform: &str) -> io::Result<&'a str> {
    let tag = name
        .strip_prefix(&format!("pirgano_search-{version}-"))
        .and_then(|s| s.strip_suffix(".whl"))
        .ok_or_else(|| io::Error::other("wrong package name or version"))?;
    let target = tag.strip_prefix("py3-none-").unwrap_or_default();
    let matches_target = match platform {
        "linux-x64" => target == "manylinux_2_28_x86_64",
        "linux-arm64" => target == "manylinux_2_28_aarch64",
        "win32-x64" => target == "win_amd64",
        "darwin-x64" | "darwin-arm64" => {
            let arch = if platform == "darwin-x64" {
                "_x86_64"
            } else {
                "_arm64"
            };
            target
                .strip_prefix("macosx_")
                .and_then(|s| s.strip_suffix(arch))
                .and_then(|s| s.split_once('_'))
                .is_some_and(|(major, minor)| {
                    major.parse::<u16>().is_ok() && minor.parse::<u16>().is_ok()
                })
        }
        _ => false,
    };
    require(matches_target, "wrong wheel platform tag")?;
    Ok(tag)
}

fn check_wheel(
    wheel: &Path,
    version: &str,
    tag: &str,
    name: &str,
    binary: &Path,
) -> io::Result<()> {
    let listing = Command::new("unzip").arg("-Z1").arg(wheel).output()?;
    require(listing.status.success(), "unreadable wheel")?;
    let files = String::from_utf8_lossy(&listing.stdout);
    let base = format!("pirgano_search-{version}");
    let script = format!("{base}.data/scripts/{name}");
    let scripts = files
        .lines()
        .filter(|s| s.contains(".data/scripts/") && !s.ends_with('/'));
    require(
        scripts.eq([script.as_str()]),
        "missing, unexpected or duplicate wheel script",
    )?;
    let info = format!("{base}.dist-info/WHEEL");
    require(
        files.lines().filter(|s| *s == info).count() == 1,
        "missing or duplicate wheel metadata",
    )?;
    let metadata = Command::new("unzip")
        .arg("-p")
        .arg(wheel)
        .arg(&info)
        .output()?;
    let contents = String::from_utf8_lossy(&metadata.stdout);
    let tags = contents
        .lines()
        .filter_map(|line| line.strip_prefix("Tag: "));
    require(
        metadata.status.success() && tags.eq([tag]),
        "embedded wheel tag mismatch",
    )?;
    let mut child = Command::new("unzip")
        .arg("-p")
        .arg(wheel)
        .arg(&script)
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stream = child.stdout.take().unwrap();
    let mut expected = fs::File::open(binary)?;
    let mut left = [0; 65536];
    let mut right = [0; 65536];
    let mut compare = || -> io::Result<()> {
        loop {
            let n = stream.read(&mut left)?;
            if n == 0 {
                return require(expected.read(&mut right)? == 0, "truncated wheel script");
            }
            expected.read_exact(&mut right[..n])?;
            require(left[..n] == right[..n], "wheel binary mismatch")?;
        }
    };
    let result = compare();
    drop(stream);
    let status = child.wait()?;
    result?;
    require(status.success(), "unzip failed")
}
fn check_manifest(manifest: &str, expected: [(&str, &str); 2]) -> io::Result<()> {
    // sha256sum uses a space for text mode and '*' for binary mode (Git Bash).
    require(
        manifest.lines().count() == expected.len()
            && expected.iter().all(|&(hash, name)| {
                manifest.lines().any(|line| {
                    line.strip_prefix(hash)
                        .and_then(|rest| rest.strip_prefix(' '))
                        .and_then(|rest| rest.strip_prefix([' ', '*']))
                        == Some(name)
                })
            }),
        "invalid manifest",
    )
}

fn main() -> io::Result<()> {
    let version = env::args()
        .nth(1)
        .ok_or_else(|| io::Error::other("version required"))?;
    for platform in [
        "linux-x64",
        "linux-arm64",
        "darwin-x64",
        "darwin-arm64",
        "win32-x64",
    ] {
        let dir = Path::new("wheels").join(format!("dist-{platform}"));
        let mut wheels = vec![];
        for entry in fs::read_dir(&dir)? {
            let filename = entry?
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("invalid artifact name"))?;
            if filename.ends_with(".whl") {
                wheels.push(filename);
            }
        }
        require(wheels.len() == 1, "wrong wheel count")?;
        let tag = wheel_tag(&wheels[0], &version, platform)?;
        let wheel = dir.join(&wheels[0]);
        let raw = format!("pirgano-{platform}");
        let binary = dir.join(&raw);
        require(
            binary_platform(fs::File::open(&binary)?)? == platform,
            "binary platform mismatch",
        )?;
        let hash = digest(&binary)?;
        let manifest = fs::read_to_string(dir.join("SHA256SUMS"))?;
        check_manifest(&manifest, [(&hash, &raw), (&digest(&wheel)?, &wheels[0])])?;
        let name = if platform.starts_with("win32") {
            "pirgano.exe"
        } else {
            "pirgano"
        };
        check_wheel(&wheel, &version, tag, name, &binary)?;
        let bins = Path::new("bins").join(platform);
        fs::create_dir_all(&bins)?;
        let dest = bins.join(name);
        fs::copy(&binary, &dest)?;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))?;
        fs::write(
            bins.join(format!("{name}.sha256")),
            format!("{hash}  {name}\n"),
        )?;
        fs::create_dir_all("dist")?;
        let out = Path::new("dist").join(&wheels[0]);
        require(!out.exists(), "duplicate wheel name")?;
        fs::copy(wheel, out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn manifest_accepts_both_checksum_modes_and_requires_exact_entries() {
        let expected = [("ab", "pirgano-win32-x64"), ("cd", "package.whl")];
        for marker in [" ", "*"] {
            let valid = format!("cd {marker}package.whl\r\nab {marker}pirgano-win32-x64\r\n");
            check_manifest(&valid, expected).unwrap();
        }
        for invalid in [
            "cd *package.whl\nab *other",
            "cd *package.whl\nef *pirgano-win32-x64",
            "cd *package.whl\nab ?pirgano-win32-x64",
            "cd *package.whl\ncd  package.whl",
            "cd *package.whl\nab  pirgano-win32-x64\ncd *package.whl",
        ] {
            assert!(check_manifest(invalid, expected).is_err());
        }
    }

    #[test]
    fn wheel_names_must_match_exactly_one_target_and_version() {
        let tags = [
            ("linux-x64", "manylinux_2_28_x86_64"),
            ("linux-arm64", "manylinux_2_28_aarch64"),
            ("darwin-x64", "macosx_10_12_x86_64"),
            ("darwin-arm64", "macosx_11_0_arm64"),
            ("win32-x64", "win_amd64"),
        ];
        for (platform, tag) in tags {
            let name = format!("pirgano_search-0.2.3-py3-none-{tag}.whl");
            for (other, _) in tags {
                assert_eq!(wheel_tag(&name, "0.2.3", other).is_ok(), other == platform);
            }
            assert!(wheel_tag(&name, "0.2.2", platform).is_err());
        }
        assert!(
            wheel_tag(
                "pirgano_search-0.2.3-py3-none-macosx_fake_arm64.whl",
                "0.2.3",
                "darwin-arm64"
            )
            .is_err()
        );
    }

    #[test]
    fn binary_checks_detect_swapped_or_incomplete_artifacts() {
        let mut h = [0u8; 70];
        h[..6].copy_from_slice(b"\x7fELF\x02\x01");
        h[16] = 3;
        h[18] = 62;
        assert_eq!(binary_platform(Cursor::new(h)).unwrap(), "linux-x64");
        h[18] = 183;
        assert_eq!(binary_platform(Cursor::new(h)).unwrap(), "linux-arm64");
        h[18] = 40;
        assert!(binary_platform(Cursor::new(h)).is_err());
        h[..8].copy_from_slice(b"\xcf\xfa\xed\xfe\x07\0\0\x01");
        h[12] = 2;
        assert_eq!(binary_platform(Cursor::new(h)).unwrap(), "darwin-x64");
        h[4] = 12;
        assert_eq!(binary_platform(Cursor::new(h)).unwrap(), "darwin-arm64");
        h[..2].copy_from_slice(b"MZ");
        h[60] = 64;
        h[64..].copy_from_slice(b"PE\0\0\x64\x86");
        assert_eq!(binary_platform(Cursor::new(h)).unwrap(), "win32-x64");
        h[68] = 12;
        assert!(binary_platform(Cursor::new(h)).is_err());
        assert!(binary_platform(Cursor::new(&h[..65])).is_err());
        assert!(binary_platform(Cursor::new([])).is_err());
    }

    #[test]
    fn wheel_checks_the_embedded_tag_and_exactly_one_complete_script() -> io::Result<()> {
        let out = Command::new("mktemp").arg("-d").output()?;
        require(out.status.success(), "temporary test directory")?;
        let dir = std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        let _cleanup = Cleanup(&dir);
        struct Cleanup<'a>(&'a Path);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(self.0);
            }
        }
        let meta = "pirgano_search-0.2.3.dist-info/WHEEL";
        let script = "pirgano_search-0.2.3.data/scripts/pirgano";
        let extra = "pirgano_search-0.2.3.data/scripts/helper";
        for entry in [meta, script] {
            fs::create_dir_all(dir.join(entry).parent().unwrap())?;
        }
        let raw = dir.join("installed");
        let tag = "py3-none-manylinux_2_28_x86_64";
        // Cross a read-buffer boundary even if the script compresses well.
        let mut bytes = vec![b'x'; 65_543];
        fs::write(&raw, &bytes)?;
        fs::write(dir.join(meta), format!("Tag: {tag}\n"))?;
        fs::write(dir.join(script), &bytes)?;
        let wheel = dir.join("test.whl");
        let build = |entries: &[&str]| -> io::Result<()> {
            if wheel.try_exists()? {
                fs::remove_file(&wheel)?;
            }
            let status = Command::new("zip")
                .current_dir(&dir)
                .arg("-q")
                .arg(&wheel)
                .args(entries)
                .status()?;
            require(status.success(), "make wheel fixture")
        };
        let verify = || check_wheel(&wheel, "0.2.3", tag, "pirgano", &raw);
        build(&[script, meta])?;
        verify()?;
        bytes[65_542] = b'y';
        fs::write(&raw, &bytes)?;
        assert!(verify().is_err());
        fs::write(&raw, &bytes[..1024])?;
        assert!(verify().is_err());
        fs::copy(dir.join(script), &raw)?;
        fs::write(dir.join(extra), b"another executable")?;
        build(&[script, extra, meta])?;
        assert!(verify().is_err());
        fs::write(dir.join(meta), "Tag: py3-none-win_amd64\n")?;
        build(&[script, meta])?;
        assert!(verify().is_err());
        Ok(())
    }
}
