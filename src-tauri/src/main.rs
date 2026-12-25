#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    // The installer runs `extendo.exe --setup` / `--unsetup` with administrator rights.
    #[cfg(windows)]
    if let Some(code) = extendo_lib::windows_cli() {
        std::process::exit(code);
    }
    extendo_lib::run()
}
