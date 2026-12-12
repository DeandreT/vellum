use anyd::{
    codes::pdf417::{EcLevel, Pdf417Encoder},
    output::Encoding,
    segment::Segment,
    traits::Encode,
};
use ir::Symbology;

use crate::BarcodeError;

const DATA_COLUMNS: usize = 4;
const ECC_LEVEL: u8 = 2;
const MAX_BYTES: usize = 384;

pub(super) fn encode(data: &str) -> Result<(usize, usize, Vec<bool>), BarcodeError> {
    let invalid = |reason| BarcodeError::Invalid {
        symbology: Symbology::Pdf417,
        reason,
    };
    if data.len() > MAX_BYTES {
        return Err(invalid("PDF417 profile accepts at most 384 UTF-8 bytes"));
    }
    if data.chars().any(char::is_control) {
        return Err(invalid("PDF417 profile does not accept control characters"));
    }

    let level =
        EcLevel::new(ECC_LEVEL).ok_or_else(|| invalid("invalid PDF417 error correction level"))?;
    let segments = vec![Segment::eci(26), Segment::byte(data.as_bytes())];
    let encoder = Pdf417Encoder::new();
    let symbol = encoder
        .build_sized(segments, level, Some(DATA_COLUMNS))
        .map_err(|_| invalid("data does not fit the PDF417 profile"))?;
    let encoded = encoder
        .encode(&symbol)
        .map_err(|_| invalid("cannot encode the PDF417 symbol"))?;
    let Encoding::Matrix(matrix) = encoded else {
        return Err(invalid("expected a PDF417 module matrix"));
    };
    let (width, height) = (matrix.width(), matrix.height());
    let mut bits = Vec::with_capacity(width * height);
    for y in 0..height {
        bits.extend((0..width).map(|x| matrix.get(x, y)));
    }
    Ok((width, height, bits))
}

#[cfg(test)]
mod tests {
    use ir::Symbology;

    #[test]
    fn row_height_and_quiet_zones_are_measured_in_x_modules() {
        let symbol = crate::encode(Symbology::Pdf417, "000042 Café 箱").unwrap();
        assert_eq!(symbol.quiet(), [2; 4]);
        assert_eq!(symbol.width(), 137);
        assert_eq!(symbol.height() % 3, 0);
        for rows in symbol.bits.chunks_exact(symbol.width() * 3) {
            let [first, second, third] = rows.as_chunks::<137>().0 else {
                panic!("expected three module rows");
            };
            assert_eq!(first, second);
            assert_eq!(first, third);
        }
    }

    #[test]
    fn enforces_the_byte_capacity_and_control_character_limits() {
        assert!(crate::encode(Symbology::Pdf417, &"é".repeat(192)).is_ok());
        assert!(crate::encode(Symbology::Pdf417, &"é".repeat(193)).is_err());
        assert!(crate::encode(Symbology::Pdf417, "bad\u{1d}input").is_err());
    }
}
