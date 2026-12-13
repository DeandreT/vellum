use std::{io, path::PathBuf};

use clap::Args;
use ir::{RevisionPackage, Sha256Digest};
use release_policy::{Change, Inventory, diff_packages};
use serde_json::{Value, json};

use crate::{Result, read, stdout};

#[derive(Args)]
pub(super) struct Review {
    /// Candidate or exact retained release package.
    input: PathBuf,
    /// Whole-package digest recorded by the release authority.
    #[arg(long)]
    expected_sha256: Option<String>,
    /// Earlier retained .vpack to compare against.
    #[arg(long)]
    against: Option<PathBuf>,
    /// Recorded whole-package digest of the earlier retained revision.
    #[arg(long, requires = "against")]
    against_sha256: Option<String>,
}

fn inventory(value: &Inventory) -> Value {
    json!({
        "assets": value.assets,
        "operator_form_sha256": value.form_sha256,
        "operator_form": value.form,
    })
}

fn changes(items: &[Change]) -> Vec<Value> {
    items
        .iter()
        .map(|change| match change {
            Change::Added(id) => json!({"added":id}),
            Change::Removed(id) => json!({"removed":id}),
            Change::Updated(id) => json!({"updated":id}),
        })
        .collect()
}

impl Review {
    pub(super) fn run(self) -> Result<()> {
        let bytes = read(&self.input)?;
        let digest = checked_digest(&bytes, self.expected_sha256.as_deref())?;
        let template = RevisionPackage::reopen(&bytes, &digest)?;
        let mut result = json!({"package_sha256":digest, "name":template.name});
        if let Some(path) = self.against {
            let previous = read(&path)?;
            let prior = checked_digest(&previous, self.against_sha256.as_deref())?;
            RevisionPackage::reopen(&previous, &prior)?;
            let diff = diff_packages(&previous, &bytes)?;
            result["inventory"] = inventory(&diff.new_inventory);
            result["previous"] = json!({
                "package_sha256":diff.before, "inventory":inventory(&diff.old_inventory)
            });
            result["changes"] = json!({
                "name":diff.name_changed, "stock":diff.stock_changed,
                "variables":changes(&diff.variables), "layers":changes(&diff.layers),
                "layer_order":diff.layer_order_changed,
                "assets":changes(&diff.assets), "operator_form":diff.form_changed,
            });
        } else {
            result["inventory"] = inventory(&Inventory::from_template(&template)?);
        }
        stdout(&result)
    }
}

fn checked_digest(bytes: &[u8], expected: Option<&str>) -> Result<Sha256Digest> {
    let digest = Sha256Digest::of(bytes);
    if expected.is_some_and(|pin| pin != digest.as_str()) {
        return Err(io::Error::other("package SHA-256 differs from the recorded revision").into());
    }
    Ok(digest)
}
