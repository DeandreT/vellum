use formats::workstation::*;

#[cfg(not(feature = "workstation"))]
#[test]
fn no_workstation_access_without_feature() {
    let id = ir::FontIdentity {
        family: "Carlito".into(),
        weight: 700,
        italic: false,
        sha256: String::from("bb5d20f79b82599ec72983597437373a80f2d2085fa91fc144fd74e876a594db")
            .try_into()
            .unwrap(),
    };
    assert!(discover().unwrap().is_empty());
    assert!(resolve(&id).is_err());
    assert!(resolve_substitute(&id).is_err());
}

#[cfg(feature = "workstation")]
#[test]
fn explicit_replacement_has_pinned_faces_and_real_outlines() {
    assert!(CARLITO_LICENSE.contains("Copyright 2013 The Carlito Project Authors"));
    assert!(CARLITO_LICENSE.contains("SIL OPEN FONT LICENSE Version 1.1"));
    assert!(carlito(600).is_err());
    for (weight, sha, advance) in [
        (
            400,
            "f6418f708baede9789daef5d458c0f53d2a888af9820e8062934e504fedc6595",
            1185,
        ),
        (
            700,
            "bb5d20f79b82599ec72983597437373a80f2d2085fa91fc144fd74e876a594db",
            1241,
        ),
    ] {
        let id = carlito(weight).unwrap();
        assert_eq!(id.family, "Carlito");
        assert_eq!(id.weight, weight);
        assert!(!id.italic);
        assert_eq!(id.sha256.as_str(), sha);
        let bytes = resolve_substitute(&id).unwrap();
        check_editable_embedding(&bytes).unwrap();
        let face = rustybuzz::Face::from_slice(&bytes, 0).unwrap();
        assert_eq!(face.units_per_em(), 2048);
        assert_eq!(face.width(), ttf_parser::Width::Normal);
        assert!(!face.is_variable());
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.push_str("A+01");
        let run = rustybuzz::shape(&face, &[], buffer);
        assert_eq!(run.glyph_positions()[0].x_advance, advance);
        for glyph in run.glyph_infos() {
            assert_ne!(glyph.glyph_id, 0);
            assert!(
                face.glyph_bounding_box(ttf_parser::GlyphId(glyph.glyph_id as u16))
                    .is_some()
            );
        }
        let asset = ir::EmbeddedFont::linked(id, true, bytes).unwrap();
        let saved = serde_json::to_vec(&asset).unwrap();
        assert!(saved.len() < 512);
        let reopened: ir::EmbeddedFont = serde_json::from_slice(&saved).unwrap();
        assert!(reopened.bytes().is_empty());
        assert!(reopened.is_substitute());
        assert_eq!(reopened.linked_identity(), asset.linked_identity());
    }
}

#[cfg(feature = "workstation")]
#[test]
fn linking_and_editable_embedding_have_distinct_requirements() {
    let mut data = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf").to_vec();
    let face = ttf_parser::Face::parse(&data, 0).unwrap();
    let table = face
        .raw_face()
        .table(ttf_parser::Tag::from_bytes(b"OS/2"))
        .unwrap();
    let start = table.as_ptr() as usize - data.as_ptr() as usize;
    for (flag, allowed) in [
        (0u16, true),
        (8, true),
        (4, false),
        (2, false),
        (0x200, false),
    ] {
        data[start + 8..start + 10].copy_from_slice(&flag.to_be_bytes());
        assert_eq!(check_editable_embedding(&data).is_ok(), allowed, "{flag}");
        identify(&data).unwrap();
    }
    data[start + 7] = 3;
    assert!(identify(&data).is_err());
    assert!(identify(b"not a font").is_err());
}

#[cfg(all(
    feature = "workstation",
    any(target_os = "linux", target_os = "windows")
))]
#[test]
fn installed_faces_are_exact_and_selected_files_last_only_for_the_session() {
    use std::{env, fs, process::Command};
    const CHILD: &str = "VELLUM_FONT_FIXTURE_CHILD";
    const LATIN: &[u8] = include_bytes!("../../../qualification/f03/fonts/VellumF03Latin.ttf");
    let Some(root) = env::var_os(CHILD) else {
        // A child process isolates the platform font inventory and global session.
        let root = env::temp_dir().join(format!("vellum-face-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let dir = root.join("Fonts");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("chosen.ttf"), LATIN).unwrap();
        let mut child = Command::new(env::current_exe().unwrap());
        #[cfg(target_os = "linux")]
        {
            let config = root.join("fonts.conf");
            fs::write(
                &config,
                format!("<fontconfig><dir>{}</dir></fontconfig>", dir.display()),
            )
            .unwrap();
            child.env("FONTCONFIG_FILE", config);
        }
        #[cfg(target_os = "windows")]
        child.env("SYSTEMROOT", &root).env("USERPROFILE", &root);
        let status = child
            .env(CHILD, &root)
            .args([
                "--exact",
                "installed_faces_are_exact_and_selected_files_last_only_for_the_session",
            ])
            .status();
        fs::remove_dir_all(root).unwrap();
        assert!(status.unwrap().success());
        return;
    };
    let file = std::path::PathBuf::from(root).join("Fonts/chosen.ttf");
    let id = identify(LATIN).unwrap();
    assert_eq!(discover().unwrap(), std::slice::from_ref(&id));
    assert_eq!(resolve(&id).unwrap(), LATIN);
    assert!(resolve(&carlito(700).unwrap()).is_err());
    let mut wrong = id.clone();
    wrong.italic = true;
    assert!(resolve(&wrong).is_err());
    wrong = id.clone();
    wrong.weight = 700;
    assert!(resolve(&wrong).is_err());
    let mut changed = LATIN.to_vec();
    changed.extend_from_slice(&[0; 4]);
    fs::write(&file, &changed).unwrap();
    assert!(resolve(&id).is_err());
    assert_eq!(discover().unwrap(), [identify(&changed).unwrap()]);
    fs::remove_file(&file).unwrap();
    assert!(discover().unwrap().is_empty());
    assert!(resolve(&id).is_err());
    register(changed).unwrap();
    assert!(resolve(&id).is_err());
    assert_eq!(register(LATIN.to_vec()).unwrap(), id);
    assert_eq!(resolve(&id).unwrap(), LATIN);
    assert!(resolve(&wrong).is_err());
    clear();
    assert!(resolve(&id).is_err());
    register(LATIN.to_vec()).unwrap();
    assert_eq!(resolve(&id).unwrap(), LATIN);
    clear();
}
