use std::collections::BTreeSet;

use ir::days_in_month;
use thiserror::Error;

pub const SEPARATOR: char = '\u{1d}';

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Gs1Error {
    #[error("expected GS1 data in (AI)value form")]
    Syntax,
    #[error("unsupported GS1 application identifier {0}")]
    UnknownAi(String),
    #[error("duplicate GS1 application identifier {0}")]
    Duplicate(String),
    #[error("invalid GS1 value for ({ai}): {reason}")]
    Invalid { ai: String, reason: &'static str },
    #[error("GS1 DataMatrix requires a GTIN in (01)")]
    MissingDataMatrixGtin,
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Numeric,
    Date,
    Mod10,
    CountryText,
}

struct Spec {
    min: usize,
    max: usize,
    kind: Kind,
    predefined: bool,
}

fn spec(ai: &str) -> Result<Spec, Gs1Error> {
    use Kind::*;
    let (min, max, kind, predefined) = match ai {
        "00" => (18, 18, Mod10, true),
        "01" | "02" => (14, 14, Mod10, true),
        "10" | "21" | "22" => (1, 20, Text, false),
        "11" | "12" | "13" | "15" | "16" | "17" => (6, 6, Date, true),
        "20" => (2, 2, Numeric, true),
        "30" | "37" => (1, 8, Numeric, false),
        "240" | "241" | "250" | "251" | "400" | "401" => (1, 30, Text, false),
        "242" => (1, 6, Numeric, false),
        "402" => (17, 17, Mod10, false),
        "410" | "411" | "412" | "413" | "414" | "415" | "416" | "417" => (13, 13, Mod10, true),
        "420" => (1, 20, Text, false),
        "421" => (4, 12, CountryText, false),
        "422" => (3, 3, Numeric, false),
        "91" | "92" | "93" | "94" | "95" | "96" | "97" | "98" | "99" => (1, 90, Text, false),
        _ if ai.len() == 4
            && ai.bytes().all(|b| b.is_ascii_digit())
            && matches!(
                &ai[..3],
                "310"
                    | "311"
                    | "312"
                    | "313"
                    | "314"
                    | "315"
                    | "316"
                    | "320"
                    | "321"
                    | "322"
                    | "323"
                    | "324"
                    | "325"
                    | "326"
                    | "327"
                    | "328"
                    | "329"
            )
            && ai.as_bytes()[3] <= b'5' =>
        {
            (6, 6, Numeric, true)
        }
        _ => return Err(Gs1Error::UnknownAi(ai.to_owned())),
    };
    Ok(Spec {
        min,
        max,
        kind,
        predefined,
    })
}

/// GS1 mod-10 check digit for digits that exclude the check digit itself.
pub fn check_digit(data: &str) -> Option<u8> {
    if data.is_empty() || !data.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let sum = data.bytes().rev().enumerate().fold(0, |sum, (i, digit)| {
        let weight = if i % 2 == 0 { 3 } else { 1 };
        (sum + weight * (digit - b'0')) % 10
    });
    Some((10 - sum) % 10)
}

fn valid_text(data: &str) -> bool {
    // GS1 CSET 82, excluding the parentheses reserved by our HRI input syntax.
    data.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!\"%&'*+,-./:;<=>?_".contains(&b))
}

