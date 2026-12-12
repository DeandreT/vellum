use anyd::{codes::postal::PostalEncoder, output::Encoding, traits::Encode};
use ir::Symbology;

use crate::{BarcodeError, Modules, quiet_zones};

pub(super) fn encode(data: &str) -> Result<Modules, BarcodeError> {
    let symbology = Symbology::UspsIntelligentMail;
    let invalid = |reason| BarcodeError::Invalid { symbology, reason };
    let (tracking, routing) = data.split_once('-').unwrap_or((data, ""));
    if tracking.len() != 20 || !tracking.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("tracking code must be exactly 20 ASCII digits"));
    }
    if tracking.as_bytes()[1] > b'4' {
        return Err(invalid("barcode identifier second digit must be 0–4"));
    }
    if !matches!(routing.len(), 0 | 5 | 9 | 11) || !routing.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(
            "routing code must be empty or 5, 9, or 11 ASCII digits",
        ));
    }
    let encoder = PostalEncoder::new();
    let symbol = encoder
        .build_imb(tracking, routing)
        .map_err(|_| invalid("could not encode the validated Intelligent Mail data"))?;
    // The encoder's lattice is top, middle, bottom; each bar occupies an even
    // column. These cells describe states, not square physical modules.
    let matrix = match encoder.encode(&symbol) {
        Ok(Encoding::Matrix(matrix)) if matrix.width() == 129 && matrix.height() == 3 => matrix,
        _ => return Err(invalid("could not encode 65 Intelligent Mail bar states")),
    };
    let mut bits = Vec::with_capacity(matrix.width() * matrix.height());
    for y in 0..matrix.height() {
        bits.extend((0..matrix.width()).map(|x| matrix.get(x, y)));
    }

    // USPS tracking groups have a 6- or 9-digit Mailer ID; nine-digit IDs
    // start with 9. A routing string adds ZIP, ZIP+4 extension and delivery point.
    let serial_start = if tracking.as_bytes()[5] == b'9' {
        14
    } else {
        11
    };
    let hri = [
        &tracking[..2],
        &tracking[2..5],
        &tracking[5..serial_start],
        &tracking[serial_start..],
        routing.get(..5).unwrap_or_default(),
        routing.get(5..9).unwrap_or_default(),
        routing.get(9..11).unwrap_or_default(),
    ]
    .into_iter()
    .filter(|group| !group.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    Ok(Modules {
        width: matrix.width(),
        height: matrix.height(),
        bits,
        quiet: quiet_zones(symbology),
        hri,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_tracking_and_routing_as_separate_digit_fields() {
        for routing in ["", "00123", "001230004", "00123000400"] {
            assert!(encode(&format!("01234567094987654321-{routing}")).is_ok());
        }
        assert_eq!(
            encode("01234912345678000001").unwrap().human_readable(),
            "01 234 912345678 000001"
        );
        for invalid in [
            "05234567094987654321-01234567891",
            "0123456709498765432-00123",
            "01234567094987654321-1234",
            "01234567094987654321--00123",
            "01234567094987654321-0012Z",
            "01234567094987654321-００１２３",
        ] {
            assert!(encode(invalid).is_err(), "{invalid}");
        }
    }
}
