use ir::{Expr, Sha256Digest, Template, ValueType};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::api::ApiError;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Handoff {
    source_name: String,
    source_sha256: Sha256Digest,
    verified_next: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CounterSeed {
    pub label_id: Uuid,
    serial_field: String,
    digits: u32,
    first_value: i64,
    last_value: i64,
    #[serde(default)]
    last_cycle: u32,
    handoff: Handoff,
}

#[derive(Clone, Copy, Serialize)]
pub(super) struct Seeded {
    pub counter_id: Uuid,
}

impl CounterSeed {
    fn initial_ordinal(&self) -> Result<i64, ApiError> {
        let next = &self.handoff.verified_next;
        if !(1..=12).contains(&self.digits)
            || self.last_cycle > 9999
            || self.first_value < 0
            || self.last_value >= 10i64.pow(self.digits)
            || next.len() != self.digits as usize
            || !next.bytes().all(|byte| byte.is_ascii_digit())
            || !valid_name(&self.handoff.source_name, 200)
            || !valid_name(&self.serial_field, 128)
        {
            return Err(ApiError::Invalid);
        }
        let value = next.parse::<i64>().map_err(|_| ApiError::Invalid)?;
        if !(self.first_value..=self.last_value).contains(&value) {
            return Err(ApiError::Invalid);
        }
        Ok(value - self.first_value)
    }

    /// This is a one-time cutover, not a cursor update. A retry compares the
    /// immutable seed fields even if production has since advanced the cursor.
    pub async fn seed(
        &self,
        tx: &mut PgConnection,
        tenant: Uuid,
        counter: Uuid,
        actor: Uuid,
    ) -> Result<bool, ApiError> {
        let initial = self.initial_ordinal()?;
        let inserted = sqlx::query(
            "INSERT INTO serial_counters
                (tenant_id, id, label_id, serial_field, digits, first_value, last_value, last_cycle,
                 next_ordinal, imported_next, source_name, source_sha256, imported_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
             ON CONFLICT DO NOTHING",
        )
        .bind(tenant)
        .bind(counter)
        .bind(self.label_id)
        .bind(&self.serial_field)
        .bind(self.digits as i32)
        .bind(self.first_value)
        .bind(self.last_value)
        .bind(self.last_cycle as i32)
        .bind(initial)
        .bind(&self.handoff.verified_next)
        .bind(&self.handoff.source_name)
        .bind(self.handoff.source_sha256.as_str())
        .bind(actor)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 1 {
            return Ok(true);
        }
        let same: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM serial_counters
              WHERE tenant_id = $1 AND id = $2 AND label_id = $3 AND serial_field = $4 AND digits = $5
               AND first_value = $6 AND last_value = $7 AND last_cycle = $8
               AND imported_next = $9 AND source_name = $10 AND source_sha256 = $11)",
        )
        .bind(tenant)
        .bind(counter)
        .bind(self.label_id)
        .bind(&self.serial_field)
        .bind(self.digits as i32)
        .bind(self.first_value)
        .bind(self.last_value)
        .bind(self.last_cycle as i32)
        .bind(&self.handoff.verified_next)
        .bind(&self.handoff.source_name)
        .bind(self.handoff.source_sha256.as_str())
        .fetch_one(tx)
        .await?;
        if !same {
            return Err(ApiError::Conflict);
        }
        Ok(false)
    }
}

pub(super) fn valid_name(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control) && value.chars().count() <= max
}

#[derive(sqlx::FromRow)]
pub(crate) struct SerialRange {
    pub serial_field: String,
    digits: i32,
    first_value: i64,
    last_value: i64,
    pub first_ordinal: i64,
}

// Follow output operands only. A lookup emits the selected cell, not its key;
// visit_fields also reports dependencies used only to select that cell.
fn outputs_serial(expr: &Expr, serial: &str) -> bool {
    match expr {
        Expr::Field(name) => name == serial,
        Expr::Concat(parts) => parts.iter().any(|part| outputs_serial(part, serial)),
        Expr::Format { input, .. } => outputs_serial(input, serial),
        Expr::Gs1(fields) => fields
            .iter()
            .any(|field| outputs_serial(&field.input, serial)),
        // Arithmetic requires integers; the allocated serial is Text.
        Expr::Arithmetic { .. }
        | Expr::Present(_)
        | Expr::TextEquals { .. }
        | Expr::DecimalCases { .. }
        | Expr::Lookup { .. }
        | Expr::Literal(_)
        | Expr::Integer(_)
        | Expr::RowField { .. } => false,
    }
}

fn binds_serial(template: &Template, serial: &str) -> bool {
    // A visibility dependency cannot print a serial, and a conditional copy
    // cannot guarantee that any given record will display it.
    template
        .variables
        .get(serial)
        .is_some_and(|v| v.kind == ValueType::Text)
        && template.elements.iter().any(|element| {
            element.show_when.is_none()
                && element
                    .content
                    .expression()
                    .is_some_and(|expr| outputs_serial(expr, serial))
        })
}

