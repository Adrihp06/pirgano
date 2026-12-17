use super::*;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub const SIZE: usize = 96 * 54;
pub struct Samples {
    candidates: Vec<Frame>,
    last: HashMap<String, usize>,
    ocr: bool,
}
struct Frame {
    at: usize,
    png: PathBuf,
    score: f64,
    grid: Vec<f64>,
}

fn quality(p: &[u8]) -> Result<(f64, Vec<f64>)> {
    ensure!(p.len() == SIZE, "unexpected frame size");
    let mean = p.iter().map(|&x| x as f64).sum::<f64>() / SIZE as f64;
    let contrast = (p.iter().map(|&x| (x as f64 - mean).powi(2)).sum::<f64>() / SIZE as f64).sqrt();
    let clipped = p.iter().filter(|&&x| !(12..=243).contains(&x)).count() as f64 / SIZE as f64;
    let mut edges = 0;
    for row in 1..53 {
        for col in 1..95 {
            let i = row * 96 + col;
            edges += (4 * i32::from(p[i])
                - i32::from(p[i - 1])
                - i32::from(p[i + 1])
                - i32::from(p[i - 96])
                - i32::from(p[i + 96]))
            .abs()
        }
    }
    let mut grid = vec![];
    for row in (0..54).step_by(6) {
        for col in (0..96).step_by(8) {
            let sum: u32 = (row..row + 6)
                .map(|r| {
                    p[r * 96 + col..r * 96 + col + 8]
                        .iter()
                        .map(|&x| u32::from(x))
                        .sum::<u32>()
                })
                .sum();
            grid.push(sum as f64 / 48.);
        }
    }
    Ok((
        edges as f64 / (52. * 94.) * (contrast / 40.).min(1.) * (1. - clipped),
        grid,
    ))
}
pub fn export(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    let dest = dir.join(name);
    match fs::File::create_new(&dest) {
        Ok(mut f) => f.write_all(bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let m = dest.symlink_metadata()?;
            ensure!(
                m.is_file() && m.len() == bytes.len() as u64 && fs::read(&dest)? == bytes,
                "unsafe or different existing frame"
            );
        }
        Err(e) => return Err(e.into()),
    }
    Ok(dest)
}
impl Samples {
    pub fn new(ocr: bool) -> Self {
        Self {
            candidates: vec![],
            last: HashMap::new(),
            ocr,
        }
    }
    pub fn add(&mut self, doc: &mut Value, at: usize, png: PathBuf, pixels: &[u8]) -> Result<()> {
        let (score, grid) = quality(pixels)?;
        let rows = if self.ocr && score > 0. {
            match adapters::ocr(&png) {
                Ok(rows) => rows,
                Err(_) if doc["branches"].is_object() => {
                    self.ocr = false;
                    doc["branches"]["ocr"] = json!("failed");
                    warn(doc, "OCR failed. Check the local model and runtime.");
                    vec![]
                }
                Err(e) => return Err(e),
            }
        } else {
            vec![]
        };
        let count = rows.len();
        let mut current = HashMap::new();
        let ocr = doc["ocr"].as_array_mut().context("missing OCR list")?;
        for mut row in rows {
            let key = row["text"]
                .as_str()
                .context("missing OCR text")?
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if key.is_empty() || current.contains_key(&key) {
                continue;
            }
            let i = if let Some(&i) = self.last.get(&key) {
                ocr[i]["end_ms"] = json!(at);
                i
            } else {
                row["start_ms"] = json!(at);
                row["end_ms"] = json!(at);
                ocr.push(row);
                ocr.len() - 1
            };
            current.insert(key, i);
        }
        self.last = current;
        self.candidates.push(Frame {
            at,
            png,
            score: score / (1 + count) as f64,
            grid,
        });
        Ok(())
    }
    pub fn finish(mut self, doc: &mut Value, args: &Args) -> Result<()> {
        let duration = self
            .candidates
            .iter()
            .map(|f| f.at)
            .max()
            .context("no decodable video frames")?
            + 1;
        // All OCR samples are in. A later PNG export failure only affects
        // the frames branch, even when both branches shared one decoder.
        if args.frames.is_some() {
            complete(doc, &["ocr"]);
        }
        self.candidates.sort_by(|x, y| y.score.total_cmp(&x.score));
        let mut kept: Vec<&Frame> = vec![];
        let mut covered = HashSet::new();
        for fill in [false, true] {
            for frame in &self.candidates {
                if frame.score < 0.1 || kept.len() == args.limit {
                    break;
                }
                let window = frame.at * args.limit / duration;
                if !fill && covered.contains(&window) {
                    continue;
                }
                if kept.iter().any(|other| {
                    frame
                        .grid
                        .iter()
                        .zip(&other.grid)
                        .map(|(a, b)| (a - b).abs())
                        .sum::<f64>()
                        < 6. * frame.grid.len() as f64
                }) {
                    continue;
                }
                kept.push(frame);
                covered.insert(window);
            }
        }
        kept.sort_by_key(|frame| frame.at);
        if kept.is_empty() {
            warn(doc, "No suitable distinct frames.");
        }
        let mut result = vec![];
        for frame in kept {
            let bytes = fs::read(&frame.png)?;
            let digest = hex::encode(Sha256::digest(&bytes));
            let mut row = json!({"start_ms":frame.at,"sha256":digest,"score":(frame.score*1000.).round_ties_even()/1000.});
            if let Some(dir) = &args.frames {
                row["path"] = json!(export(
                    dir,
                    &format!("frame-{}-{}.png", frame.at, &digest[..12]),
                    &bytes
                )?);
            }
            result.push(row)
        }
        doc["frames"] = json!(result);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn black_frame() {
        let (score, grid) = quality(&[0; SIZE]).unwrap();
        assert_eq!(score, 0.);
        assert_eq!(grid.len(), 108);
    }
    #[test]
    fn export_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        for bytes in [b"ab", b"ab"] {
            export(dir.path(), "same", bytes).unwrap();
        }
        assert!(export(dir.path(), "same", b"cd").is_err());
    }
}
