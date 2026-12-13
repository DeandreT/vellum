use std::process::Command;

#[test]
fn no_proof_or_connection_details_on_refusal() {
    for mode in ["check-compatibility", "api", "agent", "worker"] {
        let output = Command::new(env!("CARGO_BIN_EXE_vellum-service"))
            .env_clear()
            .env("VELLUM_MODE", "azure")
            .env(
                "VELLUM_EXPECTED_DATABASE_HOST",
                "intended.postgres.database.azure.com",
            )
            .env(
                "DATABASE_URL",
                "postgres://fixture:unused-marker@other.invalid/vellum",
            )
            .arg(mode)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("unexpected database target"));
        assert!(!error.contains("unused-marker"));
    }
    let extra = Command::new(env!("CARGO_BIN_EXE_vellum-service"))
        .env_clear()
        .args(["check-compatibility", "extra"])
        .output()
        .unwrap();
    assert!(!extra.status.success());
    assert!(extra.stdout.is_empty());
    assert!(
        String::from_utf8(extra.stderr)
            .unwrap()
            .contains("without arguments")
    );
}
