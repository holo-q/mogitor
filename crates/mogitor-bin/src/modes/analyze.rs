//! Analyze mode: Replayer + stdout report (stub).
//!
//! V1 stub per the wiring spec — emits a one-line "TODO: analyze" so the
//! subcommand wiring is exercised end-to-end. The real analyzer will live
//! in a separate `mogitor-analytics` crate (see ARCHITECTURE.md §12 future
//! extensions); bin will keep this thin dispatcher.

use std::path::PathBuf;

use anyhow::Result;
use mogitor_store::Replayer;

pub struct AnalyzeOpts {
    pub log: PathBuf,
}

pub async fn run(opts: AnalyzeOpts) -> Result<()> {
    let mut count: u64 = 0;
    let mut r = Replayer::open(&opts.log).await?;
    while let Some(_e) = r.next().await? {
        count += 1;
    }
    println!(
        "TODO: analyze. {} events in {}",
        count,
        opts.log.display()
    );
    Ok(())
}
