use formats::{FormatError, ImportOptions, ZplImport, import_zpl_with_stock};
use ir::{Sha256Digest, Template};

use super::{Prepared, diagnostic, stock};
use crate::{ReviewContext, ReviewError, Severity, Stage, StockProvenance, ThermalSource, Verdict};

pub(super) fn import(
    source: &ThermalSource,
    pointer: &str,
    prepared: &mut Prepared<'_>,
    context: &ReviewContext<'_>,
) -> Result<Option<Template>, ReviewError> {
    let bytes = source.decode()?;
    prepared.identity.thermal_sha256 = Some(Sha256Digest::of(&bytes));
    let mut provenance = StockProvenance {
        source_dpi: Some(source.source_dpi),
        supplied_mm: source.stock_mm,
        ..Default::default()
    };
    let options = ImportOptions {
        dpi: source.source_dpi,
        tokens: source.tokens.clone(),
        ..Default::default()
    };
    let supplied = source.stock_mm.map(|s| (s.width, s.height));
    let stream = format!("{pointer}/bytes_base64");
    context.checkpoint()?;
    let ZplImport {
        imported,
        declared_width,
        declared_height,
        stock_conflict,
    } = match import_zpl_with_stock(&bytes, &options, supplied) {
        Ok(result) => result,
        Err(FormatError::InputTooLarge | FormatError::Invalid(ir::Invalid::RasterBudget)) => {
            return Err(ReviewError::LimitExceeded("thermal_input"));
        }
        Err(_) => {
            // No parsed source or parser detail is safe to echo. This is not
            // evidence that any particular binding is missing from the job.
            prepared.identity.stock = Some(provenance);
            prepared.block(Verdict::Inconclusive);
            prepared.diagnostics.push(diagnostic(
                "unsupported_source",
                Severity::Error,
                Stage::Import,
                stream,
            ));
            return Ok(None);
        }
    };
    context.checkpoint()?;
    provenance.declared_width_mm = declared_width;
    provenance.declared_height_mm = declared_height;
    if stock_conflict {
        prepared.block(Verdict::Fail);
        prepared.diagnostics.push(diagnostic(
            "stock_conflict",
            Severity::Error,
            Stage::Import,
            format!("{pointer}/stock_mm"),
        ));
    } else if (supplied.is_none() && (declared_width.is_none() || declared_height.is_none()))
        || imported
            .diagnostics
            .iter()
            .any(|item| item.code == "default_stock")
    {
        prepared.block(Verdict::Inconclusive);
        prepared.diagnostics.push(diagnostic(
            "missing_stock",
            Severity::Error,
            Stage::Import,
            &stream,
        ));
    } else {
        provenance.effective_mm = Some(stock(&imported.template));
    }
    prepared.identity.stock = Some(provenance);
    // `require_conversion(false)` still enforces all unresolved migration
    // blockers. An exact token map is mandatory even in exploratory previews.
    let blocked = imported
        .require_conversion(prepared.identity.strict)
        .is_err();
    if blocked {
        prepared.block(Verdict::Inconclusive);
    }
    for issue in imported.diagnostics {
        let (severity, path) = match issue.code.as_str() {
            "default_stock" => continue, // coalesced into missing_stock above
            "unused_token" => {
                prepared.block(Verdict::Fail);
                (Severity::Error, format!("{pointer}/tokens"))
            }
            _ => {
                let severity = match issue.severity {
                    formats::Severity::Unsupported if blocked => Severity::Error,
                    formats::Severity::Info => Severity::Info,
                    _ => Severity::Warning,
                };
                (severity, stream.clone())
            }
        };
        // Location can be the token itself. Only importer-owned codes escape.
        prepared
            .diagnostics
            .push(diagnostic(issue.code, severity, Stage::Import, path));
    }
    Ok(Some(imported.template))
}
