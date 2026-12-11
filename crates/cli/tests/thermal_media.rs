use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use ir::Sha256Digest;
use serde_json::{Value, json};

const CARTON: &str = include_str!("../../../examples/carton-4x6.vellum");
const DATA: &str = include_str!("../../../examples/carton-data.json");
const MEDIA_PROFILE: &str =
    include_str!("../../../examples/print-qualification/carton-zpl-media-profile.json");

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vellum"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn success(dir: &Path, args: &[&str]) -> Value {
    let output = run(dir, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn write_json(dir: &Path, name: &str, value: &Value) {
    fs::write(dir.join(name), serde_json::to_vec(value).unwrap()).unwrap();
}

fn fixtures(dir: &Path) -> Value {
    fs::write(dir.join("carton.vellum"), CARTON).unwrap();
    fs::write(dir.join("carton.json"), DATA).unwrap();
    let mut continuous: Value = serde_json::from_str(CARTON).unwrap();
    continuous["stock"]["gap"] = json!(0);
    write_json(dir, "continuous.vellum", &continuous);
    serde_json::from_str(MEDIA_PROFILE).unwrap()
}

#[test]
fn f08_zpl_media_modes_keep_carton_bounds_and_registration_in_software_capture() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut profile = fixtures(dir);
    let cases = [
        (
            "203", "gap_web", "tear_off", "^MNY^MMT", "812", "1218", "48,56",
        ),
        (
            "300",
            "continuous",
            "cutter",
            "^MNN^MMC",
            "1200",
            "1800",
            "71,83",
        ),
        (
            "600",
            "black_mark",
            "peel_off",
            "^MNM,0^MMP",
            "2400",
            "3600",
            "142,165",
        ),
        (
            "600", "gap_web", "rewind", "^MNY^MMR", "2400", "3600", "142,165",
        ),
    ];
    #[cfg(unix)]
    {
        fs::create_dir(dir.join("capture")).unwrap();
        write_json(
            dir,
            "routes.json",
            &json!({
                "f08": {"format": "zpl", "destination": {"type": "capture_file", "directory": dir.join("capture")}}
            }),
        );
    }
    for (dpi, sensor, finishing, commands, width, height, origin) in cases {
        profile["dpi"] = json!(dpi.parse::<u16>().unwrap());
        let request = json!({"sensor": sensor, "finishing": finishing});
        profile["media"]["supported"] = json!([&request]);
        profile["media"]["request"] = request;
        write_json(dir, "profile.json", &profile);
        let template = if sensor == "continuous" {
            "continuous.vellum"
        } else {
            "carton.vellum"
        };
        let name = format!("{dpi}-{finishing}");
        let path = format!("{name}.zpl");
        let args = [
            template,
            "--data",
            "carton.json",
            "--format",
            "zpl",
            "--dpi",
            dpi,
            "--thermal-profile",
            "profile.json",
        ];
        let compiled = success(
            dir,
            &[&["compile"], args.as_slice(), &["-o", &path]].concat(),
        );
        let zpl = fs::read_to_string(dir.join(path)).unwrap();
        assert!(zpl.starts_with(&format!(
            "^XA\n{commands}\n^PW{width}^LL{height}^LH0,0^CI28\n"
        )));
        assert!(zpl.contains(&format!("^FO{origin}^A0")));
        assert_eq!(compiled["sha256"], json!(Sha256Digest::of(zpl.as_bytes())));

        let receipt = success(dir, &[&["print"], args.as_slice(), &["--dry-run"]].concat());
        assert_eq!(receipt["payload"]["sha256"], compiled["sha256"]);
        assert_eq!(receipt["status"], "dry_run");
        #[cfg(unix)]
        {
            let receipt = success(
                dir,
                &[
                    &["print"],
                    args.as_slice(),
                    &[
                        "--route",
                        "f08",
                        "--routes",
                        "routes.json",
                        "--journal",
                        "journal.jsonl",
                        "--job-id",
                        &name,
                    ],
                ]
                .concat(),
            );
            assert_eq!(receipt["outcome"]["evidence"]["kind"], "capture_file");
            assert_eq!(
                fs::read(dir.join("capture").join(format!("{name}.print"))).unwrap(),
                zpl.as_bytes()
            );
        }
    }
}

#[test]
fn f08_unset_media_leaves_the_reference_carton_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut profile = fixtures(dir);
    profile.as_object_mut().unwrap().remove("media");
    write_json(dir, "profile.json", &profile);
    let args = ["carton.vellum", "--data", "carton.json", "--format", "zpl"];
    let default = success(
        dir,
        &[&["compile"], args.as_slice(), &["-o", "default.zpl"]].concat(),
    );
    let profile = success(
        dir,
        &[
            &["compile"],
            args.as_slice(),
            &["--thermal-profile", "profile.json", "-o", "native.zpl"],
        ]
        .concat(),
    );
    assert_eq!(default["bytes"], 544);
    assert_eq!(
        default["sha256"],
        "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"
    );
    assert_eq!(default["sha256"], profile["sha256"]);
    assert_eq!(
        fs::read(dir.join("default.zpl")).unwrap(),
        fs::read(dir.join("native.zpl")).unwrap()
    );
}

#[test]
fn f08_media_raster_and_unsupported_device_requests_use_the_same_profile() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut profile = fixtures(dir);
    profile["output"]["mode"] = json!("raster");
    write_json(dir, "profile.json", &profile);
    let args = [
        "compile",
        "carton.vellum",
        "--data",
        "carton.json",
        "--thermal-profile",
        "profile.json",
    ];
    success(
        dir,
        &[args.as_slice(), &["--format", "zpl", "-o", "raster.zpl"]].concat(),
    );
    let rendered = fs::read_to_string(dir.join("raster.zpl")).unwrap();
    assert!(rendered.starts_with("^XA\n^MNY^MMT\n^PW812^LL1218^LH0,0^CI28\n^FO0,0^GFA,"));

    // Both modes appear in the capabilities, but the cross-pair does not.
    let mut wrong_pair = profile.clone();
    wrong_pair["media"]["supported"] = json!([
        {"sensor": "gap_web", "finishing": "cutter"},
        {"sensor": "black_mark", "finishing": "tear_off"},
    ]);
    let mut wrong_stock = profile.clone();
    let mode = json!({"sensor": "continuous", "finishing": "cutter"});
    wrong_stock["media"]["supported"] = json!([mode]);
    wrong_stock["media"]["request"] = mode;
    let mut wrong_language = profile.clone();
    wrong_language["format"] = json!("tspl");
    let mut wrong_output = profile;
    wrong_output["output"] = json!({"mode": "zpl_recall", "form": "R:TEST.ZPL"});

    for (profile, format, reason) in [
        (
            wrong_pair,
            "zpl",
            "does not declare the requested sensor and finishing pair",
        ),
        (
            wrong_stock,
            "zpl",
            "continuous stock requires a zero template gap",
        ),
        (
            wrong_language,
            "tspl",
            "media requests require native or raster ZPL",
        ),
        (
            wrong_output,
            "zpl",
            "media requests require native or raster ZPL",
        ),
    ] {
        write_json(dir, "profile.json", &profile);
        let rejected = run(
            dir,
            &[args.as_slice(), &["--format", format, "-o", "denied.zpl"]].concat(),
        );
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains(reason));
        assert!(!dir.join("denied.zpl").exists());
    }
}
