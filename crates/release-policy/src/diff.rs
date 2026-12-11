use std::collections::BTreeMap;

use ir::{Invalid, RevisionPackage, Sha256Digest, Value, Variable};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Added(String),
    Removed(String),
    Updated(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageDiff {
    pub before: Sha256Digest,
    pub after: Sha256Digest,
    pub name_changed: bool,
    pub stock_changed: bool,
    pub variables: Vec<Change>,
    pub layers: Vec<Change>,
    pub layer_order_changed: bool,
}

/// Compare verified retained package bytes. Existing layers are paired by ID;
/// reordering them matters even when their individual properties are unchanged.
pub fn diff_packages(before: &[u8], after: &[u8]) -> Result<PackageDiff, Invalid> {
    let old = serde_json::from_slice::<RevisionPackage>(before)?.verify()?;
    let new = serde_json::from_slice::<RevisionPackage>(after)?.verify()?;
    let before = Sha256Digest::of(before);
    let after = Sha256Digest::of(after);
    let old_layers: BTreeMap<_, _> = old.elements.iter().map(|el| (el.id.as_str(), el)).collect();
    let new_layers: BTreeMap<_, _> = new.elements.iter().map(|el| (el.id.as_str(), el)).collect();
    let old_order = old
        .elements
        .iter()
        .filter(|el| new_layers.contains_key(el.id.as_str()))
        .map(|el| el.id.as_str());
    let new_order = new
        .elements
        .iter()
        .filter(|el| old_layers.contains_key(el.id.as_str()))
        .map(|el| el.id.as_str());
    let layer_order_changed = !old_order.eq(new_order);
    Ok(PackageDiff {
        before,
        after,
        name_changed: old.name != new.name,
        stock_changed: old.stock != new.stock,
        variables: changes(
            old.variables
                .iter()
                .map(|(name, field)| (name.as_str(), field))
                .collect(),
            new.variables
                .iter()
                .map(|(name, field)| (name.as_str(), field))
                .collect(),
            same_variable,
        ),
        layers: changes(old_layers, new_layers, PartialEq::eq),
        layer_order_changed,
    })
}

fn same_variable(before: &Variable, after: &Variable) -> bool {
    before == after
        && match (&before.default, &after.default) {
            // Both signs of zero compare equal as numbers but render differently.
            (Some(Value::Decimal(before)), Some(Value::Decimal(after))) => {
                before.to_bits() == after.to_bits()
            }
            _ => true,
        }
}

fn changes<T>(
    before: BTreeMap<&str, &T>,
    after: BTreeMap<&str, &T>,
    equivalent: impl Fn(&T, &T) -> bool,
) -> Vec<Change> {
    let mut changed = Vec::new();
    for (&key, value) in &before {
        match after.get(key) {
            None => changed.push(Change::Removed(key.to_owned())),
            Some(updated) if !equivalent(value, updated) => {
                changed.push(Change::Updated(key.to_owned()));
            }
            Some(_) => {}
        }
    }
    for key in after.keys() {
        if !before.contains_key(key) {
            changed.push(Change::Added((*key).to_owned()));
        }
    }
    changed
}
