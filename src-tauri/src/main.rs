#![cfg_attr(all(windows, not(debug_assertions), not(feature = "essai")), windows_subsystem = "windows")] fn main() { // Windows : pas de console a cote de la fenetre (Release)
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = fitra_logiciel::cli(&args) {
        std::process::exit(code);
    }
    fitra_logiciel::run();
}
