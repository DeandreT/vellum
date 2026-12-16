use std::{collections::BTreeSet, io};

use ir::{Length, Record, Sha256Digest, Value};
use serde::Serialize;

use super::{
    Binding, CaseData, Check, FragmentState, Identity, InspectRequest, MAX_CASES, MAX_INPUT_ROWS,
    MAX_REQUEST_BYTES, MAX_REQUIREMENTS, MAX_RESPONSE_BYTES, PreviewRequest, ReviewError, Source,
    Target, ThermalSource, TranslationDocument, TranslationIdentity, TranslationV1,
    VerificationSuite, VerifyRequest,
};

/// Compact typed JSON in declaration order, with BTreeMap keys sorted, effective
/// request defaults and original array order. Not a digest of an HTTP envelope.
/// Undecodable case data is retained verbatim, including any duplicate fields.
pub fn canonical_sha256<T: Serialize + ?Sized>(value: &T) -> Result<Sha256Digest, ReviewError> {
    let bytes = serde_json::to_vec(value).map_err(|_| ReviewError::Serialization)?;
    Ok(Sha256Digest::of(&bytes))
}

/// Stop serializing at the limit instead of buffering an oversized body in RAM.
struct CountBytes {
    limit: usize,
    total: usize,
}

impl io::Write for CountBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.total = self.total.saturating_add(bytes.len());
        if self.total > self.limit {
            return Err(io::Error::other("review size limit"));
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn check_size<T: Serialize>(
    value: &T,
    limit: usize,
    name: &'static str,
) -> Result<(), ReviewError> {
    let mut counter = CountBytes { limit, total: 0 };
    let result = serde_json::to_writer(&mut counter, value);
    if counter.total > limit {
        return Err(ReviewError::LimitExceeded(name));
    }
    result.map_err(|_| ReviewError::Serialization)
}

pub fn check_response_size<T: Serialize>(response: &T) -> Result<(), ReviewError> {
    check_size(response, MAX_RESPONSE_BYTES, "response_bytes")
}

fn request<T: Serialize>(request: &T, source: &Source) -> Result<(), ReviewError> {
    check_size(request, MAX_REQUEST_BYTES, "request_bytes")?;
    source.validate()
}

impl InspectRequest {
    pub fn validate(&self) -> Result<(), ReviewError> {
        request(self, &self.source)
    }

    pub fn identity(&self) -> Result<Identity, ReviewError> {
        identity(self, &self.source, self.strict)
    }
}

impl PreviewRequest {
    pub fn validate(&self) -> Result<(), ReviewError> {
        request(self, &self.source)?;
        self.target.validate()?;
        check_rows(record_rows(&self.data))
    }

    pub fn identity(&self) -> Result<Identity, ReviewError> {
        identity(self, &self.source, self.strict)
    }
}

impl VerifyRequest {
    pub fn validate(&self) -> Result<(), ReviewError> {
        request(self, &self.source)?;
        self.suite.validate()
    }

    pub fn identity(&self) -> Result<Identity, ReviewError> {
        identity(self, &self.source, true)
    }
}

/// Start with wire provenance only. The engine fills in verified package,
/// canonical template and decoded stream digests and authoritative stock facts.
fn identity<T: Serialize>(
    request: &T,
    source: &Source,
    strict: bool,
) -> Result<Identity, ReviewError> {
    Ok(Identity {
        contract_version: "vellum.review.v1".into(),
        engine_version: option_env!("VELLUM_BUILD_VERSION")
            .unwrap_or(env!("CARGO_PKG_VERSION"))
            .into(),
        source_kind: source.kind(),
        strict,
        input_sha256: canonical_sha256(request)?,
        template_sha256: None,
        package_sha256: None,
        thermal_sha256: None,
        translation: match source {
            Source::Translation { translation: t } => Some(TranslationIdentity {
                translator: t.translator.clone(),
                original_sha256: t.original_sha256.clone(),
                mapping_sha256: t.mapping_sha256.clone(),
                document_sha256: t.document_sha256.clone(),
                adapter_reported: true,
                stream_sha256: t.metadata.stream_sha256.clone(),
                stock: t.metadata.stock.clone(),
            }),
            _ => None,
        },
        stock: None,
    })
}

impl Target {
    pub fn validate(&self) -> Result<(), ReviewError> {
        if !matches!(self.dpi.get(), 203 | 300 | 600) {
            return Err(ReviewError::InvalidRequest("target.dpi"));
        }
        Ok(())
    }
}

impl Source {
    /// Structural checks only. The engine owns package verification, import and
    /// interpretation failures. Never resolve a stored version from this method.
    pub fn validate(&self) -> Result<(), ReviewError> {
        match self {
            Self::StoredVersion(pin) => {
                if pin.label_id.is_nil() || !(1..=i64::MAX as u64).contains(&pin.revision_number) {
                    return Err(ReviewError::InvalidRequest("/source"));
                }
            }
            Self::Template { template } => template
                .validate()
                .map_err(|_| ReviewError::InvalidRequest("/source/template"))?,
            Self::Package { .. } => (),
            Self::Thermal(source) => source.validate()?,
            Self::Translation { translation } => translation.validate()?,
        }
        Ok(())
    }
}

impl ThermalSource {
    fn validate(&self) -> Result<(), ReviewError> {
        if self.tokens.len() > 256
            || self
                .tokens
                .iter()
                .any(|(token, field)| token.is_empty() || !name(field))
        {
            return Err(ReviewError::InvalidRequest("/source/tokens"));
        }
        if self.stock_mm.is_some_and(|stock| !stock.valid()) {
            return Err(ReviewError::InvalidRequest("/source/stock_mm"));
        }
        self.decode()?;
        Ok(())
    }
}

impl super::StockMm {
    fn valid(self) -> bool {
        self.width > Length::ZERO && self.height > Length::ZERO
    }
}

impl TranslationV1 {
    pub fn validate(&self) -> Result<(), ReviewError> {
        if self.metadata.stock.as_ref().is_some_and(|stock| {
            stock.supplied_mm.is_some_and(|mm| !mm.valid())
                || stock.effective_mm.is_some_and(|mm| !mm.valid())
        }) {
            return Err(ReviewError::InvalidRequest(
                "/source/translation/metadata/stock",
            ));
        }
        if !name(&self.translator.name) || !name(&self.translator.version) {
            return Err(ReviewError::InvalidRequest(
                "/source/translation/translator",
            ));
        }
        if self.document.sha256()? != self.document_sha256 {
            return Err(ReviewError::InvalidRequest(
                "/source/translation/document_sha256",
            ));
        }
        let elements = match &self.document {
            TranslationDocument::Template { template } => {
                template.validate().map_err(|_| {
                    ReviewError::InvalidRequest("/source/translation/document/template")
                })?;
                Some(
                    template
                        .elements
                        .iter()
                        .map(|e| &e.id)
                        .collect::<BTreeSet<_>>(),
                )
            }
            TranslationDocument::Thermal(source) => {
                source.validate()?;
                // Active thermal references can only be checked after import.
                None
            }
        };
        let mut ids = BTreeSet::new();
        for fragment in &self.fragments {
            if !name(&fragment.id)
                || !ids.insert(&fragment.id)
                || fragment.span.start >= fragment.span.end
                || !unique_names(&fragment.element_ids)
                || fragment.bindings.iter().any(|usage| !usage.binding.valid())
                || (fragment.state == FragmentState::Active
                    && elements
                        .as_ref()
                        .is_some_and(|ids| fragment.element_ids.iter().any(|id| !ids.contains(id))))
            {
                return Err(ReviewError::InvalidRequest("/source/translation/fragments"));
            }
        }
        Ok(())
    }
}

fn name(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control) && value.chars().count() <= 256
}

