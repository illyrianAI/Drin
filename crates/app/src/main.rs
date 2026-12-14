#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> Result<(), app_ui::ShellError> {
    let arguments = std::env::args_os().skip(1);
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    if arguments.len() == 1 && std::env::args_os().nth(1).is_some_and(|arg| arg == app_ui::GIT_COMPANION_ARG) {
        if let Err(error) = app_ui::run_git_companion() {
            eprintln!("drin: {error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    match app_ui::parse_options(arguments) {
        app_ui::Parsed::Run(options) => app_ui::run_with(options),
        app_ui::Parsed::Help => {
            println!("{}", app_ui::USAGE);
            Ok(())
        }
        app_ui::Parsed::Error(message) => {
            eprintln!("drin: {message}\n{}", app_ui::USAGE);
            std::process::exit(2)
        }
    }
}
