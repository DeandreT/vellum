mod cca;
mod linked;

use anyd::{codes::databar::DataBarEncoder, output::Encoding, traits::Encode};
use expr::gs1::Gs1Data;
use ir::Symbology;

use crate::{BarcodeError, Modules, quiet_zones};

pub(super) fn encode(symbology: Symbology, data: &str) -> Result<Modules, BarcodeError> {
    if symbology == Symbology::Gs1DataBarOmniCompositeA {
        return cca::encode(data);
    }
    let invalid = |reason| BarcodeError::Invalid { symbology, reason };
    let gs1 = Gs1Data::parse_hri(data)?;
    let wire = gs1.wire();
    let primary = wire
        .strip_prefix("01")
        .ok_or_else(|| invalid("DataBar trade-item data must start with AI (01)"))?;
    let encoder = DataBarEncoder::new();
    let symbol = if symbology == Symbology::Gs1DataBarExpanded {
        encoder
            .build_expanded(wire.as_bytes())
            .map_err(|_| invalid("Expanded data exceeds the symbol capacity or character set"))?
    } else {
        if primary.len() != 14 {
            return Err(invalid("this DataBar profile only accepts AI (01)"));
        }
        if symbology == Symbology::Gs1DataBarLimited {
            encoder
                .build_limited(primary.as_bytes())
                .map_err(|_| invalid("DataBar Limited requires GTIN indicator 0 or 1"))?
        } else {
            encoder
                .build_omni(primary.as_bytes())
                .map_err(|_| invalid("invalid DataBar Omnidirectional GTIN"))?
        }
    };
    match encoder.encode(&symbol) {
        Ok(Encoding::Linear(pattern)) => Ok(Modules {
            width: pattern.modules.len(),
            height: 1,
            bits: pattern.modules,
            quiet: quiet_zones(symbology),
            hri: gs1.hri(),
        }),
        _ => Err(invalid("could not encode the validated DataBar payload")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode;

    #[test]
    fn databar_preserves_validated_gtin_and_requires_the_profile_association() {
        let gtin = "(01)00012345600012";
        for (symbology, width) in [
            (Symbology::Gs1DataBarOmnidirectional, 96),
            (Symbology::Gs1DataBarLimited, 79),
        ] {
            let symbol = encode(symbology, gtin).unwrap();
            assert_eq!(symbol.human_readable(), gtin);
            assert_eq!((symbol.width(), symbol.height()), (width, 1));
            assert_eq!(symbol.quiet(), [0, 1, 0, 1]);
            assert!(encode(symbology, "(01)00012345600013").is_err());
            assert!(encode(symbology, "(01)00012345600012(10)L0042").is_err());
        }
        assert!(encode(Symbology::Gs1DataBarOmnidirectional, "(01)20012345600016").is_ok());
        assert!(encode(Symbology::Gs1DataBarLimited, "(01)20012345600016").is_err());
        assert!(encode(Symbology::Gs1DataBarExpanded, "(10)L0042").is_err());
        assert!(encode(Symbology::Gs1DataBarExpanded, "(01)00012345600013").is_err());
        let expanded = "(01)00012345600012(10)L0042(17)271231(21)000042";
        assert_eq!(
            encode(Symbology::Gs1DataBarExpanded, expanded)
                .unwrap()
                .human_readable(),
            expanded
        );
        let oversized = format!(
            "{gtin}(10)ABCDEFGHIJKLMNOPQRST(21)abcdefghijklmnopqrst(240)0123456789ABCDEFGHIJKLMNOPQRST"
        );
        assert!(encode(Symbology::Gs1DataBarExpanded, &oversized).is_err());
    }
}
