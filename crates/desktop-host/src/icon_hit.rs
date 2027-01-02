//! Tells the desktop's icons from the empty space around them, through Windows' accessibility
//! interface: both are one window.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, UIA_ListItemControlTypeId};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, WindowFromPoint};

/// How long a press waits for the answer. Explorer answers in a few milliseconds; while it hangs,
/// the press counts as one on empty space, as before.
const PATIENCE: Duration = Duration::from_millis(250);

/// A press and where it was, or its number and whether an icon is there.
type Questions = Sender<(u32, POINT)>;
type Answers = Receiver<(u32, bool)>;

/// Asks on a thread of its own, which starts with the first question and ends with this.
#[derive(Default)]
pub struct IconHitTest {
    thread: Option<(Questions, Answers)>,
    asked: u32,
}

impl IconHitTest {
    /// Whether a desktop icon, or its label, is at this point of the screen.
    pub fn is_icon(&mut self, x: i32, y: i32) -> bool {
        let point = POINT { x, y };
        // Without the list of icons under the pointer there is nothing to ask.
        if !is_icon_list(point) {
            return false;
        }
        self.asked = self.asked.wrapping_add(1);
        let question = self.asked;
        let (questions, answers) = self.thread.get_or_insert_with(start);
        if questions.send((question, point)).is_err() {
            self.thread = None;
            return false;
        }
        let until = Instant::now() + PATIENCE;
        // An answer that came too late for an earlier press is passed over.
        while let Ok((answered, icon)) =
            answers.recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            if answered == question {
                return icon;
            }
        }
        false
    }
}

fn is_icon_list(point: POINT) -> bool {
    let mut name = [0u16; 32];
    // SAFETY: any point may be asked for, and `name` is writable for the length it is passed with;
    // a null window gives a length of zero.
    let len = unsafe { GetClassNameW(WindowFromPoint(point), &mut name) };
    String::from_utf16_lossy(&name[..len.max(0) as usize]) == "SysListView32"
}

fn start() -> (Questions, Answers) {
    let (questions, asked) = channel::<(u32, POINT)>();
    let (answer, answers) = channel();
    std::thread::spawn(move || {
        // SAFETY: balanced by `CoUninitialize` below, after the last interface is released.
        if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
            return;
        }
        {
            // SAFETY: COM is initialised on this thread.
            let automation: windows::core::Result<IUIAutomation> =
                unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) };
            if let Ok(automation) = automation {
                while let Ok((question, point)) = asked.recv() {
                    let icon = is_list_item(&automation, point).unwrap_or(false);
                    if answer.send((question, icon)).is_err() {
                        break;
                    }
                }
            }
        }
        // SAFETY: matches the `CoInitializeEx` above; the interface is gone with its scope.
        unsafe { CoUninitialize() };
    });
    (questions, answers)
}

fn is_list_item(automation: &IUIAutomation, point: POINT) -> windows::core::Result<bool> {
    // SAFETY: `automation` is a live interface of this thread's apartment, and so is all it returns.
    unsafe {
        let walker = automation.ControlViewWalker()?;
        let mut element = automation.ElementFromPoint(point)?;
        // The label and the picture are inside the item.
        for _ in 0..3 {
            if element.CurrentControlType()? == UIA_ListItemControlTypeId {
                return Ok(true);
            }
            let Ok(parent) = walker.GetParentElement(&element) else {
                break;
            };
            element = parent;
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::{InitCommonControls, LVIF_TEXT, LVITEMW, LVM_INSERTITEMW};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        SW_SHOWNOACTIVATE, SendMessageW, ShowWindow, WINDOW_STYLE, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    use windows::core::{PWSTR, w};

    /// A list like the desktop's, with one item in its corner, for a moment on the screen.
    #[test]
    #[ignore = "shows a small window"]
    fn tells_an_icon_from_the_space_beside_it() {
        // SAFETY: the window lives on this thread until it is destroyed below, and the item's text
        // outlives the message that copies it.
        let list = unsafe {
            InitCommonControls();
            let list = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("SysListView32"),
                w!(""),
                WS_POPUP | WINDOW_STYLE(0),
                200,
                200,
                300,
                300,
                None,
                None,
                Some(GetModuleHandleW(None).unwrap().into()),
                None,
            )
            .unwrap();
            let mut name: Vec<u16> = "a file\0".encode_utf16().collect();
            let item = LVITEMW {
                mask: LVIF_TEXT,
                pszText: PWSTR(name.as_mut_ptr()),
                ..Default::default()
            };
            SendMessageW(
                list,
                LVM_INSERTITEMW,
                Some(WPARAM(0)),
                Some(LPARAM(std::ptr::from_ref(&item) as isize)),
            );
            let _ = ShowWindow(list, SW_SHOWNOACTIVATE);
            list
        };
        let asking = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            let mut hit = IconHitTest::default();
            // The first question also starts the thread.
            hit.is_icon(450, 450);
            let mut found = Vec::new();
            for y in (205..500).step_by(10) {
                for x in (205..500).step_by(10) {
                    let start = Instant::now();
                    found.push((x, y, hit.is_icon(x, y), start.elapsed()));
                }
            }
            found
        });
        while !asking.is_finished() {
            let mut msg = MSG::default();
            // SAFETY: `msg` is writable, and dispatched as it was received.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // SAFETY: created above, on this thread.
        unsafe { DestroyWindow(list) }.unwrap();
        let found = asking.join().unwrap();
        let on_icon: Vec<_> = found.iter().filter(|f| f.2).map(|f| (f.0, f.1)).collect();
        let slowest = found.iter().map(|f| f.3).max().unwrap();
        println!(
            "{} of {} points on the item, slowest {slowest:?}: {on_icon:?}",
            on_icon.len(),
            found.len()
        );
        assert!(!on_icon.is_empty() && on_icon.len() < found.len() / 2);
        assert!(on_icon.iter().all(|(_, y)| *y < 330));
    }
}
