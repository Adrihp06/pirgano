//! Local CPU-only PP-OCRv6 worker. No network client or model installer.
use anyhow::{Context, Result, ensure};
use image::{
    RgbImage,
    imageops::{self, FilterType},
};
use ort::{session::Session, value::Tensor};
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf};

fn configured(key: &str) -> Result<PathBuf> {
    let p =
        PathBuf::from(env::var_os(key).with_context(|| format!("set {key} to an absolute path"))?);
    ensure!(p.is_absolute(), "expected absolute path for {key}");
    Ok(p)
}
fn model(role: &str) -> Result<(String, PathBuf, Value)> {
    let dir = configured(&format!("PIRGANO_OCR_{}", role.to_uppercase()))?;
    let weights = dir.join("inference.onnx");
    let config = dir.join("inference.yml");
    ensure!(
        weights.is_file() && config.is_file() && config.metadata()?.len() < 4 * 1024 * 1024,
        "incomplete model directory"
    );
    let info: Value = serde_yaml_ng::from_slice(&fs::read(config)?)?;
    let variant = ["tiny", "small", "medium"]
        .iter()
        .find(|size| info["Global"]["model_name"] == format!("PP-OCRv6_{size}_{role}"))
        .context("expected PP-OCRv6 model")?;
    Ok((variant.to_string(), weights, info["PostProcess"].clone()))
}
fn input(img: &RgbImage, width: u32, det: bool) -> Result<Tensor<f32>> {
    let plane = (width * img.height()) as usize;
    let mut data = vec![0f32; plane * 3];
    for (x, y, p) in img.enumerate_pixels() {
        for c in 0..3 {
            let v = p.0[2 - c] as f32 / 255.;
            data[c * plane + (y * width + x) as usize] = if det {
                (v - [0.485, 0.456, 0.406][c]) / [0.229, 0.224, 0.225][c]
            } else {
                v * 2. - 1.
            };
        }
    }
    Ok(Tensor::from_array((
        [1usize, 3, img.height() as usize, width as usize],
        data,
    ))?)
}
#[derive(Debug, PartialEq, Eq)]
struct Rect(u32, u32, u32, u32);
// Connected text regions. Keep coordinates in the original image, even for sideways lines.
fn regions(
    map: &[f32],
    w: usize,
    h: usize,
    original: (u32, u32),
    cfg: &Value,
) -> Result<Vec<Rect>> {
    ensure!(
        w > 0 && h > 0 && w.checked_mul(h) == Some(map.len()) && map.len() <= 4096 * 4096,
        "invalid detector map"
    );
    let t = cfg["thresh"].as_f64().unwrap_or(0.2) as f32;
    let threshold = cfg["box_thresh"].as_f64().unwrap_or(0.45) as f32;
    let expand = cfg["unclip_ratio"].as_f64().unwrap_or(1.4);
    let mut active: Vec<_> = map.iter().map(|&v| v > t && v.is_finite()).collect();
    let mut regions = vec![];
    let mut pending = vec![];
    for seed in 0..active.len() {
        if !active[seed] {
            continue;
        }
        active[seed] = false;
        pending.push(seed);
        let (mut l, mut top, mut right, mut bottom, mut score, mut area) = (w, h, 0, 0, 0., 0);
        while let Some(i) = pending.pop() {
            let (x, y) = (i % w, i / w);
            l = l.min(x);
            top = top.min(y);
            right = right.max(x + 1);
            bottom = bottom.max(y + 1);
            score += map[i];
            area += 1;
            for dy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for dx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let j = dy * w + dx;
                    if active[j] {
                        active[j] = false;
                        pending.push(j);
                    }
                }
            }
        }
        let (a, b) = (right - l, bottom - top);
        if a < 3 || b < 3 || score / (area as f32) < threshold {
            continue;
        }
        let pad = (expand * area as f64 / (2 * (a + b)) as f64).round() as usize;
        let x = |x: usize| ((x.min(w) * original.0 as usize) / w) as u32;
        let y = |y: usize| ((y.min(h) * original.1 as usize) / h) as u32;
        let r = Rect(
            x(l.saturating_sub(pad)),
            y(top.saturating_sub(pad)),
            x(right.saturating_add(pad)),
            y(bottom.saturating_add(pad)),
        );
        if r.2 > r.0 && r.3 > r.1 {
            regions.push(r);
        }
        ensure!(regions.len() <= 1024, "too many text regions");
    }
    regions.sort_by_key(|r| (r.1, r.0));
    Ok(regions)
}
fn decode(data: &[f32], classes: usize, dict: &[&str]) -> Result<(String, f32)> {
    ensure!(
        (classes == dict.len() + 1 || classes == dict.len() + 2)
            && classes > 1
            && data.len().is_multiple_of(classes),
        "CTC dictionary mismatch"
    );
    let (mut last, mut score, mut count, mut text) = (0, 0., 0, String::new());
    for row in data.chunks_exact(classes) {
        let (index, &p) = row
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        ensure!(
            (0.0..=1.0).contains(&p),
            "expected normalized probabilities"
        );
        if index > 0 && index != last {
            text.push_str(dict.get(index - 1).copied().unwrap_or(" "));
            score += p;
            count += 1;
        }
        last = index;
    }
    Ok((text, score / count.max(1) as f32))
}
// CTC expects a horizontal line. Resize before rotating so the extra
// orientation probes allocate at most a 3200 x 48 strip per direction.
fn recognize_line(
    crop: &RgbImage,
    mut read: impl FnMut(&RgbImage) -> Result<(String, f32)>,
) -> Result<(String, f32)> {
    let (w, h) = crop.dimensions();
    let width = |long: u32, short: u32| (long * 48).div_ceil(short).clamp(1, 3200);
    if h * 2 < w * 3 {
        return read(&imageops::resize(
            crop,
            width(w, h),
            48,
            FilterType::Triangle,
        ));
    }
    let strip = imageops::resize(crop, 48, width(h, w), FilterType::Triangle);
    let mut best = read(&imageops::rotate90(&strip))?;
    let reverse = read(&imageops::rotate270(&strip))?;
    if quality(&reverse) > quality(&best) {
        best = reverse;
    }
    // A tall detection might also contain upright text. Avoid replacing a
    // plausible reading with an isolated high-confidence symbol.
    if quality(&best) < 0.80 {
        let upright = read(&imageops::resize(
            crop,
            width(w, h),
            48,
            FilterType::Triangle,
        ))?;
        if quality(&upright) >= quality(&best) {
            best = upright;
        }
    }
    Ok(best)
}

