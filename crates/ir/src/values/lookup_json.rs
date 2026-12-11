use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
    marker::PhantomData,
};

use serde::{
    Deserialize, Deserializer,
    de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor},
};

use super::{Record, ValueType};

pub(super) fn columns<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, ValueType>, D::Error> {
    UniqueFields::new(Location::Columns).deserialize(deserializer)
}

pub(super) fn rows<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Record>, D::Error> {
    struct Rows;

    impl<'de> Visitor<'de> for Rows {
        type Value = Vec<Record>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a list of lookup rows")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut rows = Vec::new();
            while let Some(row) =
                seq.next_element_seed(UniqueFields::new(Location::Row(rows.len() + 1)))?
            {
                rows.push(row);
            }
            Ok(rows)
        }
    }

    deserializer.deserialize_seq(Rows)
}

enum Location {
    Columns,
    Row(usize),
}

impl fmt::Display for Location {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Columns => formatter.write_str("lookup columns"),
            Self::Row(row) => write!(formatter, "lookup row {row}"),
        }
    }
}

struct UniqueFields<V> {
    location: Location,
    value: PhantomData<V>,
}

impl<V> UniqueFields<V> {
    fn new(location: Location) -> Self {
        Self {
            location,
            value: PhantomData,
        }
    }
}

impl<'de, V: Deserialize<'de>> DeserializeSeed<'de> for UniqueFields<V> {
    type Value = BTreeMap<String, V>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de, V: Deserialize<'de>> Visitor<'de> for UniqueFields<V> {
    type Value = BTreeMap<String, V>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} with unique JSON members", self.location)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut fields = BTreeMap::new();
        while let Some(name) = map.next_key::<String>()? {
            match fields.entry(name) {
                Entry::Occupied(field) => {
                    return Err(A::Error::custom(format_args!(
                        "duplicate member {:?} in {}",
                        field.key(),
                        self.location
                    )));
                }
                Entry::Vacant(field) => {
                    field.insert(map.next_value()?);
                }
            }
        }
        Ok(fields)
    }
}
