//! The desktop icons: finding, hiding and showing them, and how long the PC has sat idle (#113).

use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, IsWindowVisible, SW_HIDE, SW_SHOWNA, ShowWindowAsync,
};
use windows::core::{PCWSTR, w};

fn child_of(parent: Option<HWND>, after: Option<HWND>, class: PCWSTR) -> Option<HWND> {
    // SAFETY: `class` is a static NUL-terminated string; null parent and sibling are allowed.
    unsafe { FindWindowExW(parent, after, class, None) }
        .ok()
        .filter(|hwnd| !hwnd.0.is_null())
}

/// The list view holding the desktop icons. Explorer keeps its parent `SHELLDLL_DefView` under
/// `Progman`, or under one of the top-level `WorkerW` windows.
fn icon_list() -> Option<HWND> {
    let under = |top: HWND| {
        child_of(Some(top), None, w!("SHELLDLL_DefView"))
            .and_then(|view| child_of(Some(view), None, w!("SysListView32")))
    };
    if let Some(list) = child_of(None, None, w!("Progman")).and_then(under) {
        return Some(list);
    }
    let mut worker = None;
    while let Some(next) = child_of(None, worker, w!("WorkerW")) {
        if let Some(list) = under(next) {
            return Some(list);
        }
        worker = Some(next);
    }
    None
}

/// Whether the desktop icons are showing; `None` without a desktop.
#[must_use]
pub fn desktop_icons_visible() -> Option<bool> {
    // SAFETY: The handle was just looked up; a window gone since then reads as not visible.
    icon_list().map(|list| unsafe { IsWindowVisible(list) }.as_bool())
}

/// Shows or hides the desktop icons. Nothing on disk changes, and Explorer brings them back when
/// it restarts.
pub fn set_desktop_icons_visible(visible: bool) {
    if let Some(list) = icon_list() {
        // SAFETY: Asynchronous, so a hung Explorer cannot block the caller.
        unsafe {
            let _ = ShowWindowAsync(list, if visible { SW_SHOWNA } else { SW_HIDE });
        }
    }
}

/// The taskbar of the main display and those of the others.
fn taskbars() -> Vec<HWND> {
    let mut found: Vec<HWND> = child_of(None, None, w!("Shell_TrayWnd"))
        .into_iter()
        .collect();
    let mut last = None;
    while let Some(next) = child_of(None, last, w!("Shell_SecondaryTrayWnd")) {
        found.push(next);
        last = Some(next);
    }
    found
}

/// Whether any taskbar is showing. One that Windows itself slides away counts as showing.
#[must_use]
pub fn taskbar_visible() -> bool {
    // SAFETY: The handles were just looked up; a window gone since then reads as not visible.
    taskbars()
        .into_iter()
        .any(|bar| unsafe { IsWindowVisible(bar) }.as_bool())
}

/// Shows or hides every taskbar. Explorer brings them back when it restarts.
pub fn set_taskbar_visible(visible: bool) {
    for bar in taskbars() {
        // SAFETY: Asynchronous, so a hung Explorer cannot block the caller.
        unsafe {
            let _ = ShowWindowAsync(bar, if visible { SW_SHOWNA } else { SW_HIDE });
        }
    }
}

/// What the marker file of the idle hiding says is hidden: empty means the icons, as it did when
/// there was nothing else to hide.
pub const MARKER_TASKBAR: &str = "taskbar";
/// The icons and the taskbar.
pub const MARKER_BOTH: &str = "icons taskbar";

/// Shows again what a marker file left by an earlier run says is hidden, and removes the file.
pub fn undo_marker(marker: &std::path::Path) {
    let Ok(hidden) = std::fs::read_to_string(marker) else {
        return;
    };
    if hidden != MARKER_TASKBAR {
        set_desktop_icons_visible(true);
    }
    if hidden.contains(MARKER_TASKBAR) {
        set_taskbar_visible(true);
    }
    let _ = std::fs::remove_file(marker);
}

/// Time since the last keyboard or mouse input in this session.
#[must_use]
pub fn input_idle_time() -> Duration {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is writable and carries its own size.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return Duration::ZERO;
    }
    // SAFETY: Reads the system tick count.
    let now = unsafe { GetTickCount() };
    // Both wrap after 49 days; the difference does not.
    Duration::from_millis(u64::from(now.wrapping_sub(info.dwTime)))
}

/// Blocks until the process `pid` has exited. Returns at once if there is no such process.
pub fn wait_for_process_exit(pid: u32) {
    // SAFETY: Only the right to wait is asked for.
    let Ok(process) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return;
    };
    // SAFETY: `process` is a live handle, closed right after the wait.
    unsafe {
        WaitForSingleObject(process, INFINITE);
        let _ = CloseHandle(process);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_time_is_short_of_the_uptime_and_a_missing_process_is_not_waited_for() {
        assert!(input_idle_time() < Duration::from_secs(60 * 60 * 24 * 49));
        wait_for_process_exit(u32::MAX - 3);
    }

    #[test]
    #[ignore = "hides the real taskbar for a moment"]
    fn the_marker_brings_the_taskbar_back() {
        let wait = || std::thread::sleep(Duration::from_millis(400));
        let marker = std::env::temp_dir().join(format!("frame-taskbar-{}", std::process::id()));
        assert!(taskbar_visible());
        std::fs::write(&marker, MARKER_TASKBAR).unwrap();
        set_taskbar_visible(false);
        wait();
        let hidden = !taskbar_visible();
        undo_marker(&marker);
        wait();
        assert!(hidden && taskbar_visible() && !marker.exists());
    }
}
