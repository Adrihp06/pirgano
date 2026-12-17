//! Optional native social extraction. The owning CLI provides the guarded transport.
mod adapters;
mod browser_capture;
mod captions;
mod evidence;
mod media;
pub mod pages;
mod pipeline;
pub mod resources;

use anyhow::{Result, ensure};
use clap::Parser;
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    bin_name = "pirgano extract",
    about = "Extract a public post, consume search JSON or analyse authorized local media"
)]
pub struct Args {
    /// Public post, direct HTTPS file, or - for piped data.
    pub url: Option<String>,
    /// Pick one search result (one based).
    #[arg(long)]
    pub pick: Option<usize>,
    /// Write temporary signed links for a trusted downstream process.
    #[arg(long)]
    pub resolve: bool,
    /// Inspect formats without transferring media.
    #[arg(long)]
    pub capabilities: bool,
    #[arg(long)]
    pub list_models: bool,
    /// Select a carousel item (one based).
    #[arg(long, default_value_t = 1)]
    pub item: usize,
    #[arg(long,default_value="auto", value_parser=["low","auto","high"])]
    pub quality: String,
    #[arg(long)]
    pub thumbnails: bool,
    #[arg(long)]
    pub audio_only: bool,
    #[arg(long, default_value_t = 0)]
    pub start: usize,
    #[arg(long)]
    pub end: Option<usize>,
    #[arg(long)]
    pub cite: Option<String>,
    /// Read a local copy, never fetch a page.
    #[arg(long)]
    pub html: Option<PathBuf>,
    #[arg(long, conflicts_with = "comments")]
    pub comments_file: Option<PathBuf>,
    #[arg(long)]
    pub comments: bool,
    #[arg(long, default_value_t = 100)]
    pub max_comments: usize,
    #[arg(long, conflicts_with = "captions")]
    pub subtitles: bool,
    #[arg(long)]
    pub captions: Option<PathBuf>,
    #[arg(long)]
    pub language: Option<String>,
    #[arg(long,value_parser=["tinyasr","whisper.cpp"])]
    pub speech_engine: Option<String>,
    #[arg(long)]
    pub speech_language: Option<String>,
    #[arg(long,default_value="auto",value_parser=["auto","browser","direct","stdin"])]
    pub media_source: String,
    /// Offer an explicitly confirmed desktop capture when direct media is missing.
    #[arg(long)]
    pub allow_browser: bool,
    #[arg(long)]
    pub duration: Option<usize>,
    #[arg(long)]
    pub media: Option<PathBuf>,
    #[arg(long)]
    pub frames: Option<PathBuf>,
    #[arg(long, default_value_t = 8)]
    pub limit: usize,
    #[arg(long)]
    pub ocr: bool,
    #[arg(long)]
    pub transcribe: bool,
    #[arg(long)]
    pub index: Option<PathBuf>,
    #[arg(long, conflicts_with = "search")]
    pub get: Option<String>,
    #[arg(long)]
    pub search: Option<String>,
    #[arg(long)]
    pub json: bool,
    #[arg(skip)]
    pub config: Option<PathBuf>,
}

