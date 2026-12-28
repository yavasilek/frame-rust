//! When a wallpaper with sound has to be silent: another application plays, or a fullscreen or
//! maximized window is open on any monitor.

use std::time::{Duration, Instant};

use frame_audio::OtherAudioMonitor;
use frame_scene::AppSettings;

/// A worker asks at least twice a second while its wallpaper runs. After a longer gap (a pause)
/// nobody listened, so the wait for silence starts again.
const LONGEST_GAP: Duration = Duration::from_secs(3);

/// Applies the saved sound rules to one wallpaper.
pub(crate) struct SoundRules {
    other_audio: Option<OtherAudioMonitor>,
    silence: Silence,
}

impl SoundRules {
    /// Starts listening to other applications when a rule needs it and the wallpaper is `audible`
    /// at all.
    pub(crate) fn start(settings: &AppSettings, audible: bool) -> Self {
        let resume_after = (settings.mute_on_fullscreen || settings.mute_on_maximized)
            .then_some(settings.resume_audio_minutes)
            .filter(|&minutes| minutes > 0)
            .map(|minutes| Duration::from_secs(u64::from(minutes) * 60));
        let listens = audible && (settings.mute_on_other_audio || resume_after.is_some());
        Self {
            other_audio: listens.then(crate::start_other_audio_monitor),
            silence: Silence::new(settings.mute_on_other_audio, resume_after, Instant::now()),
        }
    }

    /// Whether the wallpaper must be silent now. `window_mute` comes from the desktop host.
    pub(crate) fn silenced(&mut self, window_mute: bool) -> bool {
        let playing = self
            .other_audio
            .as_ref()
            .is_some_and(OtherAudioMonitor::is_other_app_playing);
        self.silence.update(Instant::now(), window_mute, playing)
    }

    pub(crate) fn stop(&mut self) {
        if let Some(monitor) = self.other_audio.as_mut() {
            monitor.stop();
        }
    }
}

/// The decision itself, without clocks or devices.
struct Silence {
    mute_on_other_audio: bool,
    /// Play again behind a window once the PC has been silent for this long.
    resume_after: Option<Duration>,
    /// Since when a window covers a monitor and no other application has played.
    quiet_since: Instant,
    last_update: Instant,
    covered: bool,
}

impl Silence {
    const fn new(mute_on_other_audio: bool, resume_after: Option<Duration>, now: Instant) -> Self {
        Self {
            mute_on_other_audio,
            resume_after,
            quiet_since: now,
            last_update: now,
            covered: false,
        }
    }

    fn update(&mut self, now: Instant, covered: bool, playing: bool) -> bool {
        let just_covered = covered && !self.covered;
        if playing || just_covered || now.duration_since(self.last_update) > LONGEST_GAP {
            self.quiet_since = now;
        }
        self.covered = covered;
        self.last_update = now;
        let waited = self
            .resume_after
            .is_some_and(|wait| now.duration_since(self.quiet_since) >= wait);
        self.mute_on_other_audio && playing || covered && !waited
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(300);

    /// Updates twice a second for `secs` and returns the last answer.
    fn run(
        rules: &mut Silence,
        now: &mut Instant,
        secs: u64,
        covered: bool,
        playing: bool,
    ) -> bool {
        let mut silenced = false;
        for _ in 0..secs * 2 {
            *now += Duration::from_millis(500);
            silenced = rules.update(*now, covered, playing);
        }
        silenced
    }

    #[test]
    fn a_quiet_moment_in_a_film_stays_silent() {
        let mut now = Instant::now();
        let mut rules = Silence::new(true, None, now);
        assert!(!run(&mut rules, &mut now, 600, false, false));
        assert!(run(&mut rules, &mut now, 60, true, true));
        assert!(run(&mut rules, &mut now, 3600, true, false));
        assert!(!run(&mut rules, &mut now, 1, false, false));
    }

    #[test]
    fn sound_returns_after_the_wait_and_leaves_when_another_app_plays() {
        let mut now = Instant::now();
        let mut rules = Silence::new(false, Some(WAIT), now);
        // The silence before the window opened does not count.
        assert!(!run(&mut rules, &mut now, 900, false, false));
        assert!(run(&mut rules, &mut now, 299, true, false));
        assert!(!run(&mut rules, &mut now, 2, true, false));
        assert!(run(&mut rules, &mut now, 1, true, true));
        assert!(run(&mut rules, &mut now, 299, true, false));
        assert!(!run(&mut rules, &mut now, 2, true, false));
    }

    #[test]
    fn a_pause_starts_the_wait_again() {
        let mut now = Instant::now();
        let mut rules = Silence::new(false, Some(WAIT), now);
        assert!(run(&mut rules, &mut now, 200, true, false));
        now += Duration::from_secs(600);
        assert!(rules.update(now, true, false));
        assert!(run(&mut rules, &mut now, 299, true, false));
        assert!(!run(&mut rules, &mut now, 2, true, false));
    }

    #[test]
    fn without_windows_only_the_other_app_rule_applies() {
        let mut now = Instant::now();
        let mut on = Silence::new(true, Some(WAIT), now);
        assert!(run(&mut on, &mut now, 5, false, true));
        assert!(!run(&mut on, &mut now, 1, false, false));
        let mut off = Silence::new(false, Some(WAIT), now);
        assert!(!run(&mut off, &mut now, 5, false, true));
    }
}
