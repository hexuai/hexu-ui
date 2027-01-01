#![cfg(target_os = "ios")]

include!("../../src/lib.rs");

#[unsafe(no_mangle)]
pub extern "C" fn hexu_ui_run_ios() -> i32 {
    match ios_host::run() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("hexu: {error}");
            1
        }
    }
}