impl Args {
    fn validate(&mut self, explicit: impl Fn(&str) -> bool) -> Result<()> {
        ensure!(
            (1..=32).contains(&self.limit)
                && (1..=500).contains(&self.max_comments)
                && (1..=20).contains(&self.item),
            "limit must be 1..32, max-comments 1..500 and item 1..20"
        );
        let stdin = self.media_source == "stdin";
        let browser = self.media_source == "browser" || self.allow_browser;
        let visual = self.frames.is_some() || self.ocr;
        let offline = self.get.is_some() || self.search.is_some();
        let comments = self.comments || self.comments_file.is_some();
        let choice = explicit("item") || explicit("quality");
        ensure!(
            self.cite.is_none() || stdin,
            "--cite requires --media-source stdin"
        );
        if self.audio_only {
            ensure!(
                !visual && !browser && !stdin && self.media.is_none() && !self.thumbnails,
                "--audio-only requires standalone audio"
            );
            self.transcribe = true;
        }
        let analyse = visual || self.transcribe;
        ensure!(
            self.transcribe || (self.speech_language.is_none() && self.speech_engine.is_none()),
            "speech options require --transcribe"
        );
        ensure!(
            !self.capabilities
                || (self.url.is_some()
                    && !self.resolve
                    && !self.thumbnails
                    && !analyse
                    && !comments
                    && !self.subtitles
                    && self.captions.is_none()
                    && self.index.is_none()
                    && self.media.is_none()
                    && !choice),
            "--capabilities only inspects the supplied post"
        );
        ensure!(
            !self.thumbnails
                || (!self.transcribe
                    && !self.resolve
                    && self.media.is_none()
                    && self.html.is_none()
                    && !explicit("media_source")),
            "--thumbnails requires a live or resolved post"
        );
        ensure!(
            !choice
                || ((self.thumbnails || analyse)
                    && self.media.is_none()
                    && !stdin
                    && self.media_source != "browser"
                    && self.html.is_none()),
            "invalid item or quality selection"
        );
        if self.start > 0 || self.end.is_some() {
            ensure!(
                self.start < self.end.unwrap_or(900)
                    && self.end.unwrap_or(900) <= 900
                    && !self.resolve
                    && !self.thumbnails
                    && !self.capabilities
                    && (analyse || self.subtitles || self.captions.is_some()),
                "invalid media interval"
            );
        }
        if explicit("media_source") || self.allow_browser || self.duration.is_some() {
            ensure!(
                analyse && !offline && self.media.is_none() && self.html.is_none() && !self.resolve,
                "stream modes require --transcribe, --frames or --ocr"
            );
            ensure!(
                (1..=900).contains(&self.duration.unwrap_or(1))
                    && (!self.allow_browser || self.media_source == "auto"),
                "invalid duration or browser fallback"
            );
        }
        if stdin {
            ensure!(
                self.url.as_deref().is_none_or(|u| u == "-")
                    && self.pick.is_none()
                    && !comments
                    && !self.subtitles,
                "binary stdin cannot be combined with post input"
            );
            self.url = Some("-".into());
        }
        ensure!(
            self.pick.is_none() || self.url.as_deref() == Some("-"),
            "--pick requires -"
        );
        ensure!(
            !self.resolve
                || (self.url.is_some()
                    && self.index.is_none()
                    && self.media.is_none()
                    && !analyse
                    && (self.html.is_none()
                        || self
                            .url
                            .as_deref()
                            .is_some_and(|u| u.starts_with("https://www.instagram.com/")))),
            "--resolve requires a post or Instagram HTML and a separate consumer"
        );
        if offline {
            ensure!(
                self.index.is_some()
                    && self.url.is_none()
                    && self.media.is_none()
                    && self.html.is_none()
                    && !analyse
                    && !comments
                    && !self.subtitles
                    && !self.thumbnails
                    && self.captions.is_none(),
                "offline lookup requires --index and cannot be combined with extraction"
            );
        } else {
            ensure!(
                self.url.is_some()
                    || (self.media.is_some()
                        && self.html.is_none()
                        && !comments
                        && !self.subtitles),
                "provide a post URL or --media FILE"
            );
        }
        if self.html.is_some() {
            ensure!(
                !self.subtitles
                    || self
                        .url
                        .as_deref()
                        .is_some_and(|u| u.starts_with("https://www.youtube.com/")
                            || u.starts_with("https://youtu.be/")),
                "local HTML never fetches subtitle tracks"
            );
            ensure!(
                !analyse || self.media.is_some(),
                "local HTML analysis requires --media"
            );
        }
        Ok(())
    }
}

pub fn run(args: &[std::ffi::OsString], config: Option<PathBuf>) -> Result<Value> {
    use clap::{CommandFactory, FromArgMatches, parser::ValueSource};
    let matches = Args::command().no_binary_name(true).get_matches_from(args);
    let mut opts = Args::from_arg_matches(&matches)?;
    if opts.list_models {
        ensure!(
            args.iter().all(|v| v == "--list-models" || v == "--json"),
            "--list-models must be used alone"
        );
        return Ok(serde_json::from_str(include_str!("models.json"))?);
    }
    let explicit = |s: &str| matches.value_source(s) == Some(ValueSource::CommandLine);
    opts.validate(explicit)?;
    opts.config = config;
    pipeline::run(opts, explicit("item"))
}