fn unique_names(values: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    values.iter().all(|value| name(value) && seen.insert(value))
}

impl Binding {
    fn valid(&self) -> bool {
        match self {
            Self::Field { field } => name(field),
            Self::Column { table, column } => name(table) && name(column),
        }
    }

    fn accepts_expected_count(&self, data: &CaseData, count: usize) -> bool {
        let Self::Column { table, .. } = self else {
            return count == 1;
        };
        // Only a valid input table determines cardinality. Missing or malformed
        // data is a case finding, not a reason to reject its peers.
        let Some(Value::LookupTable(input)) = data.record().and_then(|record| record.get(table))
        else {
            return true;
        };
        count == input.rows.len() || input.validate().is_err()
    }
}

impl VerificationSuite {
    /// Check references and expected counts before resolving a stored source.
    /// Absent design elements must still reach the evaluator as missing output.
    pub fn validate(&self) -> Result<(), ReviewError> {
        self.target.validate()?;
        if self.cases.len() > MAX_CASES || self.requirements.len() > MAX_REQUIREMENTS {
            return Err(ReviewError::LimitExceeded("suite_size"));
        }
        if self.cases.is_empty() || self.requirements.is_empty() {
            return Err(ReviewError::InvalidRequest("/suite"));
        }
        let mut cases = BTreeSet::new();
        let mut rows = 0;
        for case in &self.cases {
            if !name(&case.id)
                || !cases.insert(&case.id)
                || !unique_names(&case.exclude_from_binding)
            {
                return Err(ReviewError::InvalidRequest("/suite/cases"));
            }
            rows += input_rows(&case.data);
            check_rows(rows)?;
        }
        let mut ids = BTreeSet::new();
        for requirement in &self.requirements {
            if !name(&requirement.id)
                || !ids.insert(&requirement.id)
                || !requirement.binding.valid()
                || requirement.element_id.as_ref().is_some_and(|id| !name(id))
                || requirement.region_mm.is_some_and(|r| {
                    r.x < Length::ZERO
                        || r.y < Length::ZERO
                        || r.width <= Length::ZERO
                        || r.height <= Length::ZERO
                })
                || (requirement.check == Check::Emitted && requirement.channel.is_none())
                || (requirement.check == Check::Provided
                    && (requirement.channel.is_some()
                        || requirement.element_id.is_some()
                        || requirement.region_mm.is_some()))
                || requirement.case_ids.as_ref().is_some_and(|scope| {
                    scope.is_empty()
                        || !unique_names(scope)
                        || scope.iter().any(|id| !cases.contains(id))
                })
            {
                return Err(ReviewError::InvalidRequest("/suite/requirements"));
            }
        }
        for case in &self.cases {
            let applies = |r: &super::Requirement| r.applies_to(&case.id);
            if !self.requirements.iter().any(applies) {
                return Err(ReviewError::InvalidRequest("/suite/cases"));
            }
            for (id, values) in &case.expected {
                if !self.requirements.iter().any(|r| {
                    r.id == *id
                        && r.check == Check::Emitted
                        && applies(r)
                        && r.binding.accepts_expected_count(&case.data, values.len())
                }) {
                    return Err(ReviewError::InvalidRequest("/suite/cases/expected"));
                }
            }
        }
        Ok(())
    }
}

