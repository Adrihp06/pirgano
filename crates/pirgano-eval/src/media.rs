//! Pair file and pipe runs against the same short user-supplied sample.
use super::*;

pub fn run(runner: &Runner, path: &Path, seconds: u16, report: &mut V) -> Result<()> {
    ensure!(
        (1..=900).contains(&seconds)
            && path.is_file()
            && path.metadata()?.len() <= 128 * 1024 * 1024,
        "use a local media sample of at most 128 MiB and 1 to 900 seconds"
    );
    let path = path.canonicalize()?;
    report["inputs"]["media"] = json!({"sha256":digest(&path)?,"seconds":seconds});
    for mode in ["file", "stdin", "auto"] {
        let start = Instant::now();
        let mut cmd = runner.command();
        cmd.arg("extract");
        if mode == "file" {
            cmd.arg("--media").arg(&path);
        } else {
            cmd.arg("-").arg("--duration").arg(seconds.to_string());
            if mode == "stdin" {
                cmd.args(["--media-source", "stdin"]);
            }
        }
        let input = if mode == "file" {
            None
        } else {
            Some(Box::new(fs::File::open(&path)?) as Box<dyn std::io::Read + Send>)
        };
        let out = runner.bounded(cmd.args(["--frames", mode]), input, 180)?;
        ensure!(out.status.success(), "media {mode} failed");
        let doc: V = serde_json::from_slice(&out.stdout)?;
        let rows = doc["frames"].as_array().context("missing frames")?;
        ensure!(
            !rows.is_empty() && rows.len() <= 8,
            "unexpected sample count"
        );
        let mut frames = vec![];
        for frame in rows {
            let file = runner
                .home
                .path()
                .join(frame["path"].as_str().context("missing frame path")?)
                .canonicalize()?;
            ensure!(
                file.starts_with(runner.home.path().join(mode)) && file.is_file(),
                "frame outside output directory"
            );
            let digest = digest(&file)?;
            ensure!(
                frame["sha256"] == digest
                    && frame["start_ms"].is_u64()
                    && frame["score"].is_number(),
                "invalid frame metadata"
            );
            frames
                .push(json!({"sha256":digest,"start_ms":frame["start_ms"],"score":frame["score"]}));
        }
        let id = format!("media/{mode}");
        report["cases"][&id] = json!({"frames":frames,"sampling":doc["sampling"],"branches":doc["branches"],"warnings":doc["warnings"],"origin":doc["origin"]});
        report["elapsed_ms"][id] = json!(start.elapsed().as_millis());
    }
    Ok(())
}
