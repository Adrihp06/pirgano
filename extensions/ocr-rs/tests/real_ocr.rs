//! Explicit opt-in checks. Run with local models and ONNX Runtime only.
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("pirgano-ocr-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn recognize(path: &Path) -> Vec<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_pirgano-ocr"))
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
#[ignore = "requires local PP-OCRv6 models and ONNX Runtime"]
fn blank_image_returns_no_lines() {
    let dir = Fixture::new("blank");
    let file = dir.0.join("blank.pgm");
    image::GrayImage::new(320, 160).save(&file).unwrap();
    assert!(recognize(&file).is_empty());
}

#[test]
#[ignore = "requires PP-OCRv6 Small, ONNX Runtime and FFmpeg"]
fn colour_bars_have_edges_but_no_labels() {
    let dir = Fixture::new("bars");
    let status = Command::new("ffmpeg")
        .current_dir(&dir.0)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "smptebars=size=800x450:rate=1",
            "-frames:v",
            "1",
            "-threads",
            "1",
            "bars.png",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    assert!(recognize(&dir.0.join("bars.png")).is_empty());
}

#[test]
#[ignore = "requires PP-OCRv6 Small or Medium, ONNX Runtime, FFmpeg drawtext and PIRGANO_TEST_JA_FONT"]
fn japanese_upright_and_rotation_contract() {
    let dir = Fixture::new("japanese");
    fs::copy(
        env::var_os("PIRGANO_TEST_JA_FONT").expect("Japanese font path"),
        dir.0.join("font.ttf"),
    )
    .unwrap();
    let status = Command::new("ffmpeg")
        .current_dir(&dir.0)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=white:s=480x128",
            "-vf",
            "drawtext=fontfile=font.ttf:text=東京駅入口:fontsize=64:x=40:y=16:fontcolor=black",
            "-frames:v",
            "1",
            "-threads",
            "1",
            "horizontal.png",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let upright = dir.0.join("horizontal.png");
    let src = image::open(&upright).unwrap();
    for (degrees, img) in [
        (0, src.clone()),
        (90, src.rotate90()),
        (270, src.rotate270()),
    ] {
        let path = dir.0.join(format!("case-{degrees}.png"));
        img.save(&path).unwrap();
        let lines = recognize(&path);
        let text: String = lines
            .iter()
            .map(|line| line["text"].as_str().unwrap())
            .collect();
        assert_eq!(text, "東京駅入口", "rotation {degrees}°");
        for line in lines {
            let points = line["box"].as_array().unwrap();
            assert_eq!(points.len(), 4);
            for point in points {
                assert!(point[0].as_u64().unwrap() <= u64::from(img.width()));
                assert!(point[1].as_u64().unwrap() <= u64::from(img.height()));
            }
            assert!(line["confidence"].is_number());
        }
    }
}
