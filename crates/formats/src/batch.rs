use std::borrow::Cow;

use ir::{Record, Sha256Digest, Template};

use crate::{Compiled, Diagnostic, FormatError, OutputFormat, pdf::Pdf, scene::Scene};

/// Optional pages for one label batch. Back pages follow their paired front.
/// A separator uses its own defaults and precedes the batch.
#[derive(Default)]
pub struct BatchPages<'a> {
    pub back: Option<&'a Template>,
    pub separator: Option<&'a Template>,
}

pub fn compile_batch_pdf<'a>(
    front: &'a Template,
    records: &[Record],
    pages: BatchPages<'a>,
) -> Result<Compiled, FormatError> {
    front.validate()?;
    if records.is_empty() || records.len() > crate::pdf::MAX_BATCH_RECORDS {
        return Err(FormatError::render(
            "batch",
            format!("supply 1 to {} records", crate::pdf::MAX_BATCH_RECORDS),
        ));
    }
    let stock = front.stock.page_size();
    for (name, template) in [("back", pages.back), ("separator", pages.separator)] {
        if let Some(template) = template {
            template.validate()?;
            if template.stock.page_size() != stock {
                return Err(FormatError::render(
                    name,
                    "use the same oriented stock dimensions as the front label",
                ));
            }
        }
    }

    let mut pdf = Pdf::for_batch();
    let mut diagnostics = Vec::new();
    if let Some(separator) = pages.separator {
        paint(
            &mut pdf,
            separator,
            &Record::new(),
            "separator",
            &mut diagnostics,
        )?;
        if pages.back.is_some() {
            let blank = pdf.page(stock.0.mm(), stock.1.mm())?;
            pdf.add_page(blank)?;
        }
    }
    for (index, record) in records.iter().enumerate() {
        let index = index + 1;
        if let Some(name) = record.keys().find(|name| {
            !front.variables.contains_key(*name)
                && !pages
                    .back
                    .is_some_and(|back| back.variables.contains_key(*name))
        }) {
            return Err(FormatError::render(
                format!("record {index}"),
                format!("neither face declares field {name:?}"),
            ));
        }
        for (label, template) in [("front", Some(front)), ("back", pages.back)] {
            if let Some(template) = template {
                paint(
                    &mut pdf,
                    template,
                    record,
                    &format!("record {index} {label}"),
                    &mut diagnostics,
                )?;
            }
        }
    }
    let bytes = pdf.finish()?;
    Ok(Compiled {
        format: OutputFormat::Pdf,
        sha256: Sha256Digest::of(&bytes),
        bytes,
        diagnostics,
    })
}

fn paint<'a>(
    pdf: &mut Pdf<'a>,
    template: &'a Template,
    record: &Record,
    location: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), FormatError> {
    let record = if record
        .keys()
        .all(|name| template.variables.contains_key(name))
    {
        Cow::Borrowed(record)
    } else {
        Cow::Owned(
            record
                .iter()
                .filter(|(name, _)| template.variables.contains_key(*name))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        )
    };
    let result = (|| {
        let mut scene = Scene::from_validated(template, &record, OutputFormat::Pdf, |bytes| {
            pdf.charge(bytes)
        })?;
        let mut page = pdf.page(scene.width, scene.height)?;
        pdf.paint(&mut page, &mut scene, None)?;
        pdf.add_page(page)?;
        for mut item in scene.diagnostics {
            item.location = format!("{location} · {}", item.location);
            diagnostics.push(item);
        }
        Ok::<_, FormatError>(())
    })();
    result.map_err(|error| FormatError::render(location, error))
}
