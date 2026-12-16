//! Qualification only. See qualification/check-label-review-wasm.mjs.
//! Run the same requests as the native CLI, not a projection or a mock renderer.

#[cfg(feature = "engine")]
fn review(operation: &str, input: &str) -> Result<String, Box<dyn std::error::Error>> {
    use label_review::{PreviewResponse, inspect_label, preview_label, verify_label};

    Ok(match operation {
        "inspect" => {
            let request = serde_json::from_str(input)?;
            serde_json::to_string(&inspect_label(&request)?)?
        }
        "preview" => {
            let request = serde_json::from_str(input)?;
            let report = preview_label(&request)?;
            let PreviewResponse::Rendered { preview, .. } = &report else {
                return Err("expected a rendered preview".into());
            };
            // Check length and digest, then compare the entire canonical base64
            // payload along with both receipts and the rest of the report below.
            if !preview.decode()?.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Err("invalid PNG".into());
            }
            serde_json::to_string(&report)?
        }
        "verify" => {
            let request = serde_json::from_str(input)?;
            serde_json::to_string(&verify_label(&request)?)?
        }
        _ => return Err("unknown review operation".into()),
    })
}

#[cfg(feature = "engine")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    // The Studio target has no filesystem or stdin. Embed the fresh synthetic
    // corpus at build time; native developers can replay the same JSON on stdin.
    #[cfg(target_arch = "wasm32")]
    let corpus = include_str!(env!(
        "VELLUM_REVIEW_PARITY_CORPUS",
        "Build this example via qualification/check-label-review-wasm.mjs"
    ));
    #[cfg(not(target_arch = "wasm32"))]
    let corpus = &std::io::read_to_string(std::io::stdin()).unwrap();

    let cases: Vec<(String, String, String)> = serde_json::from_str(corpus).unwrap();
    assert!((1..128).contains(&cases.len()));
    for (index, (operation, input, native)) in cases.iter().enumerate() {
        if !review(operation, input).is_ok_and(|actual| actual == *native) {
            return ExitCode::from((index + 1) as u8);
        }
    }
    // The host requires a positive completion count, never an empty main's 0.
    if cfg!(target_arch = "wasm32") {
        ExitCode::from(128 + cases.len() as u8)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(not(feature = "engine"))]
fn main() {
    panic!("review parity requires the engine feature");
}
