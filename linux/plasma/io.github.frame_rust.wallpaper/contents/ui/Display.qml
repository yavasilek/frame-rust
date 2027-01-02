pragma ComponentBehavior: Bound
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
        running: !!root.view.surface?.hasContent && !root.desktopListener && tries < 12
        triggeredOnStart: true
        onTriggered: {
            root.desktopListener = root.findDesktopListener(root.Window.window?.contentItem)
            ++tries
        }
    }

    Connections {
        target: root.view.surface?.hasContent ? root.desktopListener : null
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
        enabled: !root.desktopListener && !!root.view.surface?.hasContent
        blocking: false
        onPointChanged: {
            if (hovered && !point.pressedButtons)
                root.forwardHover(parent, point.position)
        }
    }

    // A worker can create a placeholder before its actual web surface maps.
    // Keep the current wallpaper until the replacement has committed a buffer.
    readonly property var selectedClient: {
        const title = "frame-rust-wallpaper@" + root.connector
        const clients = Desktop.clientsByTitle
        let pending = null
        for (let i = clients.length - 1; i >= 0; --i) {
            const client = clients[i]
            if (!client || client.title !== title || !client.xdgSurface) continue
            const candidate = client.xdgSurface.surface
            if (candidate?.hasContent) return client
            if (!pending && candidate) pending = client
        }
        return pending
    }

    component WallpaperView: WaylandQuickItem {
        anchors.fill: parent
        output: wallpaperOutput
        enabled: false
        inputEventsEnabled: false
        touchEventsEnabled: false
        focusOnClick: false
    }

    property WaylandQuickItem view: first
    readonly property WaylandQuickItem spare: view === first ? second : first
    WallpaperView { id: first }
    WallpaperView { id: second }

    function releasePrevious() {
        spare.bufferLocked = false
        spare.surface = null
        spare.visible = false
        view.opacity = 1
    }

    function showSelected() {
        const next = selectedClient?.xdgSurface?.surface ?? null
        if (!view || view.surface === next) return

        // Complete an interrupted fade before reusing its outgoing view.
        fade.stop()
        releasePrevious()
        if (next?.hasContent && view.surface?.hasContent
                && selectedClient.appId === "io.github.frame_rust.Wallpaper.Fade") {
            // The supervisor can retire the old worker as soon as the new one
            // paints. Keep just its last buffer until the animation finishes.
            view.bufferLocked = true
            view.z = 0
            view = spare
            view.z = 1
            view.opacity = 0
            view.surface = next
            view.visible = true
            fade.start()
        } else {
            view.surface = next
            view.visible = !!next
        }
    }

    onSelectedClientChanged: showSelected()
    Component.onCompleted: showSelected()
    NumberAnimation {
        id: fade
        target: root.view
        property: "opacity"
        from: 0
        to: 1
        duration: 700
        onFinished: root.releasePrevious()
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