fn quality((text, confidence): &(String, f32)) -> f32 {
    match text.trim().chars().take(2).count() {
        0 => 0.,
        1 => confidence * 0.65,
        _ => *confidence,
    }
}

// A single colour boundary can get a confident CTC reading of "1" or "_".
// Look for an interior stroke in both directions in the original padded box.
// Ignore small codec fluctuations. A symbol can be chromatic at constant luma.
fn supported_reading(crop: &RgbImage, value: &str) -> bool {
    match value.trim().chars().take(2).count() {
        0 => false,
        1 => has_stroke(crop, false) && has_stroke(crop, true),
        _ => true,
    }
}

fn has_stroke(crop: &RgbImage, vertical: bool) -> bool {
    const CONTRAST: u8 = 8;
    let (length, lines) = if vertical {
        (crop.height(), crop.width())
    } else {
        crop.dimensions()
    };
    if length < 3 {
        return false;
    }
    (0..lines).any(|line| {
        let pixel = |i| {
            if vertical {
                crop.get_pixel(line, i)
            } else {
                crop.get_pixel(i, line)
            }
        };
        let a = pixel(0);
        let b = pixel(length - 1);
        (1..length - 1).any(|i| {
            let p = pixel(i);
            (0..3).any(|c| {
                a[c].min(b[c]).saturating_sub(p[c]) >= CONTRAST
                    || p[c].saturating_sub(a[c].max(b[c])) >= CONTRAST
            })
        })
    })
}

