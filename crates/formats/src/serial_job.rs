//! Opt-in, job-local numbering. Expansion produces ordinary typed label records;
//! it neither allocates persistent serials nor changes the source or template.
use std::{fmt, io, marker::PhantomData};

use ir::{Record, Template, Value, ValueType};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, SeqAccess, Visitor},
};

use crate::pdf::MAX_BATCH_RECORDS;

// Keep expanded records portable through Studio's list and batch JSON paths.
const MAX_BYTES: usize = 4 * 1024 * 1024;
const SIZE_ERROR: &str = "Split the serial job into batches of at most 4 MiB.";
const COUNT_ERROR: &str = "Supply positive whole counts totaling 1–4096 labels.";

/// Exact variable names on the mapped template, not source column names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SerialRoles {
    pub ordinal: String,
    pub total: String,
    pub parts: Option<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SerialRow {
    pub count: usize,
    #[serde(default, deserialize_with = "unique_record")]
    pub record: Record,
    #[serde(default, deserialize_with = "bounded_list")]
    pub parts: Vec<String>,
}

impl fmt::Debug for SerialRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SerialRow")
            .field("count", &self.count)
            .field("fields", &self.record.len())
            .field("parts", &self.parts.len())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SerialJob {
    pub roles: SerialRoles,
    #[serde(deserialize_with = "bounded_list")]
    pub rows: Vec<SerialRow>,
}

fn unique_record<'de, D: Deserializer<'de>>(d: D) -> Result<Record, D::Error> {
    struct Fields;
    impl<'de> Visitor<'de> for Fields {
        type Value = Record;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a record with distinct field names")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Record, A::Error> {
            let mut record = Record::new();
            while let Some(key) = map.next_key::<String>()? {
                if record.contains_key(&key) {
                    return Err(A::Error::custom("Duplicate source field."));
                }
                record.insert(key, map.next_value()?);
            }
            Ok(record)
        }
    }
    d.deserialize_map(Fields)
}

fn bounded_list<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    struct List<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for List<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of at most 4096 entries")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = seq.next_element()? {
                if items.len() == MAX_BATCH_RECORDS {
                    return Err(A::Error::custom(COUNT_ERROR));
                }
                items.push(item);
            }
            Ok(items)
        }
    }
    d.deserialize_seq(List(PhantomData))
}

// Measure the actual escaped representation without retaining a second copy.
struct Budget(usize);

impl io::Write for Budget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other(SIZE_ERROR))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn valid_text(text: &str) -> bool {
    text.len() <= 1_000_000 && !text.trim().is_empty()
}

