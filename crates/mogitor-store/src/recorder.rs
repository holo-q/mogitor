//! Append-only JSONL writer.

use std::path::{Path, PathBuf};

use mogitor_event::Event;
use tokio::fs::OpenOptions;
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::error::{Error, Result};

pub struct Recorder {
    path: PathBuf,
    out: BufWriter<tokio::fs::File>,
}

impl Recorder {
    /// Open `path` for append. Creates the file (and parent dirs) if missing.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_owned();
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| Error::io(&path, e))?;
        }
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await
            .map_err(|e| Error::io(&path, e))?;
        Ok(Self {
            path,
            out: BufWriter::new(f),
        })
    }

    /// Write one event, then flush. Per ARCHITECTURE.md we choose durability
    /// over throughput — an agent crash should not lose the trace prefix.
    pub async fn write(&mut self, e: &Event) -> Result<()> {
        let line = serde_json::to_string(e).map_err(Error::Encode)?;
        self.out
            .write_all(line.as_bytes())
            .await
            .map_err(|err| Error::io(&self.path, err))?;
        self.out
            .write_all(b"\n")
            .await
            .map_err(|err| Error::io(&self.path, err))?;
        self.out
            .flush()
            .await
            .map_err(|err| Error::io(&self.path, err))?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}
