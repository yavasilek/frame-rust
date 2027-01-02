//! Hides the desktop icons, and the taskbar if wanted, after the chosen idle time and brings them
//! back at the first input (#113, #322). A small guard process shows them again if this one dies while they are hidden.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

use frame_desktop_host::icons::{
    MARKER_BOTH, MARKER_TASKBAR, desktop_icons_visible, input_idle_time, set_desktop_icons_visible,
    set_taskbar_visible, taskbar_visible, undo_marker,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What the next step should be.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Hide,
    Show,
    /// Explorer restarted and brought the icons back while we are still idle.
    HideAgain,
    Keep,
}

fn next_step(idle_long_enough: bool, hidden_by_us: bool, visible: Option<bool>) -> Step {
    match (idle_long_enough, hidden_by_us, visible) {
        // Only icons that show are ours to hide: with "Show desktop icons" off, leave them be.
        (true, false, Some(true)) => Step::Hide,
        (true, true, Some(true)) => Step::HideAgain,
        (false, true, _) => Step::Show,
        _ => Step::Keep,
    }
}

fn marker_text((icons, taskbar): (bool, bool)) -> &'static str {
    match (icons, taskbar) {
        (true, true) => MARKER_BOTH,
        (false, true) => MARKER_TASKBAR,
        _ => "",
    }
}

fn hide_now((icons, taskbar): (bool, bool)) {
    if icons {
        set_desktop_icons_visible(false);
    }
    if taskbar {
        set_taskbar_visible(false);
    }
}

pub(crate) struct IconAutoHider {
    /// Exists while the icons are hidden by us, so that a later start can undo it.
    marker: PathBuf,
    worker_exe: PathBuf,
    /// What of it is hidden by us now: the icons, the taskbar.
    hidden: (bool, bool),
    guard: Option<Child>,
}

impl IconAutoHider {
    /// Also shows icons an earlier run left hidden.
    pub(crate) fn new(marker: PathBuf, worker_exe: &Path) -> Self {
        undo_marker(&marker);
        Self {
            marker,
            worker_exe: worker_exe.to_path_buf(),
            hidden: (false, false),
            guard: None,
        }
    }

    /// Call regularly. `after` is the idle time that hides the icons, `None` when switched off.
    /// Returns whether they are hidden now, so the caller can look again soon.
    pub(crate) fn tick(&mut self, after: Option<Duration>, taskbar: bool) -> bool {
        let ours = self.hidden != (false, false);
        if after.is_none() && !ours {
            return false;
        }
        let idle = after.is_some_and(|after| input_idle_time() >= after);
        let showing = if idle {
            (
                desktop_icons_visible() == Some(true),
                taskbar && taskbar_visible(),
            )
        } else {
            (false, false)
        };
        // Of what came back while we are idle, only what was hidden by us.
        let showing = if ours {
            (showing.0 && self.hidden.0, showing.1 && self.hidden.1)
        } else {
            showing
        };
        match next_step(idle, ours, Some(showing.0 || showing.1)) {
            Step::Hide => self.hide(showing),
            Step::HideAgain => hide_now(showing),
            Step::Show => self.show(),
            Step::Keep => {}
        }
        self.hidden != (false, false)
    }

    fn hide(&mut self, what: (bool, bool)) {
        // Without the way back, do not hide.
        if let Err(err) = std::fs::write(&self.marker, marker_text(what)) {
            tracing::warn!(
                "desktop icons stay: cannot write {}: {err}",
                self.marker.display()
            );
            return;
        }
        match Command::new(&self.worker_exe)
            .arg("icon-guard")
            .arg("--pid")
            .arg(std::process::id().to_string())
            .arg("--marker")
            .arg(&self.marker)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            Ok(guard) => self.guard = Some(guard),
            Err(err) => {
                tracing::warn!("desktop icons stay: cannot start the icon guard: {err}");
                let _ = std::fs::remove_file(&self.marker);
                return;
            }
        }
        hide_now(what);
        self.hidden = what;
    }

    /// Shows the icons if this hid them.
    pub(crate) fn show(&mut self) {
        if self.hidden.0 {
            set_desktop_icons_visible(true);
        }
        if self.hidden.1 {
            set_taskbar_visible(true);
        }
        if self.hidden == (false, false) {
            return;
        }
        self.hidden = (false, false);
        let _ = std::fs::remove_file(&self.marker);
        if let Some(mut guard) = self.guard.take() {
            let _ = guard.kill();
            let _ = guard.wait();
        }
    }
}

impl Drop for IconAutoHider {
    fn drop(&mut self) {
        self.show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_icons_that_show_are_hidden_and_only_ours_are_shown_again() {
        assert_eq!(next_step(true, false, Some(true)), Step::Hide);
        // Switched off in Explorer, or no desktop: not ours.
        assert_eq!(next_step(true, false, Some(false)), Step::Keep);
        assert_eq!(next_step(true, false, None), Step::Keep);
        assert_eq!(next_step(false, false, Some(false)), Step::Keep);
        // Ours: back at the first input, hidden again after an Explorer restart.
        assert_eq!(next_step(false, true, None), Step::Show);
        assert_eq!(next_step(true, true, Some(false)), Step::Keep);
        assert_eq!(next_step(true, true, Some(true)), Step::HideAgain);
    }
}
