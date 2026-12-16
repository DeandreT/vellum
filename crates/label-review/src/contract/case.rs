use std::{collections::BTreeMap, fmt, marker::PhantomData};

use ir::{Bounds, Record, ValueType};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, Visitor},
};
use serde_json::value::RawValue;

use super::{Target, present};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VerificationSchema {
    #[default]
    #[serde(rename = "vellum.verification.v1")]
    V1,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationSuite {
    pub schema: VerificationSchema,
    pub target: Target,
    pub requirements: Vec<Requirement>,
    pub cases: Vec<VerificationCase>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationCase {
    pub id: String,
    pub data: CaseData,
    /// Exact whole-channel values in source order, keyed by emitted requirement ID.
    #[serde(default, deserialize_with = "unique_map")]
    pub expected: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub exclude_from_binding: Vec<String>,
}

/// A malformed record fails this case, not the suite. Keep invalid JSON values
/// intact for replay: round-tripping through Value could lose duplicate keys and
/// turn a rejected table into a different, valid one. Never echo these in reports.
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum CaseData {
    Record(Record),
    Invalid(Box<RawValue>),
}

impl CaseData {
    /// Structural decoding only. The evaluator must still validate types, dates,
    /// table keys and defaults before applying exclusions or binding the record.
    pub fn record(&self) -> Option<&Record> {
        match self {
            Self::Record(record) => Some(record),
            Self::Invalid(_) => None,
        }
    }
}

impl From<Record> for CaseData {
    fn from(data: Record) -> Self {
        Self::Record(data)
    }
}

impl<'de> Deserialize<'de> for CaseData {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Input(#[serde(deserialize_with = "unique_map")] Record);

        let raw = Box::<RawValue>::deserialize(deserializer)?;
        Ok(match serde_json::from_str(raw.get()) {
            Ok(Input(record)) => Self::Record(record),
            Err(_) => Self::Invalid(raw),
        })
    }
}

/// Count the original `/<field>/value/rows` arrays even when bad cells or duplicate
/// object members prevented typed decoding. Borrow each subtree, without building
/// a second untyped tree (which would also silently discard duplicate keys).
pub(super) fn malformed_rows(raw: &RawValue) -> usize {
    use serde::de::IgnoredAny;

    struct Members(Option<&'static str>, fn(&RawValue) -> usize);

    impl<'de> Visitor<'de> for Members {
        type Value = usize;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a record, value or table object")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<usize, A::Error> {
            let mut rows = 0;
            while let Some((key, value)) = map.next_entry::<String, &RawValue>()? {
                if self.0.is_none_or(|wanted| wanted == key) {
                    rows += (self.1)(value);
                }
            }
            Ok(rows)
        }
    }

    fn count(raw: &RawValue, members: Members) -> usize {
        serde_json::Deserializer::from_str(raw.get())
            .deserialize_map(members)
            .unwrap_or_default()
    }

    fn rows(raw: &RawValue) -> usize {
        serde_json::from_str::<Vec<IgnoredAny>>(raw.get()).map_or(0, |items| items.len())
    }

    fn table(raw: &RawValue) -> usize {
        count(raw, Members(Some("rows"), rows))
    }

    count(
        raw,
        Members(None, |v| count(v, Members(Some("value"), table))),
    )
}

/// Serde's standard BTreeMap deserializer otherwise silently uses the last value.
pub(super) fn unique_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<String, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct Fields<V>(PhantomData<V>);
    impl<'de, V: Deserialize<'de>> Visitor<'de> for Fields<V> {
        type Value = BTreeMap<String, V>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object with unique field names")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut fields = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if fields.insert(key, value).is_some() {
                    return Err(A::Error::custom("duplicate field"));
                }
            }
            Ok(fields)
        }
    }
    deserializer.deserialize_map(Fields(PhantomData))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    pub id: String,
    pub check: Check,
    pub binding: Binding,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub channel: Option<Channel>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub element_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub region_mm: Option<Bounds>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub case_ids: Option<Vec<String>>,
}

impl Requirement {
    pub fn applies_to(&self, case_id: &str) -> bool {
        self.case_ids
            .as_ref()
            .is_none_or(|ids| ids.iter().any(|id| id == case_id))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    Provided,
    Emitted,
    Absent,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Binding {
    Field { field: String },
    Column { table: String, column: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Text,
    Barcode,
    Caption,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Value,
    Selector,
    Condition,
    Position,
}

/// A possible dependency, not evidence that the element was emitted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingUse {
    pub binding: Binding,
    pub role: Role,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub channel: Option<Channel>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub column_type: Option<ValueType>,
    #[serde(default)]
    pub is_row_field: bool,
}

impl From<ir::BindingPath> for Binding {
    fn from(path: ir::BindingPath) -> Self {
        match path {
            ir::BindingPath::Field(field) => Self::Field { field },
            ir::BindingPath::Column { table, column } => Self::Column { table, column },
        }
    }
}

impl From<ir::BindingChannel> for Channel {
    fn from(channel: ir::BindingChannel) -> Self {
        match channel {
            ir::BindingChannel::Text => Self::Text,
            ir::BindingChannel::Barcode => Self::Barcode,
            ir::BindingChannel::Caption => Self::Caption,
        }
    }
}

impl From<ir::BindingRole> for Role {
    fn from(role: ir::BindingRole) -> Self {
        match role {
            ir::BindingRole::Value => Self::Value,
            ir::BindingRole::Selector => Self::Selector,
            ir::BindingRole::Condition => Self::Condition,
            ir::BindingRole::Position => Self::Position,
        }
    }
}

impl From<ir::BindingDependency> for BindingUse {
    fn from(input: ir::BindingDependency) -> Self {
        Self {
            binding: input.binding.into(),
            role: input.role.into(),
            channel: input.channel.map(Into::into),
            column_type: input.column_type,
            is_row_field: input.is_row_field,
        }
    }
}
