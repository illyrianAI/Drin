//! NativeActivity launcher for the Android build.
#![cfg(target_os = "android")]

/// Called by `android-activity` on its native application thread.
#[allow(unsafe_code, reason = "Android's activity loader requires this exact exported Rust ABI symbol")]
// SAFETY: This APK contains one launcher and owns the android_main symbol.
#[unsafe(no_mangle)]
fn android_main(activity: app_ui::AndroidApp) {
    if let Err(error) = app_ui::run_android(activity) {
        eprintln!("drin: {error}");
    }
}
