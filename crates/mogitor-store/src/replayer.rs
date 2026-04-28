//! Async line-iterator over a JSONL log.

use std::path::{Path, PathBuf};

use mogitor_event::Event;
use tokio::fs::File;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};

use crate::error::{Error, Result};

pub struct Replayer {
    path: PathBuf,
    lines: Lines<BufReader<File>>,
    line_no: u64,
}

impl Replayer {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_owned();
        let f = File::open(&path).await.map_err(|e| Error::io(&path, e))?;
        Ok(Self {
            path,
            lines: BufReader::new(f).lines(),
            line_no: 0,
        })
    }

    /// Yield the next [`Event`], skipping blank lines. `Ok(None)` on EOF.
    pub async fn next(&mut self) -> Result<Option<Event>> {
        loop {
            self.line_no += 1;
            let next_line = self
                .lines
                .next_line()
                .await
                .map_err(|e| Error::io(&self.path, e))?;
            let Some(line) = next_line else { return Ok(None) };
            if line.trim().is_empty() {
                continue;
            }
            let e: Event = serde_json::from_str(&line)
                .map_err(|e| Error::parse(&self.path, self.line_no, e))?;
            return Ok(Some(e));
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}
