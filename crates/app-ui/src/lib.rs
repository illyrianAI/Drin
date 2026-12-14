//! Drin's egui front-end.

mod actions;
mod app;
mod builtins;
mod commands;
#[cfg(feature = "dev-tools")]
mod debug_script;
#[cfg(feature = "dev-tools")]
mod debug_shot;
mod dialog;
pub(crate) mod doc_view;
#[cfg(test)]
mod e2e_journey_tests;
mod editor_decor;
mod editor_view;
mod ext;
#[cfg(test)]
mod frame_tests;
mod highlight;
mod housekeeping;
mod i18n;
#[cfg(test)]
mod idle_tests;
mod journal;
mod keybindings;
mod large_view;
#[cfg(test)]
mod leak_tests;
mod options;
mod panels;
#[cfg(test)]
mod platform_and_ux_tests;
mod preview;
#[cfg(test)]
mod security_and_edges_tests;
mod shared;
mod tab;
mod theme;
mod usage;
mod window;
#[cfg(test)]
mod zoom_tests;

#[cfg(not(target_os = "android"))]
use std::path::PathBuf;

#[cfg(target_os = "android")]
pub use app_shell::AndroidApp;
pub use app_shell::ShellError;
#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
pub use git_companion::{run_companion as run_git_companion, COMPANION_ARG as GIT_COMPANION_ARG};
pub use options::{parse as parse_options, Options, Parsed, USAGE};

/// Starts the application; `files` are opened in addition to the restored session.
#[cfg(not(target_os = "android"))]
pub fn run(files: Vec<PathBuf>) -> Result<(), ShellError> {
    run_with(Options { files, ..Options::default() })
}

/// Starts the application with command-line options.
#[cfg(not(target_os = "android"))]
pub fn run_with(mut options: Options) -> Result<(), ShellError> {
    if options.files.iter().chain(&options.dev_extensions).any(|p| p.is_relative()) {
        let cwd = std::env::current_dir().map_err(|e| ShellError::Instance(e.to_string()))?;
        for path in options.files.iter_mut().chain(&mut options.dev_extensions) {
            if path.is_relative() {
                *path = cwd.join(&*path);
            }
        }
    }
    start_with(options, app_shell::run)
}

fn start_with(options: Options, run: impl FnOnce(app::DrinApp) -> Result<(), ShellError>) -> Result<(), ShellError> {
    let root = app_io::paths::config_dir().map_err(|e| ShellError::Instance(e.to_string()))?.join("instance");
    let request = app_io::instance::OpenRequest {
        files: options.files.clone(),
        safe_mode: options.safe_mode,
        development: !options.dev_extensions.is_empty(),
    };
    let instance =
        match app_io::instance::Instance::start(&root, &request).map_err(|e| ShellError::Instance(e.to_string()))? {
            app_io::instance::Startup::Forwarded => return Ok(()),
            app_io::instance::Startup::Primary(instance) => instance,
        };
    // This thread becomes the UI thread: extension code must never run on it.
    #[cfg(feature = "plugins")]
    plugin_host::slot::forbid_calls_on_this_thread();
    let session = app_io::Session::load();
    let mut app = app::DrinApp::with_options(session, options);
    app.set_instance(instance);
    run(app)
}

/// Starts Drin in the Android activity using the app's private storage.
#[cfg(target_os = "android")]
pub fn run_android(activity: AndroidApp) -> Result<(), ShellError> {
    let private_dir = activity
        .internal_data_path()
        .ok_or_else(|| ShellError::Instance("missing Android private directory".into()))?;
    app_io::paths::init_android_config(private_dir).map_err(|e| ShellError::Instance(e.to_string()))?;
    let documents = app_io::paths::android_documents_dir().map_err(|e| ShellError::Instance(e.to_string()))?;
    app_io::files::ensure_private_dir(&documents).map_err(|e| ShellError::Instance(e.to_string()))?;
    start_with(Options::default(), |app| app_shell::run_android(app, activity))
}
