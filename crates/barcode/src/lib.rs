//! Deterministic module matrices, kept independent of any renderer or device.

mod databar;
mod digital_link;
mod intelligent_mail;
mod linear;
mod pdf417;

use datamatrix::DataMatrixBuilder;
use expr::gs1::{Gs1Data, Gs1Error};
use ir::Symbology;
use qrcodegen::{QrCode, QrCodeEcc, QrSegment};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BarcodeError {
    #[error("invalid {symbology:?} payload: {reason}")]
    Invalid {
        symbology: Symbology,
        reason: &'static str,
    },
    #[error(transparent)]
    Gs1(#[from] Gs1Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DarkRun {
    pub x: usize,
    pub y: usize,
    pub width: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Modules {
    width: usize,
    height: usize,
    bits: Vec<bool>,
    quiet: [usize; 4],
    hri: String,
}

impl Modules {
    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Top, right, bottom, left quiet zones, in modules.
    pub fn quiet(&self) -> [usize; 4] {
        self.quiet
    }

    pub fn human_readable(&self) -> &str {
        &self.hri
    }

    pub fn dark_runs(&self) -> impl Iterator<Item = DarkRun> + '_ {
        self.bits
            .chunks_exact(self.width)
            .enumerate()
            .flat_map(|(y, row)| {
                let mut x = 0;
                std::iter::from_fn(move || {
                    x += row.get(x..)?.iter().take_while(|bit| !**bit).count();
                    if x == row.len() {
                        return None;
                    }
                    let width = row[x..].iter().take_while(|bit| **bit).count();
                    let run = DarkRun { x, y, width };
                    x += width;
                    Some(run)
                })
            })
    }
}

/// Top, right, bottom and left quiet zones, independent of the payload.
pub const fn quiet_zones(symbology: Symbology) -> [usize; 4] {
    match symbology {
        Symbology::Qr | Symbology::Gs1DigitalLinkQr => [4; 4],
        Symbology::DataMatrix
        | Symbology::DataMatrixSquare(_)
        | Symbology::Gs1DataMatrix
        | Symbology::Gs1DataMatrixSquare(_) => [1; 4],
        Symbology::Pdf417 => [2; 4],
        Symbology::Ean13 => [0, 7, 0, 11],
        Symbology::Ean8 => [0, 7, 0, 7],
        Symbology::Upca => [0, 9, 0, 9],
        Symbology::Gs1DataBarOmnidirectional
        | Symbology::Gs1DataBarLimited
        | Symbology::Gs1DataBarExpanded => [0, 1, 0, 1],
        Symbology::Gs1DataBarOmniCompositeA => [1; 4],
        // Postal clearances are physical distances handled by the renderer.
        Symbology::UspsIntelligentMail => [0; 4],
        _ => [0, 10, 0, 10],
    }
}

pub fn encode(symbology: Symbology, data: &str) -> Result<Modules, BarcodeError> {
    let invalid = |reason| BarcodeError::Invalid { symbology, reason };
    if data.is_empty() || data.len() > 4096 {
        return Err(invalid("empty payload or capacity exceeded"));
    }
    let (width, height, bits, hri) = match symbology {
        Symbology::Qr | Symbology::Gs1DigitalLinkQr => {
            let hri = if symbology == Symbology::Gs1DigitalLinkQr {
                digital_link::parse(data)?.hri()
            } else {
                data.to_owned()
            };
            let code = if data.is_ascii() {
                QrCode::encode_text(data, QrCodeEcc::Medium)
            } else {
                let segments = [
                    QrSegment::make_eci(26),
                    QrSegment::make_bytes(data.as_bytes()),
                ];
                QrCode::encode_segments(&segments, QrCodeEcc::Medium)
            }
            .map_err(|_| invalid("capacity exceeded"))?;
            let size = code.size();
            let mut bits = Vec::with_capacity((size * size) as usize);
            for y in 0..size {
                bits.extend((0..size).map(|x| code.get_module(x, y)));
            }
            (size as usize, size as usize, bits, hri)
        }
        Symbology::DataMatrix
        | Symbology::DataMatrixSquare(_)
        | Symbology::Gs1DataMatrix
        | Symbology::Gs1DataMatrixSquare(_) => {
            let builder = DataMatrixBuilder::new().with_macros(false);
            let builder = if let Symbology::DataMatrixSquare(side)
            | Symbology::Gs1DataMatrixSquare(side) = symbology
            {
                let side = usize::from(side);
                let sizes = datamatrix::SymbolList::default()
                    .enforce_square()
                    .enforce_width_in(side..=side);
                if sizes.is_empty() {
                    return Err(invalid("unsupported square ECC200 grid"));
                }
                builder.with_symbol_list(sizes)
            } else {
                builder
            };
            let matrix = if matches!(
                symbology,
                Symbology::Gs1DataMatrix | Symbology::Gs1DataMatrixSquare(_)
            ) {
                let gs1 = Gs1Data::parse_hri(data)?;
                gs1.validate_datamatrix()?;
                // The leading FNC1 marks GS1; ASCII GS delimits non-predefined fields.
                builder.with_fnc1_start(true).encode(gs1.wire().as_bytes())
            } else {
                builder.encode_str(data)
            }
            .map_err(|_| invalid("unencodable text or capacity exceeded"))?;
            let image = matrix.bitmap();
            (
                image.width(),
                image.height(),
                image.bits().to_vec(),
                data.to_owned(),
            )
        }
        Symbology::Pdf417 => {
            let (width, height, bits) = pdf417::encode(data)?;
            (width, height, bits, data.to_owned())
        }
        Symbology::Gs1DataBarOmnidirectional
        | Symbology::Gs1DataBarLimited
        | Symbology::Gs1DataBarExpanded
        | Symbology::Gs1DataBarOmniCompositeA => return databar::encode(symbology, data),
        Symbology::UspsIntelligentMail => return intelligent_mail::encode(data),
        _ => {
            let (data, hri) = linear::encode(symbology, data)?;
            (
                data.len(),
                1,
                data.into_iter().map(|bit| bit != 0).collect(),
                hri,
            )
        }
    };
    Ok(Modules {
        width,
        height,
        bits,
        quiet: quiet_zones(symbology),
        hri,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retail_checks_module_patterns_and_capacities() {
        for (symbol, payload, width) in [
            (Symbology::Ean13, "4006381333931", 95),
            (Symbology::Ean8, "55123457", 67),
            (Symbology::Upca, "036000291452", 95),
            (Symbology::Itf14, "09506000134352", 135),
        ] {
            let code = encode(symbol, payload).unwrap();
            assert_eq!(code.width(), width);
            assert_eq!(code.human_readable(), payload);
            assert!(encode(symbol, &format!("{}0", &payload[..payload.len() - 1])).is_err());
            assert_eq!(code.dark_runs().next().unwrap().x, 0);
        }
        assert!(encode(Symbology::Code39, "A*B").is_err());
    }

    #[test]
    fn gs1_start_fnc1_and_numeric_pairs() {
        let code = encode(Symbology::Gs1128, "(00)000123456789012343").unwrap();
        let prefix: String = code.bits[..22]
            .iter()
            .map(|v| if *v { '1' } else { '0' })
            .collect();
        assert_eq!(prefix, "1101001110011110101110");
        assert_eq!(code.width(), 156);
    }

    #[test]
    fn square_ecc200_preserves_grid_and_rejects_capacity_overflow() {
        for side in [16, 20, 24] {
            let m = encode(Symbology::DataMatrixSquare(side), "LOT-17").unwrap();
            assert_eq!((m.width(), m.height()), (side as usize, side as usize));
            assert_eq!(m.quiet(), [1; 4]);
            assert_eq!(
                datamatrix::DataMatrix::decode(&m.bits, m.width()).unwrap(),
                b"LOT-17"
            );
        }
        assert!(encode(Symbology::DataMatrixSquare(17), "A").is_err());
        assert!(encode(Symbology::DataMatrixSquare(20), &"Z".repeat(80)).is_err());
        assert!(encode(Symbology::DataMatrix, &"Z".repeat(80)).is_ok());
    }

    #[test]
    fn qr_and_ecc200_produce_real_matrix_modules() {
        let qr = encode(Symbology::Qr, "CARTON 17").unwrap();
        assert_eq!((qr.width(), qr.height(), qr.quiet()), (21, 21, [4; 4]));
        assert_eq!(qr.dark_runs().next().unwrap().width, 7);
        let matrix = encode(Symbology::DataMatrix, "LOT-17").unwrap();
        assert_eq!(
            datamatrix::DataMatrix::decode(&matrix.bits, matrix.width()).unwrap(),
            b"LOT-17"
        );
    }
}
