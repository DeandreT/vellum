//! GS1 DataBar Omnidirectional with a four-column CC-A expiration date.

mod patterns;

use expr::gs1::Gs1Data;
use ir::Symbology;

use super::linked;
use crate::{BarcodeError, Modules, quiet_zones};

const WIDTH: usize = 100;
const LINEAR_HEIGHT: usize = 33;
const CC_ROWS: usize = 3;
const CC_HEIGHT: usize = CC_ROWS * 2;
const HEIGHT: usize = CC_HEIGHT + 1 + LINEAR_HEIGHT;
const MODULUS: usize = 929;

pub(super) fn encode(data: &str) -> Result<Modules, BarcodeError> {
    let symbology = Symbology::Gs1DataBarOmniCompositeA;
    let invalid = |reason| BarcodeError::Invalid { symbology, reason };
    let gs1 = Gs1Data::parse_hri(data)?;
    let wire = gs1.wire();
    let (gtin, expiry) = wire
        .strip_prefix("01")
        .and_then(|value| value.split_at_checked(14))
        .and_then(|(gtin, secondary)| Some((gtin, secondary.strip_prefix("17")?)))
        .filter(|(_, expiry)| expiry.len() == 6)
        .ok_or_else(|| invalid("CC-A requires AI (01) followed by expiration date AI (17)"))?;
    let gtin_body = gtin[..13]
        .parse()
        .map_err(|_| invalid("invalid GTIN body"))?;
    let date = |offset: usize| {
        let bytes = expiry.as_bytes();
        u128::from(10 * (bytes[offset] - b'0') + (bytes[offset + 1] - b'0'))
    };
    let ordinal = 384 * date(0) + 32 * (date(2) - 1) + date(4);
    let codewords = expiration_codewords(ordinal);
    let linear = linked::linear(gtin_body);

    // The CC-A component is 99 modules wide and the 96-module linear
    // component starts at x=4. The single intervening row carries linkage.
    let mut bits = Vec::with_capacity(WIDTH * HEIGHT);
    let (rows, _) = codewords.as_chunks::<4>();
    for (row, words) in rows.iter().enumerate() {
        let mut modules = Vec::with_capacity(WIDTH);
        let [left, centre, right] = patterns::ROW_ADDRESSES[row];
        push_bits(&mut modules, left, 10);
        for (col, &word) in words.iter().enumerate() {
            if col == 2 {
                push_bits(&mut modules, centre, 10);
            }
            push_bits(&mut modules, patterns::CODEWORD_PATTERNS[row][word], 17);
        }
        push_bits(&mut modules, right, 10);
        modules.extend([true, false]); // stop, then the remaining light module
        bits.extend_from_slice(&modules);
        bits.extend(modules);
    }

    let mut separator = [false; 96];
    for x in 4..92 {
        separator[x] = !linear[x];
    }
    for start in [18, 63] {
        let mut previous_dark = false;
        for x in start..start + 13 {
            separator[x] = !linear[x] && !previous_dark;
            previous_dark = separator[x];
        }
    }
    bits.extend([false; 4]);
    bits.extend(separator);
    for _ in 0..LINEAR_HEIGHT {
        bits.extend([false; 4]);
        bits.extend(linear);
    }
    Ok(Modules {
        width: WIDTH,
        height: HEIGHT,
        bits,
        quiet: quiet_zones(symbology),
        hri: gs1.hri(),
    })
}

fn push_bits(row: &mut Vec<bool>, pattern: u32, width: usize) {
    row.extend((0..width).rev().map(|shift| pattern & (1 << shift) != 0));
}

fn expiration_codewords(ordinal: u128) -> [usize; 12] {
    // ISO/IEC 24723 method "10": date, expiration selector, alphabetic
    // latch and FNC1 terminator. The smallest four-column CC-A takes 78 bits.
    let mut bits = (((0b10 << 16 | ordinal) << 1 | 1) << 9 | 0b000_001_111) << 4;
    for length in (32..78).step_by(5) {
        let remaining = 5.min(78 - length);
        bits = (bits << remaining) | (0b00100 >> (5 - remaining));
    }

    let mut codewords = [0; 12];
    // CC-A converts a 69-bit block to seven base-928 codewords, then the
    // remaining nine bits to one codeword. There is no PDF417 length word.
    codewords[7] = (bits & 0x1ff) as usize;
    let mut high = bits >> 9;
    for word in codewords[..7].iter_mut().rev() {
        *word = (high % 928) as usize;
        high /= 928;
    }

    // Systematic Reed–Solomon parity over GF(929), generator roots 3¹…3⁴.
    let mut remainder = codewords;
    for i in 0..8 {
        for (j, coefficient) in [809, 723, 568, 522].into_iter().enumerate() {
            let position = i + j + 1;
            remainder[position] =
                (remainder[position] + MODULUS - remainder[i] * coefficient % MODULUS) % MODULUS;
        }
    }
    for (word, rem) in codewords[8..].iter_mut().zip(&remainder[8..]) {
        *word = (MODULUS - rem) % MODULUS;
    }
    codewords
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cc_a_checks_profile_and_uses_a_linked_linear_component() {
        let hri = "(01)00012345600012(17)271231";
        let symbol = encode(hri).unwrap();
        assert_eq!(
            (symbol.width(), symbol.height(), symbol.quiet()),
            (100, 40, [1; 4])
        );
        assert_eq!(symbol.human_readable(), hri);
        assert_eq!(
            expiration_codewords(27 * 384 + 11 * 32 + 31),
            [500, 21, 501, 569, 906, 589, 752, 264, 367, 128, 632, 259]
        );
        let standalone = crate::encode(Symbology::Gs1DataBarOmnidirectional, &hri[..18]).unwrap();
        assert_ne!(
            symbol.bits[WIDTH * CC_HEIGHT + WIDTH + 4..WIDTH * (CC_HEIGHT + 2)],
            standalone.bits
        );
        for invalid in [
            "(01)00012345600012",
            "(01)00012345600013(17)271231",
            "(01)00012345600012(17)270230",
            "(01)00012345600012(17)271231(10)L0042",
            "(17)271231(01)00012345600012",
        ] {
            assert!(encode(invalid).is_err(), "{invalid}");
        }
    }
}
