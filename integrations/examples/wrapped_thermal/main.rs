//! Translate a local v1 example layout to a review `source`, never a print stream.

mod adapter;

use std::{
    error::Error,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use adapter::{MAX_LAYOUT, MAX_MAPPING, Mapping, WrappedThermal};
use clap::Parser;
use label_review::{LabelTranslator, Source};

#[derive(Parser)]
struct Args {
    /// UTF-8 example layout, not a vendor export.
    layout: PathBuf,
    /// Exact placeholder and table mapping. No sample records or scripts.
    #[arg(long)]
    mapping: PathBuf,
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(adapter::Error::Limit.into());
    }
    Ok(bytes)
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();
    let bytes = read(&args.layout, MAX_LAYOUT)?;
    let mapping = Mapping::parse(&read(&args.mapping, MAX_MAPPING)?)?;
    let source = Source::Translation {
        translation: Box::new(WrappedThermal.translate(&bytes, &mapping)?),
    };
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &source)?;
    writeln!(out)?;
    Ok(())
}