impl SerialJob {
    /// Parse a complete local JSON plan. Schema checks follow at expansion,
    /// using the current template so a remapped field cannot silently disappear.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err(SIZE_ERROR.into());
        }
        let job: Self = serde_json::from_slice(bytes).map_err(|err| {
            format!("Invalid serial job at line {}, column {}. Check field names, duplicate keys and value types.", err.line(), err.column())
        })?;
        job.validate_plan()?;
        Ok(job)
    }

    fn validate_plan(&self) -> Result<usize, String> {
        let roles = &self.roles;
        let keys = [&roles.ordinal, &roles.total]
            .into_iter()
            .chain(&roles.parts);
        if keys.clone().any(|key| {
            key.is_empty()
                || key.len() > 256
                || key.trim() != key
                || key.chars().any(char::is_control)
        }) || roles.ordinal == roles.total
            || roles
                .parts
                .as_ref()
                .is_some_and(|key| key == &roles.ordinal || key == &roles.total)
        {
            return Err("Choose distinct, nonblank mapped fields for the serial roles.".into());
        }
        if !(1..=MAX_BATCH_RECORDS).contains(&self.rows.len()) {
            return Err(COUNT_ERROR.into());
        }
        if roles.parts.is_none() && (self.rows.len() != 1 || !self.rows[0].record.is_empty()) {
            return Err(
                "For one numbered sequence, supply one count without source fields.".into(),
            );
        }
        let mut labels = 0;
        for (i, row) in self.rows.iter().enumerate() {
            let n = i + 1;
            if row.count == 0 || row.count > MAX_BATCH_RECORDS - labels {
                return Err(format!("Row {n}: {COUNT_ERROR}"));
            }
            labels += row.count;
            if keys.clone().any(|key| row.record.contains_key(key)) {
                return Err(format!(
                    "Row {n}: remove generated fields from the source record."
                ));
            }
            if roles.parts.is_some() {
                if row.parts.len() != row.count {
                    return Err(format!(
                        "Row {n}: supply exactly {} parts values.",
                        row.count
                    ));
                }
                if let Some(index) = row.parts.iter().position(|part| !valid_text(part)) {
                    return Err(format!(
                        "Row {n}, box {}: supply nonblank parts text of at most 1,000,000 bytes.",
                        index + 1
                    ));
                }
            } else if !row.parts.is_empty() {
                return Err("Choose a parts field before supplying per-label values.".into());
            }
        }
        Ok(labels)
    }

    /// Generate a single sequence, or restart at one for each source row
    /// with its own ordered parts inputs. Failure never returns a partial job.
    pub fn expand(&self, template: &Template) -> Result<Vec<Record>, String> {
        let labels = self.validate_plan()?;
        template.validate().map_err(|e| e.to_string())?;
        let roles = &self.roles;
        let schema = &template.variables;
        let kind = |key: &str| schema.get(key).map(|v| v.kind);
        if kind(&roles.ordinal) != Some(ValueType::Integer)
            || kind(&roles.total) != Some(ValueType::Integer)
            || roles
                .parts
                .as_ref()
                .is_some_and(|key| kind(key) != Some(ValueType::Text))
        {
            return Err(
                "Map ordinal and total to integer fields and parts to a text field.".into(),
            );
        }

        let first = &self.rows[0].record;
        for (key, variable) in schema {
            if key != &roles.ordinal
                && key != &roles.total
                && Some(key) != roles.parts.as_ref()
                && variable.default.is_none()
                && !first.contains_key(key)
            {
                return Err(format!("Row 1: supply the required field {key:?}."));
            }
        }
        for (i, row) in self.rows.iter().enumerate() {
            let n = i + 1;
            if row.record.keys().ne(first.keys()) {
                return Err(format!(
                    "Row {n}: supply the same mapped source fields on every row."
                ));
            }
            expr::Bindings::new(schema, &row.record).map_err(|e| format!("Row {n}: {e}"))?;
            for (key, value) in &row.record {
                if matches!(value, Value::Text(text) if !valid_text(text)) {
                    return Err(format!(
                        "Row {n}: supply nonblank text of at most 1,000,000 bytes for {key:?}."
                    ));
                }
            }
        }

        // Reserve both brackets and the commas before adding any records.
        let mut budget = Budget(MAX_BYTES - labels - 1);
        let mut records = Vec::with_capacity(labels);
        for row in &self.rows {
            for index in 0..row.count {
                let mut record = row.record.clone();
                record.insert(roles.ordinal.clone(), Value::Integer((index + 1) as i64));
                record.insert(roles.total.clone(), Value::Integer(row.count as i64));
                if let Some(key) = &roles.parts {
                    record.insert(key.clone(), Value::Text(row.parts[index].clone()));
                }
                serde_json::to_writer(&mut budget, &record).map_err(|_| SIZE_ERROR.to_owned())?;
                records.push(record);
            }
        }
        // Resolve all visible text before exposing even the first preview.
        // Reuse batch work limits and placement, including profile offsets.
        let budget = crate::pdf::Pdf::for_batch();
        for (i, record) in records.iter().enumerate() {
            let scene = crate::scene::Scene::from_validated(
                template,
                record,
                crate::OutputFormat::Pdf,
                |bytes| budget.charge(bytes),
            )
            .map_err(|e| format!("Label {}: {e}", i + 1))?;
            if let Some(item) = scene.items.iter().find(|item| {
                matches!(
                    item.resolved,
                    crate::scene::Resolved::Text(..) | crate::scene::Resolved::ShapedText(_)
                ) && item.paint_bounds().crosses_page(scene.width, scene.height)
            }) {
                return Err(format!(
                    "Label {}: text on layer {:?} crosses the stock edge. Shorten the value or adjust the layout.",
                    i + 1,
                    item.element.name
                ));
            }
        }
        Ok(records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InputFormat, ingest::Builder};
    use ir::Variable;

    fn template(packaging: bool) -> Template {
        let mut t = Builder::new(InputFormat::Btw, "Numbered labels", 75., 25.)
            .unwrap()
            .template;
        let mut add = |key: &str, kind| {
            t.variables.insert(
                key.into(),
                Variable {
                    kind,
                    default: None,
                },
            );
        };
        add("position", ValueType::Integer);
        add("quantity", ValueType::Integer);
        if packaging {
            add("contents", ValueType::Text);
            add("order", ValueType::Text);
            add("line", ValueType::Text);
            add("ship", ValueType::Date);
        }
        t
    }

    fn sequence() -> SerialJob {
        SerialJob::parse(
            br#"{"roles":{"ordinal":"position","total":"quantity"},"rows":[{"count":3}]}"#,
        )
        .unwrap()
    }

    fn boxes() -> SerialJob {
        let row = |line: &str, parts: &[&str]| SerialRow {
            count: parts.len(),
            record: Record::from([
                ("order".into(), Value::Text("0021".into())),
                ("line".into(), Value::Text(line.into())),
                ("ship".into(), Value::Date("2032-02-29".into())),
            ]),
            parts: parts.iter().map(|s| s.to_string()).collect(),
        };
        SerialJob {
            roles: SerialRoles {
                ordinal: "position".into(),
                total: "quantity".into(),
                parts: Some("contents".into()),
            },
            rows: vec![row("A", &["7", "8"]), row("B", &["9"])],
        }
    }

    #[test]
    fn count_only_job() {
        let t = template(false);
        let job = sequence();
        let labels = job.expand(&t).unwrap();
        assert_eq!(labels.len(), 3);
        for (n, record) in (1..=3).zip(&labels) {
            assert_eq!(record["position"], Value::Integer(n));
            assert_eq!(record["quantity"], Value::Integer(3));
            assert_eq!(record.len(), 2);
        }
        assert_eq!(labels, job.expand(&t).unwrap());
        assert!(job.rows[0].record.is_empty());
        // A one-digit preview can fit even though the last label would clip.
        let mut b = Builder::new(InputFormat::Btw, "Narrow", 75., 25.).unwrap();
        b.template.variables = t.variables;
        b.push(
            crate::ingest::bounds(72., 1., 3., 5.).unwrap(),
            ir::Content::Field {
                value: ir::Expr::Field("position".into()),
                style: crate::ingest::text_style(4.).unwrap(),
            },
        );
        let mut wider = job;
        wider.rows[0].count = 9;
        assert!(wider.expand(&b.template).is_ok());
        wider.rows[0].count = 10;
        assert!(wider.expand(&b.template).unwrap_err().contains("Label 10"));
    }

    #[test]
    fn remapped_boxes_reset_and_preserve_inputs() {
        let t = template(true);
        let job = boxes();
        let original = job.clone();
        let bytes = serde_json::to_vec(&job).unwrap();
        assert_eq!(SerialJob::parse(&bytes).unwrap(), original);
        let mut labels = job.expand(&t).unwrap();
        assert_eq!(labels.len(), 3);
        for (record, (source, n, total, parts)) in
            labels
                .iter_mut()
                .zip([(0, 1, 2, "7"), (0, 2, 2, "8"), (1, 1, 1, "9")])
        {
            assert_eq!(record.remove("position"), Some(Value::Integer(n)));
            assert_eq!(record.remove("quantity"), Some(Value::Integer(total)));
            assert_eq!(record.remove("contents"), Some(Value::Text(parts.into())));
            assert_eq!(record, &original.rows[source].record);
        }
        assert_eq!(job, original);
    }

    #[test]
    fn invalid_roles_and_rows_fail_atomically() {
        let t = template(true);
        let invalid: &[fn(&mut SerialJob)] = &[
            |j| j.roles.ordinal = "quantity".into(),
            |j| j.roles.total = "missing".into(),
            |j| j.roles.ordinal = " ".into(),
            |j| j.roles.parts = Some("position".into()),
            |j| j.roles.total = "contents".into(),
            |j| j.roles.parts = None,
            |j| j.rows.clear(),
            |j| j.rows[1].count = usize::MAX,
            |j| j.rows[0].count = 0,
            |j| j.rows[1].parts.clear(),
            |j| j.rows[1].parts.push("10".into()),
            |j| j.rows[1].parts[0] = " \t".into(),
            |j| j.rows[1].parts[0] = "9".repeat(1_000_001),
            |j| {
                j.rows[1].record.remove("line");
            },
            |j| {
                j.rows[1]
                    .record
                    .insert("ship".into(), Value::Date("2031-02-29".into()));
            },
            |j| {
                j.rows[1].record.insert("line".into(), Value::Integer(4));
            },
            |j| {
                j.rows[1]
                    .record
                    .insert("order".into(), Value::Text(String::new()));
            },
            |j| {
                for row in &mut j.rows {
                    row.record.remove("order");
                }
            },
            |j| {
                for row in &mut j.rows {
                    row.record.insert("extra".into(), Value::Boolean(false));
                }
            },
        ];
        for (i, change) in invalid.iter().enumerate() {
            let mut job = boxes();
            change(&mut job);
            assert!(job.expand(&t).is_err(), "case {i}");
        }
        for name in ["position", "quantity", "contents"] {
            let mut job = boxes();
            job.rows[1].record.insert(name.into(), Value::Integer(1));
            assert!(job.expand(&t).is_err());
        }
        let mut job = sequence();
        job.rows.push(job.rows[0].clone());
        assert!(job.expand(&template(false)).is_err());
        job.rows.pop();
        job.rows[0].parts = vec!["extra".into(); 3];
        assert!(job.expand(&template(false)).is_err());
    }

    #[test]
    fn strict_plan_json() {
        for invalid in [
            r#"{}"#,
            r#"{"roles":{"ordinal":"x","total":"y"},"rows":[]}"#,
            r#"{"roles":{"ordinal":"x","ordinal":"z","total":"y"},"rows":[{"count":1}]}"#,
            r#"{"roles":{"ordinal":"x","total":"y","other":"z"},"rows":[{"count":1}]}"#,
            r#"{"roles":{"ordinal":"x","total":"y"},"rows":[{"count":1,"count":2}]}"#,
            r#"{"roles":{"ordinal":"x","total":"y"},"rows":[{"count":1,"file":"a"}]}"#,
            r#"{"roles":{"ordinal":"x","total":"y"},"rows":[{"count":1}],"rows":[{"count":2}]}"#,
            r#"{"roles":{"ordinal":"x","total":"y","parts":"p"},"rows":[{"count":1,"parts":["a"],"record":{"k":{"type":"integer","value":1},"\u006b":{"type":"integer","value":2}}}]}"#,
        ] {
            assert!(SerialJob::parse(invalid.as_bytes()).is_err());
        }
        for count in ["0", "-1", "1.5", "null", r#""2""#, "18446744073709551616"] {
            let invalid = format!(
                r#"{{"roles":{{"ordinal":"x","total":"y"}},"rows":[{{"count":{count}}}]}}"#
            );
            assert!(SerialJob::parse(invalid.as_bytes()).is_err());
        }
        assert!(SerialJob::parse(&vec![b' '; MAX_BYTES + 1]).is_err());
    }

    #[test]
    fn record_and_portable_byte_limits() {
        let mut job = sequence();
        job.rows[0].count = MAX_BATCH_RECORDS;
        assert_eq!(
            job.expand(&template(false)).unwrap().len(),
            MAX_BATCH_RECORDS
        );
        job.rows[0].count += 1;
        assert!(job.expand(&template(false)).is_err());

        let mut job = boxes();
        let t = template(true);
        job.rows[0].count = MAX_BATCH_RECORDS;
        job.rows[0].parts = vec!["1".into(); MAX_BATCH_RECORDS];
        assert!(job.expand(&t).is_err()); // overflow is across source rows

        // A compact source can exceed the portable limit after repetition
        // and JSON escaping. Include every comma and both array brackets.
        job.rows.truncate(1);
        let row = &mut job.rows[0];
        row.count = 5;
        row.parts = vec!["A".into(); 5];
        row.record
            .insert("order".into(), Value::Text("\"".repeat(400_000)));
        let bytes = serde_json::to_vec(&job.expand(&t).unwrap()).unwrap().len();
        job.rows[0].parts[0].push_str(&"x".repeat(MAX_BYTES - bytes));
        let exact = job.expand(&t).unwrap();
        assert_eq!(serde_json::to_vec(&exact).unwrap().len(), MAX_BYTES);
        job.rows[0].parts[0].push('!');
        assert_eq!(job.expand(&t).unwrap_err(), SIZE_ERROR);
    }
}
