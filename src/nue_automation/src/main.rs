//! nue_automation - the command line face of the automation layer.
//!
//! The engine calls the library directly, so this program is only here for
//! the scripts and for manual testing:
//!
//!     nue_automation click 400 300 left 1
//!     nue_automation type_text "hello there"
//!     nue_automation hotkey ctrl c
//!     nue_automation list_windows

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        let code = nue_automation::run_cli("", &[]);
        std::process::exit(code);
    }
    let command = args[0].clone();
    let rest: Vec<String> = args[1..].to_vec();
    let code = nue_automation::run_cli(&command, &rest);
    std::process::exit(code);
}
