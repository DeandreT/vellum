use barcoders::sym::{code39::Code39, code128::Code128, ean8::EAN8, ean13::EAN13};
use expr::gs1::{SEPARATOR, check_digit};
use ir::Symbology;

use crate::{BarcodeError, Gs1Data};

const SET_A: char = 'À';
const SET_B: char = 'Ɓ';
const SET_C: char = 'Ć';
const FNC1: char = 'Ź';

type Linear = (Vec<u8>, [usize; 4], String);

pub(super) fn encode(symbology: Symbology, data: &str) -> Result<Linear, BarcodeError> {
    let invalid = |reason| BarcodeError::Invalid { symbology, reason };
    let default_quiet = [0, 10, 0, 10];
    let (bars, quiet, hri) = match symbology {
        Symbology::Code128 => (code128(data, false)?, default_quiet, data.to_owned()),
        Symbology::Gs1128 => {
            let gs1 = Gs1Data::parse_hri(data)?;
            let wire = gs1.wire();
            if wire.len() > 48 {
                return Err(invalid("GS1-128 maximum data length exceeded"));
            }
            (code128(&wire, true)?, default_quiet, gs1.hri())
        }
        Symbology::Code39 => {
            if data.contains('*') {
                return Err(invalid("asterisk is reserved for start and stop"));
            }
            let code = Code39::new(data).map_err(|_| invalid("expected Code 39 characters"))?;
            (code.encode(), default_quiet, data.to_owned())
        }
        Symbology::Itf14 | Symbology::Ean13 | Symbology::Ean8 | Symbology::Upca => {
            let length = match symbology {
                Symbology::Itf14 => 14,
                Symbology::Ean13 => 13,
                Symbology::Ean8 => 8,
                _ => 12,
            };
            let gtin = validate_gtin(data, length)
                .ok_or_else(|| invalid("incorrect digit count or check digit"))?;
            let (bars, quiet) = match symbology {
                Symbology::Itf14 => (Ok(itf14(&gtin)), default_quiet),
                Symbology::Ean13 => (EAN13::new(&gtin).map(|v| v.encode()), [0, 7, 0, 11]),
                Symbology::Ean8 => (EAN8::new(&gtin).map(|v| v.encode()), [0, 7, 0, 7]),
                _ => (
                    EAN13::new(format!("0{gtin}")).map(|v| v.encode()),
                    [0, 9, 0, 9],
                ),
            };
            (
                bars.map_err(|_| invalid("cannot encode GTIN"))?,
                quiet,
                gtin,
            )
        }
        _ => return Err(invalid("not a linear symbology")),
    };
    Ok((bars, quiet, hri))
}

fn itf14(gtin: &str) -> Vec<u8> {
    // Each digit has two wide runs. Interleave the first digit's black
    // runs with the next digit's white runs, using the same ratio in the stop.
    const WIDTHS: [[usize; 5]; 10] = [
        [1, 1, 3, 3, 1],
        [3, 1, 1, 1, 3],
        [1, 3, 1, 1, 3],
        [3, 3, 1, 1, 1],
        [1, 1, 3, 1, 3],
        [3, 1, 3, 1, 1],
        [1, 3, 3, 1, 1],
        [1, 1, 1, 3, 3],
        [3, 1, 1, 3, 1],
        [1, 3, 1, 3, 1],
    ];
    let mut modules = vec![1, 0, 1, 0];
    for pair in gtin.as_bytes().chunks_exact(2) {
        let black = WIDTHS[usize::from(pair[0] - b'0')];
        let white = WIDTHS[usize::from(pair[1] - b'0')];
        for (black, white) in black.into_iter().zip(white) {
            modules.extend(std::iter::repeat_n(1, black));
            modules.extend(std::iter::repeat_n(0, white));
        }
    }
    modules.extend([1, 1, 1, 0, 1]);
    modules
}

fn validate_gtin(data: &str, length: usize) -> Option<String> {
    if !data.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match data.len() {
        len if len + 1 == length => Some(format!("{data}{}", check_digit(data)?)),
        len if len == length => {
            let (prefix, digit) = data.split_at(length - 1);
            (digit.as_bytes()[0] == b'0' + check_digit(prefix)?).then(|| data.to_owned())
        }
        _ => None,
    }
}

fn code128(data: &str, gs1: bool) -> Result<Vec<u8>, BarcodeError> {
    let invalid = |reason| BarcodeError::Invalid {
        symbology: if gs1 {
            Symbology::Gs1128
        } else {
            Symbology::Code128
        },
        reason,
    };
    if !data.is_ascii() {
        return Err(invalid("expected ASCII"));
    }
    let bytes = data.as_bytes();
    let digit_count = |input: &[u8]| input.iter().take_while(|b| b.is_ascii_digit()).count();
    let initial_digits = digit_count(bytes);
    let mut set = if initial_digits >= 4 || initial_digits == bytes.len() && initial_digits == 2 {
        SET_C
    } else if bytes[0] < b' ' {
        SET_A
    } else {
        SET_B
    };
    let mut encoded = String::from(set);
    if gs1 {
        encoded.push(FNC1);
    }
    let mut offset = 0;
    while let Some(&byte) = bytes.get(offset) {
        if gs1 && char::from(byte) == SEPARATOR {
            encoded.push(FNC1);
            offset += 1;
            continue;
        }
        let digits = digit_count(&bytes[offset..]);
        if digits >= 4 && digits.is_multiple_of(2) && set != SET_C {
            set = SET_C;
            encoded.push(set);
        }
        if set == SET_C && digits >= 2 {
            encoded.push(char::from(byte));
            encoded.push(char::from(bytes[offset + 1]));
            offset += 2;
            continue;
        }
        let required = match byte {
            0..=31 => SET_A,
            96..=127 => SET_B,
            _ if set == SET_C => SET_B,
            _ => set,
        };
        if required != set {
            set = required;
            encoded.push(set);
        }
        // barcoders represents the Code Set B DEL codeword with this sentinel.
        encoded.push(if byte == 127 { '÷' } else { char::from(byte) });
        offset += 1;
    }
    Code128::new(encoded)
        .map(|code| code.encode())
        .map_err(|_| invalid("cannot encode data"))
}