impl SerialRange {
    /// Use the submitting transaction. The caller must persist the returned
    /// range with its owning job or prepared grant before committing.
    pub(crate) async fn reserve(
        tx: &mut PgConnection,
        tenant: Uuid,
        counter: Uuid,
        label: Uuid,
        count: i32,
        template: &Template,
    ) -> Result<Self, ApiError> {
        // Keep the scoped counter definition stable through the allocator's
        // UPDATE. Both statements use the admission transaction.
        let field: String = sqlx::query_scalar(
            "SELECT serial_field FROM serial_counters
             WHERE tenant_id=$1 AND id=$2 AND label_id=$3 FOR NO KEY UPDATE",
        )
        .bind(tenant)
        .bind(counter)
        .bind(label)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::Conflict)?;
        if !binds_serial(template, &field) {
            return Err(ApiError::Invalid);
        }
        sqlx::query_as("SELECT * FROM reserve_serials($1, $2, $3, $4)")
            .bind(tenant)
            .bind(counter)
            .bind(label)
            .bind(count)
            .fetch_optional(tx)
            .await?
            .ok_or(ApiError::Conflict)
    }

    pub(crate) fn text(&self, ordinal: i64) -> String {
        let span = self.last_value - self.first_value + 1;
        let cycle = ordinal / span;
        let value = ordinal % span + self.first_value;
        let digits = self.digits as usize;
        if cycle == 0 {
            format!("{value:0digits$}")
        } else {
            // A visible cycle prefix prevents a rollover from reissuing a value.
            format!("{cycle}-{value:0digits$}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Expr, SerialRange, Template, binds_serial, outputs_serial};

    #[test]
    fn selecting_text_with_a_serial_does_not_print_the_serial() {
        use formats::{OutputFormat, compile};
        use ir::{DecimalCase, DecimalOp, Record, Value};

        // A one-digit counter can also be a valid binary text switch.
        let data = Record::from([("serial".into(), Value::Text("1".into()))]);
        let render = |value: Expr| {
            let design = serde_json::json!({
                "schema_version": 1, "name": "Lot", "stock": {"width": 50, "height": 25},
                "variables": {"serial": {"kind": "text"}},
                "elements": [{"id": "lot", "bounds": {"x": 1, "y": 1, "width": 40, "height": 8},
                    "content": {"kind": "field", "value": value, "style": {"size": 3}}}]
            });
            let template = Template::from_json(design.to_string().as_bytes()).unwrap();
            let zpl = compile(&template, &data, OutputFormat::Zpl, Default::default()).unwrap();
            (binds_serial(&template, "serial"), zpl.bytes)
        };
        let (bound, printed) = render(Expr::Field("serial".into()));
        assert!(bound);
        assert_eq!(printed, render(Expr::Literal("1".into())).1);
        let equals = Expr::TextEquals {
            field: "serial".into(),
            value: "1".into(),
        };
        let grade = Expr::DecimalCases {
            field: "serial".into(),
            cases: vec![DecimalCase {
                op: DecimalOp::Ge,
                threshold: "1".into(),
                value: "A".into(),
            }],
            fallback: "B".into(),
        };
        for (selector, text) in [
            (Expr::Present("serial".into()), "true"),
            (equals, "true"),
            (grade, "A"),
        ] {
            let (bound, selected) = render(selector);
            assert!(!bound);
            assert_eq!(selected, render(Expr::Literal(text.into())).1);
            assert_ne!(selected, printed);
        }
    }

    #[test]
    fn lookup_key_is_not_output_but_a_sibling_sscc_is() {
        let serial = Expr::Field("serial".into());
        let heading = Expr::Lookup {
            table: "translations".into(),
            key: Box::new(serial.clone()),
            column: "heading".into(),
            column_type: ir::ValueType::Text,
        };
        let mut parts = vec![Expr::Literal("Lot: ".into()), heading];
        assert!(!outputs_serial(&Expr::Concat(parts.clone()), "serial"));
        parts.push(Expr::Gs1(vec![ir::AiField {
            ai: "00".into(),
            input: Expr::Format {
                input: Box::new(Expr::Concat(vec![
                    Expr::Literal("00012345678".into()),
                    serial,
                ])),
                filters: vec![ir::Filter::Gs1CheckDigit],
            },
        }]));
        assert!(outputs_serial(&Expr::Concat(parts), "serial"));
    }

    #[test]
    fn imported_cursor_and_rollover_emit_distinct_exact_text() {
        let range = SerialRange {
            serial_field: "serial".into(),
            digits: 4,
            first_value: 1,
            last_value: 44,
            first_ordinal: 42,
        };
        let first = range.first_ordinal;
        assert_eq!(range.text(first), "0043");
        assert_eq!(range.text(first + 1), "0044");
        assert_eq!(range.text(first + 2), "1-0001");
    }
}
