//! The wallpaper behind the widgets, for their glass: a small picture of each monitor's, taken
//! again now and then while a widget with glass is seen.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant, SystemTime};

use frame_desktop_host::transition::{small_wallpaper_pictures, wallpaper_window_ids};
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SystemParametersInfoW};

use crate::backdrop::{SIDE, Scene};

/// How often a wallpaper that moves is looked at, and one that has not moved for long.
const MOVING: Duration = Duration::from_millis(2000);
const STILL: Duration = Duration::from_secs(12);
/// Between the steps in which one picture turns into the next.
const STEP: Duration = Duration::from_millis(190);
/// Less than this (of 255) is not worth drawing again.
const SEEN: f32 = 1.2;

/// A monitor's name and size.
pub type Screen = (String, u32, u32);

type Pictures = BTreeMap<String, Scene>;

/// Windows' own wallpaper, by its file and when that was written.
type OwnFile = Option<(PathBuf, Option<SystemTime>)>;

#[derive(Default)]
pub struct Scenery {
    shown: BTreeMap<String, Arc<Scene>>,
    next: BTreeMap<String, Arc<Scene>>,
    taking: Option<Receiver<(Pictures, OwnFile)>>,
    asked: Option<Instant>,
    stepped: Option<Instant>,
    wait: Duration,
    /// The wallpaper windows there were, to notice another wallpaper.
    windows: Vec<isize>,
    looked: Option<Instant>,
    own: OwnFile,
    begun: Option<Instant>,
}

/// The wallpaper of each of `screens` as it is now.
#[must_use]
pub fn now(screens: &[Screen]) -> BTreeMap<String, Scene> {
    take(screens, None, Vec::new()).0
}

impl Scenery {
    /// Whether there has been time enough for a first picture.
    #[must_use]
    pub fn gave_up(&self) -> bool {
        self.begun
            .is_some_and(|then| then.elapsed() > Duration::from_secs(3))
    }

    #[must_use]
    pub fn of(&self, monitor: &str) -> Option<&Arc<Scene>> {
        self.shown.get(monitor)
    }

    /// Goes on with the pictures of `screens`; `true` when what is shown changed.
    pub fn follow(&mut self, screens: &[Screen]) -> bool {
        let now = Instant::now();
        self.begun.get_or_insert(now);
        let since = |then: Option<Instant>| then.map_or(Duration::MAX, |t| now - t);
        if since(self.looked) >= Duration::from_millis(900) {
            self.looked = Some(now);
            let windows = wallpaper_window_ids();
            if windows != self.windows {
                self.windows = windows;
                // Its first frames are still to come.
                self.wait = Duration::from_millis(400);
            }
        }
        match self.taking.as_ref().map(Receiver::try_recv) {
            Some(Ok((pictures, own))) => {
                self.taking = None;
                self.own = own;
                self.take(pictures);
            }
            Some(Err(TryRecvError::Disconnected)) => self.taking = None,
            Some(Err(TryRecvError::Empty)) => {}
            None if since(self.asked) >= self.wait => {
                self.asked = Some(now);
                let (send, receive) = channel();
                let (screens, own) = (screens.to_vec(), self.own.clone());
                let known = self.shown.keys().cloned().collect();
                std::thread::spawn(move || {
                    let _ = send.send(take(&screens, own, known));
                });
                self.taking = Some(receive);
            }
            None => {}
        }
        if self.next.is_empty() || since(self.stepped) < STEP {
            return false;
        }
        self.stepped = Some(now);
        for (monitor, goal) in std::mem::take(&mut self.next) {
            let near = match self.shown.get(&monitor) {
                Some(now) if now.difference(&goal) > SEEN * 2.0 && !now.is_black() => {
                    let near = now.towards(&goal, 0.45);
                    self.next.insert(monitor.clone(), goal);
                    Arc::new(near)
                }
                _ => goal,
            };
            self.shown.insert(monitor, near);
        }
        true
    }

    fn take(&mut self, pictures: Pictures) {
        let mut moved = false;
        for (monitor, scene) in pictures {
            let from = self.next.get(&monitor).or_else(|| self.shown.get(&monitor));
            if from.is_some_and(|old| scene.is_black() || old.difference(&scene) < SEEN) {
                continue;
            }
            moved = true;
            self.next.insert(monitor, Arc::new(scene));
        }
        self.wait = if moved {
            MOVING
        } else {
            (self.wait * 2).clamp(MOVING, STILL)
        };
    }
}

