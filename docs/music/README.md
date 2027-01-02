# Wallpaper Engine scenes in Music

You can keep a favourite Wallpaper Engine scene on screen while Music shows the current track. For example, leave your main display as it is and put the player over a silent scene on a second display.

## Choose a scene

1. Make sure the scene appears in your library.
2. Open **Music**. Under **Displays**, choose where you want the player. To keep other desktops unchanged, use per-monitor mode and select just the display you want.
3. Under **Appearance → Background**, open the list below **Choose a picture…**. Select a project under **Wallpaper Engine scenes**.
4. Click **Apply to Desktop**. If Music is already running, changing the background reloads it. The preview illustrates the player layout; the live scene runs on the desktop.

Pick **Built-in background** to go back to the generated Music background, or choose a picture to use a still image. Clicking a built-in style or choosing a picture clears the scene selection. Blur, brightness and opacity apply to pictures.

## What to expect

- Music draws the cover, track information, progress, visualizer and supported controls over the scene. Its existing toggles still apply.
- Scene sounds stay off. With **Wallpapers react to sound** enabled, an audio-reactive scene can follow system audio even when the Music visualizer is off. Turning that setting off stops the scene from receiving the spectrum while leaving the Music visualizer available.
- Music uses one scene setting across the displays where it runs. The display selection controls where Music appears.
- Animated scenes need more work per frame than a still picture. The selected scene keeps its existing renderer and monitor handling.
- If a scene is missing or fails to load, Music can start with the built-in background. Restore the scene and reload Music, or choose another background. Video, web, app, Live2D and preset projects are outside this picker.

## Settings and worker

`music.background_wallpaper_path` stores the scene project directory containing `project.json`. Older settings without this key keep their current background. A non-empty scene selection takes precedence over `music.background_path`, the still-picture setting. The app reads the project in place.

To try a scene with a [local build](../BUILDING.md) on Windows, substitute its directory below. The synthetic window closes after 20 seconds and leaves desktop assignments alone.

```powershell
.\target\release\frame-tools.exe run-music --synthetic --fps 30 --seconds 20 --music-background-wallpaper "D:\Wallpapers\Waves"
```

The command-line choice overrides the saved scene for that run. Use the UI and worker from the same build.
