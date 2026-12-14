use super::{run_loop, EventLoop, Host, ShellError, UserEvent};
use crate::AndroidApp;
use winit::platform::android::EventLoopBuilderExtAndroid;

/// Runs the shell on the native Android activity thread.
pub fn run_android(host: impl Host, activity: AndroidApp) -> Result<(), ShellError> {
    run_loop(host, EventLoop::<UserEvent>::with_user_event().with_android_app(activity).build())
}