fn run() -> Result<()> {
    let mut args = env::args_os().skip(1).peekable();
    let text = args.peek().is_some_and(|s| s == "--text");
    if text {
        args.next();
    }
    let file = PathBuf::from(args.next().context("usage: pirgano-ocr [--text] IMAGE")?);
    ensure!(
        args.next().is_none() && file.is_file() && file.metadata()?.len() <= 64 * 1024 * 1024,
        "expected one image up to 64 MiB"
    );
    let (a, detector, cfg) = model("det")?;
    let (b, recognizer, rec) = model("rec")?;
    ensure!(
        a == b && cfg["name"] == "DBPostProcess" && rec["name"] == "CTCLabelDecode",
        "expected a matching detector and recognizer"
    );
    let dict = rec["character_dict"]
        .as_array()
        .context("missing dictionary")?
        .iter()
        .map(|v| v.as_str().context("invalid token"))
        .collect::<Result<Vec<_>>>()?;
    let env = ort::init_from(configured("ORT_DYLIB_PATH")?)?.build()?;
    let session = |file| -> Result<Session> {
        let mut b = Session::builder(&env)?
            .with_intra_threads(1)
            .map_err(|e| anyhow::anyhow!(e.to_string()))?
            .with_inter_threads(1)
            .map_err(|e| anyhow::anyhow!(e.to_string()))?
            .with_memory_pattern(false)
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        Ok(b.commit_from_file(file)?)
    };
    let reader = image::ImageReader::open(&file)?.with_guessed_format()?;
    let (w, h) = reader.into_dimensions()?;
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 40_000_000,
        "image exceeds pixel limit"
    );
    let img = image::ImageReader::open(file)?
        .with_guessed_format()?
        .decode()?
        .into_rgb8();
    let scale = (1280. / w.max(h) as f64).min(1.);
    let dim = |n: u32| ((n as f64 * scale / 32.).round().max(1.) as u32) * 32;
    let small = imageops::resize(&img, dim(w), dim(h), FilterType::Triangle);
    let boxes = {
        let mut det = session(detector)?;
        let result = det.run(ort::inputs![input(&small, small.width(), true)?])?;
        let (shape, map) = result[0].try_extract_tensor::<f32>()?;
        ensure!(
            shape.len() == 4 && shape[0] == 1 && shape[1] == 1,
            "unexpected detector shape"
        );
        regions(map, shape[3] as usize, shape[2] as usize, (w, h), &cfg)?
    };
    let mut rows = vec![];
    if !boxes.is_empty() {
        let mut rec = session(recognizer)?;
        for Rect(x, y, r, b) in boxes {
            let crop = imageops::crop_imm(&img, x, y, r - x, b - y).to_image();
            let (value, confidence) = recognize_line(&crop, |line| {
                let result = rec.run(ort::inputs![input(line, line.width().max(320), false)?])?;
                let (shape, output) = result[0].try_extract_tensor::<f32>()?;
                ensure!(
                    shape.len() == 3 && shape[0] == 1,
                    "unexpected recognition shape"
                );
                decode(output, shape[2] as usize, &dict)
            })?;
            if supported_reading(&crop, &value) {
                rows.push(
                    json!({"text":value,"confidence":confidence,"box":[[x,y],[r,y],[r,b],[x,b]]}),
                );
            }
        }
    }
    if text {
        for row in rows {
            println!("{}", row["text"].as_str().unwrap())
        }
    } else {
        println!("{}", Value::Array(rows));
    }
    Ok(())
}
fn main() {
    if let Err(err) = run() {
        eprintln!("OCR unavailable: {err}");
        std::process::exit(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_symbols_need_a_stroke_instead_of_one_colour_edge() {
        let tile = |inside| {
            if inside {
                image::Rgb([42, 70, 54])
            } else {
                image::Rgb([42, 70, 72])
            }
        };
        let edge = RgbImage::from_fn(30, 60, |x, y| {
            let mut p = tile(x < 12);
            p[1] += ((x + y) % 4) as u8;
            p
        });
        for sample in [&edge, &imageops::rotate90(&edge)] {
            assert!(!supported_reading(sample, "1"));
            assert!(!supported_reading(sample, " _ "));
            assert!(supported_reading(sample, " １２ "));
            assert!(!supported_reading(sample, " "));
        }
        let line = RgbImage::from_fn(30, 60, |x, y| tile((3..27).contains(&x) && y == 21));
        assert!(supported_reading(&line, "一"));
        assert!(supported_reading(&imageops::rotate90(&line), "1"));
        assert!(!supported_reading(&RgbImage::new(1, 1), "."));
    }

    #[test]
    fn only_tall_lines_probe_both_directions() {
        let mut probes = 0;
        let mut read = |img: &RgbImage| {
            probes += 1;
            assert_eq!(img.height(), 48);
            Ok(if probes == 2 {
                ("x".into(), 0.99)
            } else {
                ("correct".into(), 0.91)
            })
        };
        let wide = RgbImage::new(100, 20);
        assert_eq!(recognize_line(&wide, &mut read).unwrap().0, "correct");
        assert_eq!(
            recognize_line(&imageops::rotate90(&wide), &mut read)
                .unwrap()
                .0,
            "correct"
        );
        assert_eq!(probes, 3);
    }
    #[test]
    fn weak_rotations_keep_better_upright_reading() {
        let mut probes = 0;
        let choice = recognize_line(&RgbImage::new(20, 100), |line| {
            probes += 1;
            Ok(if line.width() < 48 {
                ("入口".into(), 0.86)
            } else {
                ("".into(), 0.)
            })
        })
        .unwrap();
        assert_eq!(choice.0, "入口");
        assert_eq!(probes, 3);
    }

    #[test]
    fn multilingual_ctc() {
        let dict = ["旅", "ñ"];
        let logits = [0., 1., 0., 0., 1., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1.];
        assert_eq!(decode(&logits, 3, &dict).unwrap(), ("旅旅ñ".into(), 1.));
        assert!(decode(&logits, 3, &["a", "b", "c"]).is_err());
    }
    #[test]
    fn segmentation() {
        let mut map = vec![0.; 200];
        assert!(
            regions(&map, 20, 10, (20, 10), &Value::Null)
                .unwrap()
                .is_empty()
        );
        for y in 2..6 {
            for x in 3..8 {
                map[y * 20 + x] = 0.95;
            }
        }
        assert_eq!(
            regions(&map, 20, 10, (20, 10), &json!({"unclip_ratio":0})).unwrap(),
            vec![Rect(3, 2, 8, 6)]
        );
    }
}
