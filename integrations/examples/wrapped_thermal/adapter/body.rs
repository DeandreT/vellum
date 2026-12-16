//! Only the wrapper's single-line text profile is supported. Validate its grammar
//! before import: a generally valid ZPL job can contain behavior we cannot map.

use std::collections::BTreeMap;

use formats::{ImportOptions, import_zpl_with_stock};
use ir::{Dpi, Template};
use label_review::{StockMm, StockProvenance};

use super::{Error, Result, token};

pub(super) fn import(
    stream: &str,
    dpi: Dpi,
    supplied: StockMm,
    tokens: &BTreeMap<String, String>,
) -> Result<(Template, StockProvenance)> {
    let count = check_profile(stream, tokens)?;
    // Pass the exact bytes and tokens, never sample data. The same importer as
    // the review engine resolves omitted dimensions and compares source dots.
    let options = ImportOptions {
        dpi,
        tokens: tokens.clone(),
        ..ImportOptions::default()
    };
    let result = import_zpl_with_stock(
        stream.as_bytes(),
        &options,
        Some((supplied.width, supplied.height)),
    )
    .map_err(|_| Error::Body)?;
    if result.stock_conflict {
        return Err(Error::StockConflict);
    }
    let imported = result.imported;
    imported.require_conversion(true).map_err(|_| Error::Body)?;
    if imported
        .diagnostics
        .iter()
        .any(|d| d.code == "unused_token")
    {
        return Err(Error::UnusedToken);
    }
    // No guesses (including default_stock), unsupported commands or losses.
    if !imported.diagnostics.is_empty() || imported.template.elements.len() != count {
        return Err(Error::Body);
    }
    let stock = imported.template.stock;
    let provenance = StockProvenance {
        source_dpi: Some(dpi),
        declared_width_mm: result.declared_width,
        declared_height_mm: result.declared_height,
        supplied_mm: Some(supplied),
        effective_mm: Some(StockMm {
            width: stock.width,
            height: stock.height,
        }),
    };
    Ok((imported.template, provenance))
}

fn check_profile(stream: &str, tokens: &BTreeMap<String, String>) -> Result<usize> {
    let fields = stream
        .strip_prefix("^XA^")
        .and_then(|s| s.strip_suffix("^XZ"))
        .ok_or(Error::Body)?;
    let mut commands = fields.split('^').peekable();
    for prefix in ["PW", "LL"] {
        if let Some(command) = commands.next_if(|s| s.starts_with(prefix)) {
            dots(&command[prefix.len()..], 1, 4800)?;
        }
    }
    let mut count = 0;
    while let Some(origin) = commands.next() {
        count += 1;
        if count > 16 {
            return Err(Error::Limit);
        }
        pair(origin, "FO", 0, 4800)?;
        pair(commands.next().ok_or(Error::Body)?, "A0N,", 1, 256)?;
        let text = commands
            .next()
            .and_then(|s| s.strip_prefix("FD"))
            .ok_or(Error::Body)?;
        if token(text) {
            if !tokens.contains_key(text) {
                return Err(Error::Mapping);
            }
        } else if text.trim().is_empty()
            || text.len() > 128
            || !text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" .,:-_()".contains(&b))
        {
            return Err(Error::Body);
        }
        if commands.next() != Some("FS") {
            return Err(Error::Body);
        }
    }
    if count == 0 {
        return Err(Error::Body);
    }
    Ok(count)
}

fn dots(s: &str, min: u16, max: u16) -> Result<()> {
    if s.len() > 4
        || !s.bytes().all(|b| b.is_ascii_digit())
        || !s.parse::<u16>().is_ok_and(|n| (min..=max).contains(&n))
    {
        return Err(Error::Body);
    }
    Ok(())
}

fn pair(command: &str, prefix: &str, min: u16, max: u16) -> Result<()> {
    let (x, y) = command
        .strip_prefix(prefix)
        .and_then(|s| s.split_once(','))
        .ok_or(Error::Body)?;
    dots(x, min, max)?;
    dots(y, min, max)
}
