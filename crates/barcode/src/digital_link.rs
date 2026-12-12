use expr::gs1::Gs1Data;
use ir::Symbology;
use percent_encoding::percent_decode_str;
use url::{Host, Url};

use crate::BarcodeError;

/// Uncompressed HTTPS Digital Link trade-item profile. The URI is encoded
/// verbatim after validation; only the printed caption uses decoded GS1 data.
pub(super) fn parse(data: &str) -> Result<Gs1Data, BarcodeError> {
    let url = Url::parse(data).map_err(|_| invalid("invalid Digital Link URI"))?;
    if url.scheme() != "https"
        || !matches!(url.host(), Some(Host::Domain(_)))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
        || url.as_str() != data
        || !data.is_ascii()
    {
        return Err(invalid(
            "expected an ASCII HTTPS URI with a domain and no credentials, port or fragment",
        ));
    }

    let mut segments = url
        .path_segments()
        .ok_or_else(|| invalid("expected /01/<GTIN> as the URI path"))?;
    let (Some("01"), Some(gtin)) = (segments.next(), segments.next()) else {
        return Err(invalid("expected /01/<GTIN> as the URI path"));
    };
    let mut fields = vec![("01".to_owned(), gtin.to_owned())];
    let mut previous = 0;
    while let Some(ai) = segments.next() {
        let order = match ai {
            "22" => 1,
            "10" => 2,
            "21" => 3,
            _ => return Err(invalid("supported path qualifiers are (22), (10) and (21)")),
        };
        if order <= previous {
            return Err(invalid(
                "path qualifiers must be unique and ordered 22, 10, 21",
            ));
        }
        let value = segments
            .next()
            .ok_or_else(|| invalid("missing path qualifier value"))?;
        fields.push((ai.to_owned(), decode_path_value(value)?));
        previous = order;
    }

    if let Some(query) = url.query() {
        for attribute in query.split('&') {
            let (ai, value) = attribute
                .split_once('=')
                .ok_or_else(|| invalid("expected AI=value query attributes"))?;
            if !matches!(ai, "11" | "13" | "15" | "17") {
                return Err(invalid(
                    "supported query attributes are (11), (13), (15) and (17)",
                ));
            }
            fields.push((ai.to_owned(), value.to_owned()));
        }
    }
    Gs1Data::new(fields).map_err(Into::into)
}

fn decode_path_value(value: &str) -> Result<String, BarcodeError> {
    // Only URI-unreserved bytes and complete percent escapes can be literal
    // path data. In particular, a lot or serial slash must appear as %2F.
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'%' if bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                && bytes.next().is_some_and(|b| b.is_ascii_hexdigit()) => {}
            b'-' | b'.' | b'_' | b'~' => {}
            b if b.is_ascii_alphanumeric() => {}
            _ => {
                return Err(invalid(
                    "reserved qualifier characters must be percent-encoded",
                ));
            }
        }
    }
    percent_decode_str(value)
        .decode_utf8()
        .map(|value| value.into_owned())
        .map_err(|_| invalid("invalid UTF-8 in path qualifier"))
}

fn invalid(reason: &'static str) -> BarcodeError {
    BarcodeError::Invalid {
        symbology: Symbology::Gs1DigitalLinkQr,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode;

    #[test]
    fn preserves_the_encoded_uri_and_uses_decoded_ais_in_the_caption() {
        let uri = "https://labels.example/01/00012345600012/22/002/10/L%2F0042/21/000042?17=271231";
        let link = encode(Symbology::Gs1DigitalLinkQr, uri).unwrap();
        let plain_qr = encode(Symbology::Qr, uri).unwrap();
        assert_eq!(link.quiet(), [4; 4]);
        assert_eq!(
            (link.width(), link.height()),
            (plain_qr.width(), plain_qr.height())
        );
        assert!(link.dark_runs().eq(plain_qr.dark_runs()));
        assert_eq!(
            link.human_readable(),
            "(01)00012345600012(22)002(10)L/0042(21)000042(17)271231"
        );
    }

    #[test]
    fn rejects_unsupported_syntax_and_invalid_ai_values() {
        for (suffix, reason) in [
            ("/01/00012345600013", "incorrect check digit"),
            ("/01/123", "incorrect length"),
            ("/01/00012345600012/21/000042/10/LOT", "unique and ordered"),
            ("/01/00012345600012/10/LOT/10/ALT", "unique and ordered"),
            ("/01/00012345600012/235/ABC", "supported path qualifiers"),
            ("/01/00012345600012/10/L%2X0042", "percent-encoded"),
            ("/01/00012345600012/10/L+0042", "percent-encoded"),
            ("/01/00012345600012/10/L%1D0042", "invalid GS1 characters"),
            ("/01/00012345600012/10/L%FF0042", "invalid UTF-8"),
            ("/01/00012345600012?10=LOT", "supported query attributes"),
            ("/01/00012345600012?17=271332", "invalid YYMMDD date"),
            ("/01/00012345600012?17=271231&17=281231", "duplicate"),
            ("/resolver/01/00012345600012", "expected /01/<GTIN>"),
        ] {
            let error = parse(&format!("https://labels.example{suffix}")).unwrap_err();
            assert!(error.to_string().contains(reason), "{suffix}: {error}");
        }
        for uri in [
            "http://labels.example/01/00012345600012",
            "https://user@labels.example/01/00012345600012",
            "https://labels.example:444/01/00012345600012",
            "https://labels.example/01/00012345600012#demo",
        ] {
            assert!(parse(uri).is_err(), "{uri}");
        }
    }
}
