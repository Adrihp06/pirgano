//! `pirgano setup`: store the free provider keys in the secrets dir (one file each, mode 0600).
//! Interactive by default; `--ourrs-key` / `--bluesky` set them without prompts.

use anyhow::{Context, Result, bail};
use pirgano_core::PirganoConfig;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

pub struct SetupArgs {
    pub ourrs_key: Option<String>,
    /// `handle:app-password`
    pub bluesky: Option<String>,
    pub non_interactive: bool,
}

/// Writes one secret file with owner-only permissions.
pub fn write_secret(dir: &Path, file: &str, value: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).ok();
    }
    let path = dir.join(file);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&path)
        .with_context(|| format!("writing {}", path.display()))?;
    f.write_all(value.trim().as_bytes())?;
    f.write_all(b"\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(path)
}

fn ask(prompt: &str) -> Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

pub fn run(args: SetupArgs) -> Result<()> {
    let dir = PirganoConfig::secrets_dir().context("no config directory on this system")?;
    let interactive = !args.non_interactive && std::io::stdin().is_terminal();
    let has = |f: &str| dir.join(f).exists();

    let ourrs = match args.ourrs_key {
        Some(k) => Some(k),
        None if interactive => {
            println!(
                "OURRS (European Open Web Index) is Pirgano's main web source. The key is free:"
            );
            println!("  sign up at https://ourrs.eu and copy your API key.");
            let current = if has("ourrs.key") {
                " (Enter keeps the current one)"
            } else {
                " (Enter skips)"
            };
            Some(ask(&format!("OURRS API key{current}: "))?).filter(|k| !k.is_empty())
        }
        None => None,
    };
    if let Some(k) = ourrs {
        let p = write_secret(&dir, "ourrs.key", &k)?;
        println!("saved {}", p.display());
    }

    let bluesky = match args.bluesky {
        Some(v) => Some(v),
        None if interactive => {
            println!();
            println!(
                "Optional: Bluesky adds news and the articles people link. Free app password:"
            );
            println!("  https://bsky.app/settings/app-passwords");
            let handle = ask("Bluesky handle, e.g. you.bsky.social (Enter skips): ")?;
            if handle.is_empty() {
                None
            } else {
                let pw = ask("App password: ")?;
                (!pw.is_empty()).then(|| format!("{handle}:{pw}"))
            }
        }
        None => None,
    };
    if let Some(v) = bluesky {
        if !v.contains(':') {
            bail!("--bluesky expects handle:app-password");
        }
        let p = write_secret(&dir, "bluesky.key", &v)?;
        println!("saved {}", p.display());
    }

    if !interactive && !has("ourrs.key") {
        println!(
            "No OURRS key yet: run `pirgano setup` in a terminal, or `pirgano setup --ourrs-key KEY`."
        );
    }
    println!();
    println!(
        "Check what is on with `pirgano config`; connect an agent with `pirgano install <agent>`."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_private() {
        let dir = std::env::temp_dir().join(format!("pirgano-setup-test-{}", std::process::id()));
        let p = write_secret(&dir, "ourrs.key", " abc \n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "abc\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