/// Runs on a thread of its own: a wallpaper takes a frame's time to give its picture.
fn take(screens: &[Screen], own: OwnFile, known: Vec<String>) -> (Pictures, OwnFile) {
    let mut found = Pictures::new();
    for picture in small_wallpaper_pictures(SIDE) {
        if found.get(&picture.monitor).is_some_and(|s| !s.is_black()) {
            continue;
        }
        let scene = Scene::shrunk(picture.width, picture.height, &picture.bgra, [2, 1, 0]);
        if let Some(scene) = scene {
            found.insert(picture.monitor, scene);
        }
    }
    let bare: Vec<&Screen> = screens
        .iter()
        .filter(|(name, ..)| !found.contains_key(name))
        .collect();
    if bare.is_empty() {
        return (found, None);
    }
    // No wallpaper of ours there: Windows' own.
    let file = windows_wallpaper().map(|path| {
        let written = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        (path, written)
    });
    let same = file == own && bare.iter().all(|(name, ..)| known.contains(name));
    if let (Some((path, _)), false) = (&file, same) {
        let picture = std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| crate::library::decode_picture(&bytes));
        match picture {
            Ok(picture) => {
                let (w, h) = (picture.width, picture.height);
                if let Some(scene) = Scene::shrunk(w, h, &picture.rgba, [0, 1, 2]) {
                    for (name, w, h) in bare {
                        found.insert(name.clone(), scene.covering(*w, *h));
                    }
                }
            }
            Err(err) => tracing::debug!("Windows' wallpaper was not read: {err}"),
        }
    }
    (found, file)
}

fn windows_wallpaper() -> Option<PathBuf> {
    let mut path = [0u16; 1024];
    // SAFETY: a writable buffer of as many characters as given.
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path.len() as u32,
            Some(path.as_mut_ptr().cast()),
            Default::default(),
        )
    }
    .ok()?;
    let length = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    let path = String::from_utf16_lossy(&path[..length]);
    (!path.trim().is_empty()).then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cargo test -p frame-widgets --release nothing_is_left -- --ignored --nocapture`, with a
    /// wallpaper running.
    #[test]
    #[ignore = "takes pictures of the desktop's wallpaper"]
    fn nothing_is_left_behind_by_glass() {
        use windows::Win32::System::Threading::{
            GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources,
        };

        use crate::win::preview::{Sitting, draw};
        let library = crate::library::Library::load(std::path::Path::new(""));
        let mut renderer = crate::win::render::Renderer::new().unwrap();
        let instance = crate::config::Instance::default();
        // SAFETY: counts the objects of this process.
        let objects = || unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        let mut before = 0;
        for round in 0..400 {
            let scenes = now(&[(r"\\.\DISPLAY1".into(), 1920, 1080)]);
            let scene = Arc::new(scenes.into_values().next().expect("a wallpaper"));
            for id in ["frost-numerals", "frost-weather", "tube-clock", "cut-day"] {
                let sitting = Sitting {
                    backdrop: Some(crate::backdrop::Backdrop {
                        scene: Arc::clone(&scene),
                        at: [20.0, 20.0],
                        scale: 0.13,
                    }),
                    ..Sitting::default()
                };
                draw(
                    &mut renderer,
                    &library.entries[id],
                    &instance,
                    1.0,
                    &sitting,
                )
                .unwrap();
            }
            if round == 20 {
                before = objects();
            }
        }
        let after = objects();
        println!("GDI objects: {before} after 20 rounds, {after} after 400");
        assert!(after <= before + 2, "{before} -> {after}");
    }

    #[test]
    fn a_still_wallpaper_is_looked_at_less_and_a_new_one_shown_in_steps() {
        let scene = |v: u8| Scene::shrunk(8, 8, &[v; 256], [0, 1, 2]).unwrap();
        let picture = |v| Pictures::from([("A".to_string(), scene(v))]);
        let mut scenery = Scenery::default();
        scenery.take(picture(100));
        assert_eq!(scenery.wait, MOVING);
        scenery.shown = std::mem::take(&mut scenery.next);
        for _ in 0..6 {
            scenery.take(picture(100));
        }
        assert_eq!(scenery.wait, STILL);
        assert!(scenery.next.is_empty(), "nothing new to draw");
        scenery.take(picture(0));
        assert!(scenery.next.is_empty(), "black is no picture yet");
        scenery.take(picture(200));
        assert_eq!(scenery.wait, MOVING);
        assert!(scenery.next.contains_key("A"));
    }
}
