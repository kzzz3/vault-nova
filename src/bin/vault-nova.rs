#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let vault_path = vault_nova::vault::resolve_default_vault_path();
    if let Err(error) = vault_nova::desktop::run(vault_path) {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
}
