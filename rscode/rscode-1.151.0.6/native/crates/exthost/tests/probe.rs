//! The `exthost-probe` command line.

#[test]
fn an_unknown_flag_is_refused() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_exthost-probe")).arg("--bogus").env_remove("RUST_BACKTRACE").env_remove("RUST_LIB_BACKTRACE").output().unwrap();
    assert_eq!((output.status.success(), String::from_utf8_lossy(&output.stderr).as_ref()), (false, "Error: unknown flag --bogus\n"));
}
