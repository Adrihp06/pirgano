//! Keep attribution attached even when a caller budgets or reorders excerpts.
use crate::tokens::{estimate_tokens, truncate_to_tokens};
use crate::{ContentSource, FetchedPage};
use sha2::{Digest, Sha256};

impl ContentSource {
    fn new(url: &str, start_byte: usize, content: &str) -> Self {
        Self {
            url: url.to_owned(),
            start_byte,
            end_byte: start_byte + content.len(),
            sha256: format!("{:x}", Sha256::digest(content)),
        }
    }
}

impl FetchedPage {
    /// Append a passage with explicit origin. Synthetic separators are not evidence.
    pub fn append_passage(&mut self, separator: &str, url: &str, passage: &str) {
        if passage.is_empty() {
            return;
        }
        if !self.content.is_empty() {
            if self.content_sources.is_empty() {
                self.content_sources
                    .push(ContentSource::new(&self.final_url, 0, &self.content));
            }
            self.content.push_str(separator);
        }
        self.content_sources
            .push(ContentSource::new(url, self.content.len(), passage));
        self.content.push_str(passage);
    }

    pub fn trim_to_tokens(&mut self, max_tokens: usize) {
        let content = truncate_to_tokens(&self.content, max_tokens);
        if !self.content_sources.is_empty() && content != self.content {
            // truncate_to_tokens only folds whitespace when it must split the
            // very first paragraph. Passage boundaries use blank lines.
            let folded = !self.content.starts_with(&content);
            if folded {
                self.content_sources.truncate(1);
            }
            self.content_sources.retain_mut(|source| {
                if source.start_byte >= content.len()
                    || !content.is_char_boundary(source.start_byte)
                {
                    return false;
                }
                if source.end_byte > content.len() || folded {
                    source.end_byte = content.len();
                    source.sha256 = format!(
                        "{:x}",
                        Sha256::digest(&content.as_bytes()[source.start_byte..])
                    );
                }
                true
            });
        }
        self.content = content;
        self.token_count = estimate_tokens(&self.content);
    }
}