fn check_rows(rows: usize) -> Result<(), ReviewError> {
    if rows > MAX_INPUT_ROWS {
        return Err(ReviewError::LimitExceeded("input_rows"));
    }
    Ok(())
}

fn record_rows(record: &Record) -> usize {
    record
        .values()
        .map(|value| match value {
            Value::LookupTable(table) => table.rows.len(),
            _ => 0,
        })
        .sum()
}

fn input_rows(data: &CaseData) -> usize {
    match data {
        CaseData::Record(record) => record_rows(record),
        CaseData::Invalid(raw) => super::case::malformed_rows(raw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_expectations_are_checked_without_resolving_the_pin() {
        let pin: InspectRequest =
            serde_json::from_str(include_str!("../../fixtures/inspect-stored.json")).unwrap();
        let mut request = VerifyRequest {
            source: pin.source,
            suite: serde_json::from_str(include_str!("../../fixtures/suite-seats.json")).unwrap(),
        };
        let mismatch = Err(ReviewError::InvalidRequest("/suite/cases/expected"));
        for (count, result) in [(1, mismatch), (2, Ok(())), (3, mismatch)] {
            let values = ["B7", "B8", "B9"]
                .into_iter()
                .take(count)
                .map(String::from)
                .collect();
            request.suite.cases[0]
                .expected
                .insert("seat-line".into(), values);
            assert_eq!(request.suite.validate(), result);
            assert_eq!(request.validate(), result);
        }

        // A duplicate key makes the table invalid; even its decoded row count
        // must not turn a bad sample into a suite-wide rejection.
        let CaseData::Record(record) = &mut request.suite.cases[0].data else {
            unreachable!()
        };
        let Some(Value::LookupTable(table)) = record.get_mut("tickets") else {
            unreachable!()
        };
        table.rows[1].insert("id".into(), Value::Text("01".into()));
        request.validate().unwrap();
        request.suite.cases[0].data = serde_json::from_str("null").unwrap();
        request.validate().unwrap();
    }
}
