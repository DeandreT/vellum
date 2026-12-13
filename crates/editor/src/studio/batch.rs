use std::path::Path;

use formats::{BatchPages, FormatError, compile_batch_pdf};
use ir::{RevisionPackage, Template};

use super::{Artifact, StudioError, sheet::parse_records};

pub fn batch_artifact(
    front: &Template,
    records: &[u8],
    back: Option<(&str, &[u8])>,
    separator: Option<(&str, &[u8])>,
) -> Result<Artifact, StudioError> {
    let records = parse_records("Batch records", records)?;
    let back = back.map(read_template).transpose()?;
    let separator = separator.map(read_template).transpose()?;
    Ok(compile_batch_pdf(
        front,
        &records,
        BatchPages {
            back: back.as_ref(),
            separator: separator.as_ref(),
        },
    )?
    .into())
}

fn read_template((name, bytes): (&str, &[u8])) -> Result<Template, StudioError> {
    if bytes.len() > formats::MAX_INPUT_BYTES {
        return Err(FormatError::InputTooLarge.into());
    }
    let extension = Path::new(name).extension().and_then(|ext| ext.to_str());
    if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("vpack")) {
        let package: RevisionPackage = serde_json::from_slice(bytes)?;
        return Ok(package.verify()?);
    }
    if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("vellum")) {
        return Ok(Template::from_json(bytes)?);
    }
    Err(StudioError::Input {
        field: "Batch layout".into(),
        expected: "an editable .vellum design or .vpack revision package",
    })
}
