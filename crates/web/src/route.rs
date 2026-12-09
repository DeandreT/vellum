use editor::studio::{Output, Sample, Studio, StudioError};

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
