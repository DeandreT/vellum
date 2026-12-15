use editor::studio::{Output, Sample, Studio, StudioError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

impl LocalFile {
    pub fn is_btw(&self) -> bool {
        formats::InputFormat::from_path(std::path::Path::new(&self.name)).ok()
            == Some(formats::InputFormat::Btw)
    }

    pub fn open(&self, studio: &mut Studio, mapping: Option<&Self>) -> Result<(), StudioError> {
        studio.import_with_mappings(
            &self.name,
            &self.bytes,
            "",
            None,
            mapping.map(|file| file.bytes.as_slice()),
            None,
        )
    }
}

pub fn from_params(get: impl Fn(&str) -> Option<String>) -> Result<Studio, StudioError> {
    let sample = get("template")
        .as_deref()
        .and_then(Sample::find)
        .unwrap_or_default();
    let mut studio = Studio::new(sample)?;
    if let Some(output) = get("output").as_deref().and_then(Output::find) {
        studio.output = output;
    }
    if let Some(zoom) = get("zoom").and_then(|zoom| zoom.parse().ok()) {
        studio.set_zoom(zoom);
    }
    studio.grid = get("grid").as_deref() != Some("off");
    if let Some(id) = get("element") {
        let _ = studio.editor.select([id.as_str()]);
    }
    Ok(studio)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use formats::OutputFormat;

    use super::*;

    #[test]
    fn blocked_btw_and_mapping_keep_the_edited_import_and_undo_history() {
        let mut studio = Studio::new(Sample::Bin).unwrap();
        let original = LocalFile {
            name: "carton.vellum".into(),
            bytes: include_bytes!("../../../examples/carton-4x6.vellum").to_vec(),
        };
        original.open(&mut studio, None).unwrap();
        let before = studio.variable_text("destination");
        studio.set_variable("destination", "Dock 9").unwrap();
        let label = LocalFile {
            name: "another.BTW".into(),
            bytes: vec![0xff, 0, 1],
        };
        let invalid = LocalFile {
            name: "mapping.json".into(),
            bytes: b"{".to_vec(),
        };
        assert!(label.is_btw());
        assert!(matches!(
            label.open(&mut studio, Some(&invalid)),
            Err(StudioError::MappingJson(_))
        ));
        assert!(label.open(&mut studio, None).is_err());
        assert_eq!(studio.imported_source(), Some("carton.vellum"));
        assert_eq!(studio.variable_text("destination"), "Dock 9");
        studio.history(false).unwrap();
        assert_eq!(studio.variable_text("destination"), before);
    }

    #[test]
    fn valid_deep_link_restores_selection_and_display_state() {
        let query = BTreeMap::from([
            ("template", "bin"),
            ("element", "bin"),
            ("output", "svg"),
            ("zoom", "135"),
            ("grid", "off"),
        ]);
        let state = from_params(|key| query.get(key).map(|value| (*value).to_owned())).unwrap();
        assert_eq!(state.sample, Some(Sample::Bin));
        assert_eq!(state.selected().unwrap().id, "bin");
        assert_eq!(state.output, Output::Render(OutputFormat::Svg));
        assert_eq!(state.zoom, 135);
        assert!(!state.grid);
    }

    #[test]
    fn stale_query_values_do_not_prevent_opening_the_editor() {
        let query = BTreeMap::from([
            ("template", "missing"),
            ("element", "stale"),
            ("output", "vendor"),
            ("zoom", "8"),
        ]);
        let state = from_params(|key| query.get(key).map(|value| (*value).to_owned())).unwrap();
        assert_eq!(state.sample, Some(Sample::Carton));
        assert!(state.selected().is_none());
        assert_eq!(state.output, Output::Render(OutputFormat::Zpl));
        assert_eq!(state.zoom, 40);
        assert!(state.grid);
    }
}
