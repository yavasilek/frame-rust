import QtQuick
import QtWayland.Compositor
import "bridge"

Item {
    id: root
    property string connector: Screen.name

    // Folder View can consume hover before it reaches the window handler.
    // Listen to its desktop-sized icon area without changing input acceptance.
    property Item desktopListener: null

    function findDesktopListener(item) {
        if (!item || !item.visible)
            return null
        if (item.hoverEnabled && item.positionChanged && item.hoveredItem !== undefined
                && item.width >= root.width * 0.8 && item.height >= root.height * 0.8)
            return item
        for (const child of item.children) {
            const found = findDesktopListener(child)
            if (found)
                return found
        }
        return null
    }

    // Folder View loads asynchronously. Stop searching once found or after six seconds.
    Timer {
        interval: 500
        repeat: true
        property int tries: 0
        running: !!view.surface?.hasContent && !root.desktopListener && tries < 12
        triggeredOnStart: true
        onTriggered: {
            root.desktopListener = root.findDesktopListener(root.Window.window?.contentItem)
            ++tries
        }
    }

    Connections {
        target: view.surface?.hasContent ? root.desktopListener : null
        function onPositionChanged(mouse) {
            if (!mouse.buttons)
                root.forwardHover(root.desktopListener, Qt.point(mouse.x, mouse.y))
        }
    }

    function forwardHover(source, position) {
        Desktop.movePointer(view, view.mapFromItem(source, position))
    }

    // Observe the desktop without taking clicks or drags from Plasma.
    HoverHandler {
        parent: root.Window.window?.contentItem ?? null
        enabled: !root.desktopListener && !!view.surface?.hasContent
        blocking: false
        onPointChanged: {
            if (hovered && !point.pressedButtons)
                root.forwardHover(parent, point.position)
        }
    }

    // Keep one view per screen. Changes on another screen and temporary
    // visibility changes must not detach a running client's surface.
    WaylandQuickItem {
        id: view
        anchors.fill: parent
        output: wallpaperOutput
        enabled: false
        inputEventsEnabled: false
        touchEventsEnabled: false
        focusOnClick: false
        surface: {
            const title = "frame-rust-wallpaper@" + root.connector
            const clients = Desktop.clientsByTitle
            let pending = null
            for (let i = clients.length - 1; i >= 0; --i) {
                const client = clients[i]
                if (!client || client.title !== title || !client.xdgSurface) continue
                const candidate = client.xdgSurface.surface
                // Keep showing the previous wallpaper until the new one maps.
                if (candidate && candidate.hasContent) return candidate
                if (!pending) pending = candidate
            }
            return pending
        }
    }

    // QObject deletes children in creation order. The view must release its
    // surface before Qt destroys the output it references.
    WaylandOutput {
        id: wallpaperOutput
        compositor: Desktop
        window: root.Window.window
        manufacturer: "frame-rust-plasma"
        model: root.connector
        sizeFollowsWindow: true
    }
}
