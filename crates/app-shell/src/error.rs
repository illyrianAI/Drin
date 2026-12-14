/// Failures of the native shell. Window-system errors are reported as text so this type stays small.
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    #[error("could not coordinate with Drin: {0}")]
    Instance(String),
    #[error("could not start the event loop: {0}")]
    EventLoop(String),
    #[error("could not create a window: {0}")]
    Window(String),
    #[error("could not draw to the window: {0}")]
    Surface(String),
    #[error("the interface crashed ({0}); unsaved work was written to the recovery journal")]
    Panic(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_name_the_failing_step() {
        assert_eq!(ShellError::EventLoop("x".into()).to_string(), "could not start the event loop: x");
        assert!(ShellError::Window("y".into()).to_string().contains("create a window"));
        assert!(ShellError::Surface("z".into()).to_string().contains("draw"));
    }
}
