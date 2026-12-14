//! Debounced application-owned preferences persistence, independent of theme and session writes.

use app_io::Settings;
use std::time::{Duration, Instant};

const WRITE_DELAY: Duration = Duration::from_millis(350);
const RETRY_DELAY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Status {
    #[default]
    Ready,
    Pending,
    Saved,
    Failed,
    Unsupported,
}

impl Status {
    pub(crate) fn label(self) -> std::borrow::Cow<'static, str> {
        use crate::i18n::tr;
        match self {
            Self::Ready => "".into(),
            Self::Pending => tr("settings.saving", "Saving settings…"),
            Self::Saved => tr("status.settings_saved", "Settings saved"),
            Self::Failed => tr("settings.save_failed", "Could not save settings. Retrying…"),
            Self::Unsupported => tr("settings.newer_version", "Settings were created by a newer version of Drin."),
        }
    }
}

#[derive(Default)]
pub(crate) struct Preferences {
    observed: Settings,
    saved: Settings,
    due: Option<Instant>,
    pub status: Status,
}

impl Preferences {
    pub fn new(settings: &Settings) -> Self {
        Self { observed: settings.clone(), saved: settings.clone(), ..Self::default() }
    }

    pub fn changed(&mut self, settings: &Settings, now: Instant) -> bool {
        if &self.observed == settings {
            return false;
        }
        self.observed.clone_from(settings);
        if self.status != Status::Unsupported {
            let dirty = self.saved != self.observed;
            self.due = dirty.then_some(now + WRITE_DELAY);
            self.status = if dirty { Status::Pending } else { Status::Saved };
        }
        true
    }

    pub fn tick(&mut self, now: Instant, save: impl FnOnce(&Settings) -> app_io::IoResult<()>) -> Option<Duration> {
        let due = self.due?;
        if now < due {
            return Some(due - now);
        }
        match save(&self.observed) {
            Ok(()) => {
                self.saved.clone_from(&self.observed);
                self.due = None;
                self.status = Status::Saved;
                None
            }
            Err(app_io::IoError::SettingsVersion(_)) => {
                self.due = None;
                self.status = Status::Unsupported;
                None
            }
            Err(_) => {
                self.due = Some(now + RETRY_DELAY);
                self.status = Status::Failed;
                Some(RETRY_DELAY)
            }
        }
    }

    pub fn flush(&mut self, settings: &Settings) {
        self.flush_with(settings, Settings::save);
    }

    pub(crate) fn flush_with(&mut self, settings: &Settings, save: impl FnOnce(&Settings) -> app_io::IoResult<()>) {
        let now = Instant::now();
        self.changed(settings, now);
        if self.due.is_some() {
            self.due = Some(now);
            self.tick(now, save);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_only_the_latest_edit_and_retries_failure() {
        let now = Instant::now();
        let mut settings = Settings::default();
        let mut prefs = Preferences::new(&settings);
        settings.word_wrap = true;
        assert!(prefs.changed(&settings, now));
        settings.tab_width = 8;
        assert!(prefs.changed(&settings, now + WRITE_DELAY));
        assert_eq!(prefs.tick(now + WRITE_DELAY, |_| panic!("debounced")), Some(WRITE_DELAY));
        let due = now + WRITE_DELAY * 2;
        assert_eq!(prefs.tick(due, |_| Err(app_io::IoError::NoConfigDir)), Some(RETRY_DELAY));
        assert!(prefs.status == Status::Failed);
        assert_eq!(
            prefs.tick(due + RETRY_DELAY, |saved| {
                assert_eq!(saved, &settings);
                Ok(())
            }),
            None
        );
        assert!(prefs.status == Status::Saved);
    }
}