fn valid_date(data: &str) -> bool {
    let year = data[..2].parse::<u16>();
    let month = data[2..4].parse::<u16>();
    let day = data[4..].parse::<u16>();
    matches!((year, month, day),
        (Ok(y), Ok(m @ 1..=12), Ok(d)) if d <= days_in_month(2000 + y, m))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gs1Data {
    fields: Vec<(String, String)>,
}

impl Gs1Data {
    /// Check the design even when there is no symbol payload for this record.
    pub(crate) fn validate_identifiers(
        fields: &[ir::AiField],
        matrix: bool,
    ) -> Result<(), Gs1Error> {
        if fields.is_empty() {
            return Err(Gs1Error::Syntax);
        }
        let mut seen = BTreeSet::new();
        for field in fields {
            spec(&field.ai)?;
            if !seen.insert(&field.ai) {
                return Err(Gs1Error::Duplicate(field.ai.clone()));
            }
        }
        if matrix {
            Self::matrix_identifiers(fields.iter().map(|field| &field.ai))?;
        }
        Ok(())
    }

    pub fn new(fields: Vec<(String, String)>) -> Result<Self, Gs1Error> {
        if fields.is_empty() {
            return Err(Gs1Error::Syntax);
        }
        let mut seen = BTreeSet::new();
        for (ai, data) in &fields {
            let spec = spec(ai)?;
            let invalid = |reason| Gs1Error::Invalid {
                ai: ai.clone(),
                reason,
            };
            if !seen.insert(ai) {
                return Err(Gs1Error::Duplicate(ai.clone()));
            }
            if !(spec.min..=spec.max).contains(&data.len()) {
                return Err(invalid("incorrect length"));
            }
            let digits = data.bytes().all(|b| b.is_ascii_digit());
            match spec.kind {
                Kind::Text if !valid_text(data) => return Err(invalid("invalid GS1 characters")),
                Kind::CountryText => {
                    if !data.as_bytes()[..3].iter().all(u8::is_ascii_digit) || !valid_text(data) {
                        return Err(invalid("expected three country digits and postal code"));
                    }
                }
                Kind::Numeric | Kind::Date | Kind::Mod10 if !digits => {
                    return Err(invalid("expected digits"));
                }
                Kind::Date if !valid_date(data) => return Err(invalid("invalid YYMMDD date")),
                Kind::Mod10 => {
                    let (body, last) = data.split_at(data.len() - 1);
                    if check_digit(body).map(|d| b'0' + d) != last.bytes().next() {
                        return Err(invalid("incorrect check digit"));
                    }
                }
                _ => (),
            }
        }
        Ok(Self { fields })
    }

    pub fn parse_hri(mut hri: &str) -> Result<Self, Gs1Error> {
        let mut fields = Vec::new();
        while !hri.is_empty() {
            let (ai, rest) = hri
                .strip_prefix('(')
                .and_then(|v| v.split_once(')'))
                .ok_or(Gs1Error::Syntax)?;
            let (value, tail) = rest.split_at(rest.find('(').unwrap_or(rest.len()));
            fields.push((ai.to_owned(), value.to_owned()));
            hri = tail;
        }
        Self::new(fields)
    }

    /// Vellum's GS1 DataMatrix trade-item profile: a GTIN and its optional attributes.
    pub fn validate_datamatrix(&self) -> Result<(), Gs1Error> {
        Self::matrix_identifiers(self.fields.iter().map(|(ai, _)| ai))
    }

    fn matrix_identifiers<'a>(ais: impl Iterator<Item = &'a String>) -> Result<(), Gs1Error> {
        let mut has_gtin = false;
        for ai in ais {
            match ai.as_str() {
                "01" => has_gtin = true,
                "10" | "11" | "13" | "15" | "17" | "21" => (),
                _ => {
                    return Err(Gs1Error::Invalid {
                        ai: ai.clone(),
                        reason: "not supported by the GS1 DataMatrix trade-item profile",
                    });
                }
            }
        }
        if !has_gtin {
            return Err(Gs1Error::MissingDataMatrixGtin);
        }
        Ok(())
    }

    /// Reads scanner/printer wire data with group separators and no leading FNC1.
    pub fn parse_wire(mut wire: &str) -> Result<Self, Gs1Error> {
        let mut fields = Vec::new();
        while !wire.is_empty() {
            let (ai, metadata) = [2, 3, 4]
                .into_iter()
                .filter_map(|length| wire.get(..length))
                .find_map(|ai| spec(ai).ok().map(|meta| (ai, meta)))
                .ok_or(Gs1Error::Syntax)?;
            let rest = &wire[ai.len()..];
            let end = if metadata.predefined {
                metadata.max
            } else {
                rest.find(SEPARATOR).unwrap_or(rest.len())
            };
            let (data, next) = rest.split_at_checked(end).ok_or(Gs1Error::Syntax)?;
            fields.push((ai.to_owned(), data.to_owned()));
            wire = next.strip_prefix(SEPARATOR).unwrap_or(next);
        }
        Self::new(fields)
    }

    pub fn hri(&self) -> String {
        self.fields
            .iter()
            .map(|(ai, data)| format!("({ai}){data}"))
            .collect()
    }

    pub fn wire(&self) -> String {
        let mut wire = String::new();
        for (index, (ai, value)) in self.fields.iter().enumerate() {
            wire.push_str(ai);
            wire.push_str(value);
            if index + 1 < self.fields.len() && spec(ai).is_ok_and(|rule| !rule.predefined) {
                wire.push(SEPARATOR);
            }
        }
        wire
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_and_separate_only_non_predefined_ais() {
        let hri = "(00)000123456789012343(01)09506000134352(10)LOT-7(17)271231(37)12";
        let gs1 = Gs1Data::parse_hri(hri).unwrap();
        assert_eq!(
            gs1.wire(),
            "00000123456789012343010950600013435210LOT-7\u{1d}172712313712"
        );
        assert_eq!(Gs1Data::parse_wire(&gs1.wire()).unwrap().hri(), hri);
        assert!(Gs1Data::parse_hri("(01)09506000134353").is_err());
        assert!(Gs1Data::parse_hri("(17)250229").is_err());
        assert!(Gs1Data::parse_hri("(37)2A").is_err());
        assert!(Gs1Data::parse_hri("(89)X").is_err());

        let internal = "(91)BIN-04(37)12(99)ZONE-A";
        let gs1 = Gs1Data::parse_hri(internal).unwrap();
        assert_eq!(gs1.wire(), "91BIN-04\u{1d}3712\u{1d}99ZONE-A");
        assert_eq!(Gs1Data::parse_wire(&gs1.wire()).unwrap().hri(), internal);
    }
}
