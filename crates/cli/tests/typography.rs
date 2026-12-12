use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use serde_json::Value;

const SEED: &[u8] = include_bytes!("../../../qualification/f03/typography-seed.vellum");
const LATIN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");
const HAN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Han.otf");
const ARABIC: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Arabic.ttf");
const MISSING: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn success(dir: &Path, args: &[&str]) -> Output {
    let output = run(dir, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn explicit_faces_and_policy_survive_package_relocation_and_real_cli_exports() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(dir.join("seed.vellum"), SEED).unwrap();
    for (name, bytes) in [
        ("latin.ttf", LATIN),
        ("han.otf", HAN),
        ("arabic.ttf", ARABIC),
    ] {
        fs::write(dir.join(name), bytes).unwrap();
    }
    success(
        dir,
        &[
            "typography",
            "seed.vellum",
            "--element",
            "latin",
            "--font",
            "latin.ttf",
            "--overflow",
            "error",
            "-o",
            "latin.vellum",
        ],
    );
    success(
        dir,
        &[
            "typography",
            "latin.vellum",
            "--element",
            "han",
            "--font",
            "latin.ttf",
            "--fallback-font",
            "han.otf",
            "--overflow",
            "error",
            "-o",
            "han.vellum",
        ],
    );
    success(
        dir,
        &[
            "typography",
            "han.vellum",
            "--element",
            "rtl",
            "--font-sha256",
            MISSING,
            "--fallback-font",
            "latin.ttf",
            "--fallback-font",
            "arabic.ttf",
            "--overflow",
            "shrink",
            "-o",
            "f03.vellum",
        ],
    );
    let packaged = success(dir, &["package", "f03.vellum", "-o", "f03.vpack"]);
    let metadata: Value = serde_json::from_slice(&packaged.stdout).unwrap();
    assert_eq!(metadata["template_schema_version"], 2);
    let saved = fs::read(dir.join("f03.vellum")).unwrap();
    let template = ir::Template::from_json(&saved).unwrap();
    assert_eq!(template.canonical_json().unwrap(), saved);
    for bytes in [LATIN, HAN, ARABIC] {
        let digest = ir::Sha256Digest::of(bytes);
        assert_eq!(template.fonts[&digest].bytes(), bytes);
    }
    let mut downgraded = template;
    downgraded.schema_version = 1;
    assert!(matches!(
        downgraded.validate(),
        Err(ir::Invalid::TypographySchema)
    ));

    fs::create_dir(dir.join("relocated")).unwrap();
    fs::rename(dir.join("f03.vpack"), dir.join("relocated/reopen.vpack")).unwrap();
    for name in ["latin.ttf", "han.otf", "arabic.ttf"] {
        fs::remove_file(dir.join(name)).unwrap();
    }
    for format in ["svg", "pdf", "png", "zpl", "epl", "tspl", "cpcl"] {
        let initial = format!("source.{format}");
        let reopened = format!("reopened.{format}");
        let from_label = success(
            dir,
            &[
                "compile",
                "f03.vellum",
                "--format",
                format,
                "--dpi",
                "300",
                "-o",
                &initial,
            ],
        );
        let from_package = success(
            dir,
            &[
                "compile",
                "relocated/reopen.vpack",
                "--format",
                format,
                "--dpi",
                "300",
                "-o",
                &reopened,
            ],
        );
        assert_eq!(
            fs::read(dir.join(&initial)).unwrap(),
            fs::read(dir.join(&reopened)).unwrap()
        );
        assert_eq!(from_label.stderr, from_package.stderr);
        let diagnostics = String::from_utf8(from_package.stderr).unwrap();
        for bytes in [LATIN, HAN, ARABIC] {
            assert!(diagnostics.contains(ir::Sha256Digest::of(bytes).as_str()));
        }
        for code in [
            "font_unavailable",
            "font_substitution",
            "text_shrunk",
            MISSING,
        ] {
            assert!(diagnostics.contains(code), "{diagnostics}");
        }
    }
    let svg = fs::read_to_string(dir.join("reopened.svg")).unwrap();
    assert_eq!(svg.matches("<text ").count(), 0);
    assert!(svg.contains("data-vellum-id=\"left-mark\" transform=\"translate(4 4)"));
    assert!(svg.contains("data-vellum-id=\"right-mark\" transform=\"translate(47 4)"));
    assert!(svg.contains("<path d="));
    let zpl = fs::read_to_string(dir.join("reopened.zpl")).unwrap();
    assert!(zpl.contains("^GFA,"));
    assert!(!zpl.contains("^A0"));
    let printed = success(
        dir,
        &[
            "print",
            "relocated/reopen.vpack",
            "--format",
            "zpl",
            "--dpi",
            "300",
            "--dry-run",
        ],
    );
    let receipt: Value = serde_json::from_slice(&printed.stdout).unwrap();
    assert_eq!(
        receipt["payload"]["sha256"],
        ir::Sha256Digest::of(zpl.as_bytes()).as_str()
    );

    for (policy, fallback, expected) in [
        ("error", absolute_arabic_path(), "overflows 35 × 8 mm"),
        ("shrink", String::new(), "is unavailable"),
    ] {
        let mut args = vec![
            "typography",
            "f03.vellum",
            "--element",
            "rtl",
            "--font-sha256",
            MISSING,
            "--overflow",
            policy,
            "-o",
            "invalid.vellum",
        ];
        if !fallback.is_empty() {
            fs::write(dir.join("latin.ttf"), LATIN).unwrap();
            args.extend(["--fallback-font", "latin.ttf", "--fallback-font", &fallback]);
        }
        success(dir, &args);
        let failure = run(
            dir,
            &[
                "compile",
                "invalid.vellum",
                "--format",
                "pdf",
                "-o",
                "invalid.pdf",
            ],
        );
        assert!(!failure.status.success());
        assert!(String::from_utf8_lossy(&failure.stderr).contains(expected));
        assert!(!dir.join("invalid.pdf").exists());
        fs::remove_file(dir.join("invalid.vellum")).unwrap();
    }
}

fn absolute_arabic_path() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../qualification/f03/fonts/VellumF03Arabic.ttf")
        .into_os_string()
        .into_string()
        .unwrap()
}
